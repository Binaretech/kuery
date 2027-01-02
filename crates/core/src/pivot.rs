//! A chart and a pivot table share the same groups and the same row predicates.
//! Only the selected columns are scanned. Never truncate a group to fit the view.

mod calculation;
mod formula;
mod spread;
pub use calculation::Calculation;
use formula::{Plan, Reduction};
pub use spread::{QUARTILES, histogram, quartiles};
use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::compare::Aggregate;
use crate::result_set::ResultSet;
use crate::stats::{self, Granularity, Match};

pub const MAX_GROUPS: usize = 200;
/// Groups a Top N chart may rank before it keeps the first `MAX_GROUPS`.
pub const MAX_RANKED: usize = 100_000;
pub const MAX_SERIES: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spec {
    pub dimension: usize,
    pub period: Option<Granularity>,
    pub series: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Measure {
    Rows,
    Column(usize, Aggregate),
    Formula { name: String, expression: String },
}

impl Measure {
    pub fn validate(&self, columns: &[String]) -> Result<(), &'static str> {
        Plan::compile(columns, std::slice::from_ref(self)).map(|_| ())
    }

    pub fn label(&self, columns: &[String]) -> String {
        match self {
            Self::Rows => "Row count".to_owned(),
            Self::Column(i, op) => format!("{}({})", op.label(), columns[*i]),
            Self::Formula { name, .. } => name.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Pivot {
    pub groups: Vec<Match>,
    /// Number of source rows after filtering, independent of measure count.
    pub rows: usize,
    pub measures: Vec<String>,
    /// One entry per measure, repeated across splits in the cell grid.
    pub calculations: Vec<Calculation>,
    /// Split keys, empty when there is no split.
    pub series: Vec<Match>,
    /// Group first, then split, then measure. No matching rows is distinct from a zero.
    pub cells: Vec<Vec<Option<Cell>>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    pub rows: usize,
    pub value: Option<f64>,
}

#[derive(Default)]
struct Accumulator<'a> {
    count: usize,
    value: f64,
    median: Vec<f64>,
    distinct: HashSet<&'a str>,
}

impl<'a> Accumulator<'a> {
    fn push(&mut self, row: &[Option<&'a str>], reduction: &Reduction) -> Result<(), &'static str> {
        match reduction {
            Reduction::Rows => self.count += 1,
            Reduction::Count(i) => self.count += usize::from(row[*i].is_some()),
            Reduction::Distinct(i) => {
                if let Some(v) = row[*i] {
                    self.distinct.insert(v);
                }
            }
            Reduction::Numeric(op, expr) => {
                let n = expr.eval(&|i| row[i].map(|s| stats::parse_number(s)
                    .ok_or("The measure contains non-numeric values. Choose a numeric field or count rows.")).transpose())?;
                let Some(n) = n else { return Ok(()) };
                self.count += 1;
                match op {
                    Aggregate::Sum | Aggregate::Avg => self.value += n,
                    Aggregate::Min if self.count == 1 || n < self.value => self.value = n,
                    Aggregate::Max if self.count == 1 || n > self.value => self.value = n,
                    Aggregate::Median => self.median.push(n),
                    _ => {}
                }
            }
            Reduction::Quantile(expr, _) => {
                let n = expr.eval(&|i| {
                    row[i]
                        .map(|s| {
                            stats::parse_number(s).ok_or(
                                "The field contains non-numeric values. Choose a numeric field.",
                            )
                        })
                        .transpose()
                })?;
                self.count += usize::from(n.is_some());
                self.median.extend(n);
            }
        }
        Ok(())
    }

    fn finish(mut self, reduction: &Reduction) -> Result<Option<f64>, &'static str> {
        let value = match reduction {
            Reduction::Rows | Reduction::Count(_) => self.count as f64,
            Reduction::Distinct(_) => self.distinct.len() as f64,
            _ if self.count == 0 => return Ok(None),
            Reduction::Numeric(Aggregate::Avg, _) => self.value / self.count as f64,
            Reduction::Numeric(Aggregate::Median, _) => {
                self.median.sort_by(f64::total_cmp);
                stats::percentile(&self.median, 0.5)
            }
            Reduction::Quantile(_, percent) => {
                self.median.sort_by(f64::total_cmp);
                stats::percentile(&self.median, f64::from(*percent) / 100.)
            }
            _ => self.value,
        };
        if !value.is_finite() {
            return Err("The aggregate is outside the supported numeric range.");
        }
        Ok(Some(value))
    }
}

struct Group<'a> {
    rows: usize,
    totals: Vec<Accumulator<'a>>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Key<'a> {
    Text(&'a str),
    Period(i64),
    Null,
}

impl<'a> Key<'a> {
    fn of(value: Option<&'a str>, period: Option<Granularity>) -> Result<Self, &'static str> {
        match (value, period) {
            (None, _) => Ok(Self::Null),
            (Some(v), None) => Ok(Self::Text(v)),
            (Some(v), Some(unit)) => stats::wall_clock(v)
                .map(|time| Self::Period(stats::bucket(time, unit)))
                .ok_or("Some dates could not be read. Group by the original values instead."),
        }
    }

    fn predicate(self, period: Option<Granularity>) -> Match {
        match self {
            Self::Null => Match::Null,
            Self::Text(text) => Match::Value(text.to_owned()),
            Self::Period(key) => {
                let granularity = period.expect("period key created with a granularity");
                Match::Period {
                    granularity,
                    label: stats::bucket_label(key, granularity),
                }
            }
        }
    }
}

/// Scan only referenced columns, once. Reused subexpressions such as
/// SUM(revenue) in multiple formulas share a single accumulator per group.
pub fn build(
    set: &ResultSet,
    spec: Spec,
    measures: &[Measure],
    filters: &[(usize, Match)],
) -> Result<Pivot, &'static str> {
    measure(set, Some(spec), measures, filters, MAX_GROUPS)
}

/// Like [`build`], for a chart that keeps only its largest groups: allows up
/// to [`MAX_RANKED`] groups, which the caller must cut to [`MAX_GROUPS`].
pub fn build_ranked(
    set: &ResultSet,
    spec: Spec,
    measures: &[Measure],
    filters: &[(usize, Match)],
) -> Result<Pivot, &'static str> {
    measure(set, Some(spec), measures, filters, MAX_RANKED)
}

/// Compute KPIs from the filtered source, not from already aggregated cells.
/// This preserves distinct counts and weights averages by the actual rows.
pub fn totals(
    set: &ResultSet,
    measures: &[Measure],
    filters: &[(usize, Match)],
) -> Result<Pivot, &'static str> {
    measure(set, None, measures, filters, MAX_GROUPS)
}

fn measure(
    set: &ResultSet,
    grouping: Option<Spec>,
    measures: &[Measure],
    filters: &[(usize, Match)],
    max_groups: usize,
) -> Result<Pivot, &'static str> {
    let plan = Plan::compile(set.columns(), measures)?;
    let names = measures.iter().map(|m| m.label(set.columns())).collect();
    aggregate(set, grouping, &plan, names, filters, max_groups)
}

/// `measures` names the outputs of `plan`.
fn aggregate(
    set: &ResultSet,
    grouping: Option<Spec>,
    plan: &Plan,
    measures: Vec<String>,
    filters: &[(usize, Match)],
    max_groups: usize,
) -> Result<Pivot, &'static str> {
    let spec = grouping.unwrap_or(Spec {
        dimension: 0,
        period: None,
        series: None,
    });
    let width = set.columns().len();
    if filters.iter().any(|(i, _)| *i >= width)
        || spec.dimension >= width
        || spec.series.is_some_and(|i| i >= width)
    {
        return Err("A selected field is missing from the result.");
    }
    if spec.period == Some(Granularity::Auto) {
        return Err("Choose a specific date interval.");
    }
    let mut predicates: Vec<_> = filters
        .iter()
        .map(|(i, m)| (set.column_values(*i), m))
        .collect();
    let mut series = spec.series.map(|i| set.column_values(i));
    let mut inputs: Vec<_> = plan.fields.iter().map(|i| set.column_values(*i)).collect();
    let mut values = vec![None; inputs.len()];
    let mut groups = BTreeMap::<_, BTreeMap<_, Group>>::new();
    let mut rows = 0;
    let mut keys = BTreeSet::new();
    let empty_group = || Group {
        rows: 0,
        totals: plan
            .reductions
            .iter()
            .map(|_| Accumulator::default())
            .collect(),
    };
    if grouping.is_none() {
        // Like SQL without a GROUP BY, an empty input still has one total.
        keys.insert(Key::Null);
        groups
            .entry(Key::Null)
            .or_default()
            .insert(Key::Null, empty_group());
    }
    for value in set.column_values(spec.dimension) {
        // Advance every cursor even when an earlier predicate rejected the row.
        let split = series.as_mut().and_then(Iterator::next).flatten();
        for (v, cursor) in values.iter_mut().zip(&mut inputs) {
            *v = cursor.next().flatten();
        }
        let mut keep = true;
        for (column, predicate) in &mut predicates {
            let v = column.next().flatten();
            keep = keep && predicate.accepts(v);
        }
        if !keep {
            continue;
        }
        let group = if grouping.is_some() {
            Key::of(value, spec.period)?
        } else {
            Key::Null
        };
        let key = Key::of(split, None)?;
        keys.insert(key);
        if keys.len() * measures.len() > MAX_SERIES {
            return Err(
                "More than 12 series. Remove a measure, filter the data or change the split.",
            );
        }
        rows += 1;
        let group = groups
            .entry(group)
            .or_default()
            .entry(key)
            .or_insert_with(empty_group);
        group.rows += 1;
        for (a, reduction) in group.totals.iter_mut().zip(&plan.reductions) {
            a.push(&values, reduction)?;
        }
        if groups.len() > max_groups {
            return Err(if max_groups == MAX_GROUPS {
                "More than 200 groups. Choose a coarser period, a field with fewer values or Top N."
            } else {
                "More than 100,000 groups. Filter the data first."
            });
        }
    }

    // Preserve missing periods as gaps rather than joining distant observations.
    if spec.period.is_some() {
        let mut periods = groups.keys().filter_map(|key| match *key {
            Key::Period(period) => Some(period),
            _ => None,
        });
        if let Some(first) = periods.next() {
            let last = periods.next_back().unwrap_or(first);
            if last - first + 1 + i64::from(groups.contains_key(&Key::Null)) > max_groups as i64 {
                return Err("More than 200 periods. Choose a coarser period.");
            }
            for period in first..=last {
                groups.entry(Key::Period(period)).or_default();
            }
        }
    }
    let mut ordered: Vec<_> = groups.into_iter().collect();
    if set.kinds()[spec.dimension].is_numeric() {
        ordered.sort_by(|(a, _), (b, _)| {
            let number = |key: &Key| match key {
                Key::Text(s) => stats::parse_number(s).unwrap_or(f64::INFINITY),
                _ => f64::INFINITY,
            };
            number(a).total_cmp(&number(b))
        });
    }
    let mut pivot = Pivot {
        rows,
        calculations: vec![Calculation::Value; measures.len()],
        measures,
        groups: Vec::new(),
        series: if spec.series.is_some() {
            keys.iter().map(|key| key.predicate(None)).collect()
        } else {
            Vec::new()
        },
        cells: Vec::new(),
    };
    for (group, mut row) in ordered {
        pivot.groups.push(group.predicate(spec.period));
        let mut cells = Vec::new();
        for key in &keys {
            let Some(group) = row.remove(key) else {
                cells.resize_with(cells.len() + plan.outputs.len(), || None);
                continue;
            };
            let totals = group
                .totals
                .into_iter()
                .zip(&plan.reductions)
                .map(|(a, r)| a.finish(r))
                .collect::<Result<Vec<_>, _>>()?;
            for output in &plan.outputs {
                cells.push(Some(Cell {
                    rows: group.rows,
                    value: output.eval(&|i| Ok(totals[i]))?,
                }));
            }
        }
        pivot.cells.push(cells);
    }
    Ok(pivot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::result_set::BatchBuilder;

    fn sample() -> ResultSet {
        let mut set = ResultSet::new(vec!["date".into(), "region".into(), "sales".into()]);
        let mut batch = BatchBuilder::new(3, 5);
        for row in [
            [Some("2026-01-10"), Some("East"), Some("-3")],
            [Some("2026-01-15"), Some("East"), Some("7")],
            [Some("2026-01-16"), Some("East"), None],
            [Some("2026-02-01"), Some("West"), Some("0")],
            [None, Some("West"), None],
        ] {
            batch.push_row(|i| row[i]);
        }
        set.push(batch.finish());
        set
    }

    const SPEC: Spec = Spec {
        dimension: 0,
        period: Some(Granularity::Month),
        series: Some(1),
    };

    #[test]
    fn filters_preserve_alignment_and_apply_before_grouping() {
        let measures = [Measure::Column(2, Aggregate::Sum)];
        let set = sample();
        let west = (1, Match::Value("West".into()));
        let zero = (2, Match::Value("0".into()));
        let result = build(&set, SPEC, &measures, &[west.clone(), zero]).unwrap();
        assert_eq!(result.groups.len(), 1);
        assert_eq!(result.series, vec![west.1.clone()]);
        assert_eq!(
            result.cells[0][0],
            Some(Cell {
                rows: 1,
                value: Some(0.)
            })
        );
        let result = build(&set, SPEC, &measures, &[west, (2, Match::Null)]).unwrap();
        assert_eq!(result.groups, vec![Match::Null]);
        assert_eq!(
            result.cells[0][0],
            Some(Cell {
                rows: 1,
                value: None
            })
        );
        assert!(build(&set, SPEC, &measures, &[(3, Match::Null)]).is_err());
        assert!(
            build(&set, SPEC, &measures, &[(1, Match::Null)])
                .unwrap()
                .groups
                .is_empty()
        );
    }

    #[test]
    fn real_zero_null_and_empty_intersections_are_distinct() {
        let pivot = build(&sample(), SPEC, &[Measure::Column(2, Aggregate::Sum)], &[]).unwrap();
        assert_eq!(
            pivot.cells[0][0],
            Some(Cell {
                rows: 3,
                value: Some(4.)
            })
        );
        assert_eq!(pivot.cells[0][1], None);
        assert_eq!(
            pivot.cells[1][1],
            Some(Cell {
                rows: 1,
                value: Some(0.)
            })
        );
        assert_eq!(
            pivot.cells[2][1],
            Some(Cell {
                rows: 1,
                value: None
            })
        );
    }

    #[test]
    fn filters_recover_the_source_rows_and_aggregates_ignore_nulls() {
        let set = sample();
        let pivot = build(&set, SPEC, &[Measure::Rows], &[]).unwrap();
        assert_eq!(pivot.cells[0][0].as_ref().unwrap().value, Some(3.));
        for (r, group) in pivot.groups.iter().enumerate() {
            for (c, split) in pivot.series.iter().enumerate() {
                let rows = set.keep(|row| group.accepts(row[0]) && split.accepts(row[1]));
                assert_eq!(
                    rows.rows(),
                    pivot.cells[r][c].as_ref().map_or(0, |cell| cell.rows)
                );
            }
        }
        for (op, expected) in Aggregate::ALL.into_iter().zip([2., 4., 2., -3., 7., 2.]) {
            let p = build(&set, SPEC, &[Measure::Column(2, op)], &[]).unwrap();
            assert_eq!(p.cells[0][0].as_ref().unwrap().value, Some(expected));
        }
    }

    #[test]
    fn missing_months_are_gaps_without_extra_rows() {
        let mut set = ResultSet::new(vec!["date".into()]);
        let mut batch = BatchBuilder::new(1, 2);
        batch.push_row(|_| Some("2026-01-01"));
        batch.push_row(|_| Some("2026-03-02"));
        set.push(batch.finish());
        let pivot = build(
            &set,
            Spec {
                series: None,
                ..SPEC
            },
            &[Measure::Rows],
            &[],
        )
        .unwrap();
        assert_eq!(pivot.groups.len(), 3);
        assert_eq!(pivot.cells[1], vec![None]);
        assert!(pivot.groups[1].accepts(Some("2026-02-15")));
    }

    #[test]
    fn keeps_numeric_order_and_rejects_oversized_splits() {
        let mut set = ResultSet::new(vec!["code".into(), "name".into()]);
        let mut batch = BatchBuilder::new(2, 20);
        for i in 0..20 {
            let text = i.to_string();
            batch.push_row(|_| Some(&text));
        }
        set.push(batch.finish());
        set.set_kinds(vec![crate::result_set::ColumnKind::Integer; 2]);
        assert!(
            build(
                &set,
                Spec {
                    period: None,
                    ..SPEC
                },
                &[Measure::Rows],
                &[]
            )
            .is_err()
        );
        let pivot = build(
            &set,
            Spec {
                period: None,
                series: None,
                ..SPEC
            },
            &[Measure::Rows],
            &[],
        )
        .unwrap();
        assert_eq!(pivot.groups[2], Match::Value("2".into()));
        assert_eq!(pivot.cells.len(), 20);
    }

    #[test]
    fn invalid_measures_and_missing_fields_are_reported() {
        assert!(
            build(
                &sample(),
                Spec {
                    dimension: 9,
                    ..SPEC
                },
                &[Measure::Rows],
                &[]
            )
            .is_err()
        );
        assert!(build(&sample(), SPEC, &[Measure::Column(1, Aggregate::Sum)], &[]).is_err());
    }
}

#[cfg(test)]
mod calculation_tests {
    use super::*;
    use crate::result_set::BatchBuilder;

    fn orders() -> ResultSet {
        let mut set = ResultSet::new(vec![
            "region".into(),
            "status".into(),
            "revenue".into(),
            "unit cost".into(),
            "order_id".into(),
        ]);
        let mut batch = BatchBuilder::new(5, 4);
        for row in [
            [Some("West"), Some("paid"), Some("12"), Some("5"), Some("a")],
            [Some("West"), Some("paid"), Some("8"), Some("4"), Some("a")],
            [Some("West"), Some("open"), Some("0"), None, None],
            [Some("East"), Some("paid"), Some("15"), Some("7"), Some("b")],
        ] {
            batch.push_row(|i| row[i]);
        }
        set.push(batch.finish());
        set
    }

    const BY_REGION: Spec = Spec {
        dimension: 0,
        period: None,
        series: Some(1),
    };

    fn formula(expression: &str) -> Measure {
        Measure::Formula {
            name: "Metric".into(),
            expression: expression.into(),
        }
    }

    #[test]
    fn calculates_each_split_and_counts_rows_only_once() {
        let measurements = [
            Measure::Column(2, Aggregate::Sum),
            formula("SUM(revenue - \"unit cost\") / SUM(revenue) * 100"),
            formula("sum(revenue) / count(DISTINCT order_id)"),
            formula("COUNT(*) - COUNT(\"unit cost\")"),
        ];
        let p = build(&orders(), BY_REGION, &measurements, &[]).unwrap();
        assert_eq!(p.rows, 4);
        assert_eq!(p.series.len(), 2);
        assert_eq!(p.cells[0].len(), 8);
        assert!(p.cells[0][..4].iter().all(Option::is_none));
        let values = p.cells[1]
            .iter()
            .map(|c| c.as_ref().unwrap().value)
            .collect::<Vec<_>>();
        assert_eq!(values[..5], [Some(0.), None, None, Some(1.), Some(20.)]);
        assert!((values[5].unwrap() - 55.).abs() < 1e-8);
        assert_eq!(values[6..], [Some(20.), Some(0.)]);
        let filtered = build(
            &orders(),
            BY_REGION,
            &measurements,
            &[(4, Match::Value("a".into()))],
        )
        .unwrap();
        assert_eq!(filtered.rows, 2);
        assert_eq!(filtered.cells[0][2].as_ref().unwrap().value, Some(20.));
    }

    #[test]
    fn kpis_apply_filters_before_distinct_counts_and_averages() {
        let measures = [
            Measure::Rows,
            Measure::Column(2, Aggregate::Avg),
            formula("COUNT(DISTINCT order_id)"),
        ];
        let set = orders();
        let paid = totals(&set, &measures, &[(1, Match::Value("paid".into()))]).unwrap();
        assert_eq!(paid.rows, 3);
        assert_eq!(paid.cells[0][1].as_ref().unwrap().value, Some(35. / 3.));
        assert_eq!(paid.cells[0][2].as_ref().unwrap().value, Some(2.));
        let none = totals(&set, &measures, &[(1, Match::Null)]).unwrap();
        assert_eq!(none.cells[0][0].as_ref().unwrap().value, Some(0.));
        assert_eq!(none.cells[0][1].as_ref().unwrap().value, None);
        assert_eq!(none.cells[0][2].as_ref().unwrap().value, Some(0.));
    }

    #[test]
    fn rejects_bad_formulas_and_too_many_series() {
        for expr in [
            "sum(unknown)",
            "sum(sum(revenue))",
            "revenue / 2",
            "sum(revenue); select 1",
            "count(*) over ()",
            "avg(distinct revenue)",
            "(select 1)",
            "max(revenue) filter (where false)",
            "abs(revenue)",
        ] {
            assert!(
                formula(expr).validate(orders().columns()).is_err(),
                "{expr}"
            );
        }
        assert!(build(&orders(), BY_REGION, &vec![Measure::Rows; 7], &[]).is_err());
        assert!(build(&orders(), BY_REGION, &[formula("sum(status)")], &[]).is_err());
    }
}
