//! Compile arithmetic into two stages. Inside SUM / AVG / etc. a slot reads
//! a source field. Outside an aggregate it reads the result for this group.
//! The SQL parser is only used for syntax. No SQL is executed.
use sqlparser::{
    ast::{
        BinaryOperator, DuplicateTreatment, Expr, Function, FunctionArg, FunctionArgExpr,
        FunctionArguments, UnaryOperator, Value,
    },
    dialect::GenericDialect,
    parser::Parser,
    tokenizer::Token,
};

use super::{Aggregate, MAX_SERIES, Measure};

type Result<T> = std::result::Result<T, &'static str>;

#[derive(Debug, PartialEq)]
pub(super) enum Arithmetic {
    Number(f64),
    Slot(usize),
    Op(Box<Self>, BinaryOperator, Box<Self>),
}

impl Arithmetic {
    pub(super) fn eval(&self, get: &impl Fn(usize) -> Result<Option<f64>>) -> Result<Option<f64>> {
        use BinaryOperator::*;
        let value = match self {
            Self::Number(n) => *n,
            Self::Slot(i) => return get(*i),
            Self::Op(lhs, op, rhs) => {
                let (Some(a), Some(b)) = (lhs.eval(get)?, rhs.eval(get)?) else {
                    return Ok(None);
                };
                match op {
                    Plus => a + b,
                    Minus => a - b,
                    Multiply => a * b,
                    Divide if b == 0. => return Ok(None),
                    Divide => a / b,
                    _ => unreachable!("only arithmetic operators are compiled"),
                }
            }
        };
        if !value.is_finite() {
            return Err("Calculation exceeds the supported numeric range.");
        }
        Ok(Some(value))
    }
}

#[derive(Debug, PartialEq)]
pub(super) enum Reduction {
    Rows,
    Count(usize),
    Distinct(usize),
    Numeric(Aggregate, Arithmetic),
    /// The value a percent of the others are under.
    Quantile(Arithmetic, u8),
}

#[derive(Default)]
pub(super) struct Plan {
    pub fields: Vec<usize>,
    pub reductions: Vec<Reduction>,
    pub outputs: Vec<Arithmetic>,
}

impl Plan {
    pub fn compile(columns: &[String], measures: &[Measure]) -> Result<Self> {
        if measures.is_empty() || measures.len() > MAX_SERIES {
            return Err("Choose between 1 and 12 measures.");
        }
        let mut plan = Self::default();
        for measure in measures {
            let output = match measure {
                Measure::Rows => plan.reduce(Reduction::Rows),
                Measure::Column(index, op) => {
                    if *index >= columns.len() {
                        return Err("A selected field is missing from the result.");
                    }
                    let slot = plan.field(*index);
                    plan.reduce(if *op == Aggregate::Count {
                        Reduction::Count(slot)
                    } else {
                        Reduction::Numeric(*op, Arithmetic::Slot(slot))
                    })
                }
                Measure::Formula { name, expression } => {
                    if name.trim().is_empty() || name.len() > 120 {
                        return Err("Enter a calculation name up to 120 bytes.");
                    }
                    if expression.len() > 1024 {
                        return Err("Keep the formula within 1,024 bytes.");
                    }
                    let mut parser = Parser::new(&GenericDialect)
                        .with_recursion_limit(32)
                        .try_with_sql(expression)
                        .map_err(|_| "Check the formula syntax.")?;
                    let parsed = parser
                        .parse_expr()
                        .map_err(|_| "Enter a formula such as SUM(revenue) / COUNT(*).")?;
                    if parser.peek_token().token != Token::EOF {
                        return Err("Enter a single arithmetic expression.");
                    }
                    plan.expression(&parsed, columns, false, 0)?
                }
            };
            plan.outputs.push(output);
        }
        Ok(plan)
    }

    fn field(&mut self, index: usize) -> usize {
        if let Some(pos) = self.fields.iter().position(|i| *i == index) {
            return pos;
        }
        self.fields.push(index);
        self.fields.len() - 1
    }

    fn reduce(&mut self, reduction: Reduction) -> Arithmetic {
        if let Some(pos) = self.reductions.iter().position(|r| *r == reduction) {
            return Arithmetic::Slot(pos);
        }
        self.reductions.push(reduction);
        Arithmetic::Slot(self.reductions.len() - 1)
    }

    fn resolve(&mut self, ident: &sqlparser::ast::Ident, columns: &[String]) -> Result<usize> {
        let mut matching = columns.iter().enumerate().filter(|(_, name)| {
            if ident.quote_style.is_some() {
                **name == ident.value
            } else {
                name.eq_ignore_ascii_case(&ident.value)
            }
        });
        let (i, _) = matching
            .next()
            .ok_or("Unknown field. Use double quotes around names containing spaces.")?;
        if matching.next().is_some() {
            return Err("Ambiguous field name. Give duplicate columns unique aliases.");
        }
        Ok(self.field(i))
    }

    fn expression(
        &mut self,
        expr: &Expr,
        columns: &[String],
        row: bool,
        depth: usize,
    ) -> Result<Arithmetic> {
        if depth > 32 {
            return Err("Simplify the formula to at most 32 nested operations.");
        }
        let mut child = |expr: &Expr| self.expression(expr, columns, row, depth + 1);
        use BinaryOperator::{Divide, Minus, Multiply, Plus};
        match expr {
            Expr::Nested(expr)
            | Expr::UnaryOp {
                op: UnaryOperator::Plus,
                expr,
            } => child(expr),
            Expr::UnaryOp {
                op: UnaryOperator::Minus,
                expr,
            } => Ok(Arithmetic::Op(
                Box::new(Arithmetic::Number(0.)),
                Minus,
                Box::new(child(expr)?),
            )),
            Expr::BinaryOp {
                left,
                op: op @ (Plus | Minus | Multiply | Divide),
                right,
            } => Ok(Arithmetic::Op(
                Box::new(child(left)?),
                op.clone(),
                Box::new(child(right)?),
            )),
            Expr::Value(v) => match &v.value {
                Value::Number(n, _) => super::stats::parse_number(n)
                    .map(Arithmetic::Number)
                    .ok_or("Invalid numeric constant."),
                _ => Err("Only numeric constants are supported."),
            },
            Expr::Identifier(name) if row => Ok(Arithmetic::Slot(self.resolve(name, columns)?)),
            Expr::Identifier(_) => Err("Wrap fields in an aggregate such as SUM(revenue)."),
            Expr::Function(f) if !row => self.aggregate(f, columns, depth + 1),
            _ => Err("Use numbers, arithmetic and aggregates without nested functions."),
        }
    }

    fn aggregate(&mut self, f: &Function, columns: &[String], depth: usize) -> Result<Arithmetic> {
        let name = f.name.to_string().to_ascii_lowercase();
        let op = Aggregate::ALL
            .into_iter()
            .find(|op| op.label() == name)
            .ok_or("Use SUM, AVG, MIN, MAX, MEDIAN or COUNT.")?;
        let FunctionArguments::List(args) = &f.args else {
            return Err("An aggregate needs one argument.");
        };
        if f.over.is_some()
            || f.filter.is_some()
            || f.null_treatment.is_some()
            || f.uses_odbc_syntax
            || !matches!(f.parameters, FunctionArguments::None)
            || !f.within_group.is_empty()
            || !args.clauses.is_empty()
        {
            return Err("Remove extra clauses from the aggregate.");
        }
        let [FunctionArg::Unnamed(arg)] = args.args.as_slice() else {
            return Err("An aggregate needs one argument.");
        };
        let distinct = args.duplicate_treatment == Some(DuplicateTreatment::Distinct);
        if op == Aggregate::Count {
            return match arg {
                FunctionArgExpr::Wildcard if !distinct => Ok(self.reduce(Reduction::Rows)),
                FunctionArgExpr::Expr(Expr::Identifier(name)) => {
                    let slot = self.resolve(name, columns)?;
                    Ok(self.reduce(if distinct {
                        Reduction::Distinct(slot)
                    } else {
                        Reduction::Count(slot)
                    }))
                }
                _ => Err("Use COUNT(*), COUNT(field) or COUNT(DISTINCT field)."),
            };
        }
        if distinct {
            return Err("DISTINCT is supported only by COUNT.");
        }
        let FunctionArgExpr::Expr(arg) = arg else {
            return Err("Choose a numeric field for this aggregate.");
        };
        let expr = self.expression(arg, columns, true, depth)?;
        Ok(self.reduce(Reduction::Numeric(op, expr)))
    }
}
