//! Studio relationships. Keys are literal column names, never SQL or selectors.
//! Build the whole chain lazily and bound the output only after the final join.
use crate::{Error, PreviewRequest, Result, SqlResult, SqlSource, sql};
use polars::prelude::*;
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JoinKind {
    Inner,
    Left,
    Right,
    Full,
}

impl JoinKind {
    pub const ALL: [Self; 4] = [Self::Inner, Self::Left, Self::Right, Self::Full];

    pub fn label(self) -> &'static str {
        match self {
            Self::Inner => "Inner",
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Full => "Full",
        }
    }

    fn polars(self) -> JoinType {
        match self {
            Self::Inner => JoinType::Inner,
            Self::Left => JoinType::Left,
            Self::Right => JoinType::Right,
            Self::Full => JoinType::Full,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Join {
    pub right: SqlSource,
    pub left_key: String,
    pub right_key: String,
    pub kind: JoinKind,
}

fn columns(plan: &mut LazyFrame) -> Result<Vec<String>> {
    let schema = plan
        .collect_schema()
        .map_err(|e| Error::Sql(e.to_string()))?;
    Ok(schema.iter_names().map(ToString::to_string).collect())
}

fn literal(name: &str) -> Expr {
    Expr::Column(name.into())
}

pub fn join_sources(base: &SqlSource, links: &[Join], output: PreviewRequest) -> Result<SqlResult> {
    crate::contained(|| {
        output.validate()?;
        if links.is_empty() {
            return Err(Error::Sql("Choose at least one relationship.".into()));
        }
        let mut datasets = Vec::new();
        let mut plan = sql::plan(base, &mut datasets)?;
        let mut names = columns(&mut plan)?;
        let mut used = names.iter().cloned().collect::<HashSet<_>>();
        for link in links {
            let mut right = sql::plan(&link.right, &mut datasets)?;
            let fields = columns(&mut right)?;
            if !used.contains(&link.left_key) || !fields.contains(&link.right_key) {
                return Err(Error::Sql(format!(
                    "Missing join key for {} = {}.",
                    link.left_key, link.right_key
                )));
            }
            // Keep both keys for outer joins. Assign names explicitly so the next
            // link can address any column, even with repeated names on both sides.
            let mut right_key = String::new();
            let mut projection = Vec::with_capacity(fields.len());
            for field in fields {
                let mut name = field.clone();
                let mut suffix = 2;
                while !used.insert(name.clone()) {
                    name = format!("{field}_{suffix}");
                    suffix += 1;
                }
                if field == link.right_key {
                    right_key.clone_from(&name);
                }
                projection.push(literal(&field).alias(name.as_str()));
                names.push(name);
            }
            plan = plan
                .join_builder()
                .with(right.select(projection))
                .how(link.kind.polars())
                .left_on([literal(&link.left_key)])
                .right_on([literal(&right_key)])
                .join_nulls(false)
                .coalesce(JoinCoalesce::KeepColumns)
                .finish();
        }
        let projection = names.iter().map(|name| literal(name)).collect::<Vec<_>>();
        sql::collect(Ok(plan.select(projection)), &datasets, output)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FileDataset, FileSource, PreviewScope, SqlFile, SqlTable};
    use kuery_core::result_set::{BatchBuilder, ColumnKind, ResultSet};

    fn held(name: &str, fields: [&str; 2], rows: &[[Option<&str>; 2]]) -> SqlSource {
        let mut results = ResultSet::new(fields.map(String::from).to_vec());
        results.set_kinds(vec![ColumnKind::Text; 2]);
        let mut batch = BatchBuilder::new(2, rows.len());
        for row in rows {
            batch.push_row(|i| row[i]);
        }
        results.push(batch.finish());
        SqlSource::Table(SqlTable {
            name: name.into(),
            results,
        })
    }

    #[test]
    fn joins_preserve_both_keys_and_nulls_do_not_match() {
        let a = held(
            "orders",
            ["id", "id_2"],
            &[[Some("a"), Some("x")], [None, None], [Some("b"), None]],
        );
        let b = held(
            "customers",
            ["id", "name"],
            &[
                [Some("a"), Some("Ana")],
                [Some("a"), Some("Ben")],
                [None, None],
                [Some("c"), None],
            ],
        );
        for (kind, expected) in JoinKind::ALL.into_iter().zip([2, 4, 4, 6]) {
            let link = Join {
                right: b.clone(),
                left_key: "id".into(),
                right_key: "id".into(),
                kind,
            };
            let result = join_sources(&a, &[link], PreviewRequest::default()).unwrap();
            assert_eq!(result.results.rows(), expected);
            assert_eq!(result.results.columns(), ["id", "id_2", "id_3", "name"]);
        }
    }

    #[test]
    fn joins_whole_files_before_limiting_and_validates_fingerprints() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("regions.csv");
        std::fs::write(&path, "region,area\nNorth,A\nSouth,B\nEast,B\n").unwrap();
        let dataset = FileDataset::open(FileSource::new(path.clone()).unwrap()).unwrap();
        let base = SqlSource::File(SqlFile {
            name: "regions".into(),
            source: dataset.source().clone(),
            fingerprint: dataset.fingerprint().clone(),
        });
        let right = held("areas", ["code", "*"], &[[Some("B"), Some("match")]]);
        let last = held(
            "labels",
            ["^key$", "city"],
            &[[Some("match"), Some("Madrid")]],
        );
        let links = [
            Join {
                right,
                left_key: "area".into(),
                right_key: "code".into(),
                kind: JoinKind::Inner,
            },
            Join {
                right: last,
                left_key: "*".into(),
                right_key: "^key$".into(),
                kind: JoinKind::Inner,
            },
        ];
        let output = PreviewRequest {
            row_limit: 1,
            ..Default::default()
        };
        let result = join_sources(&base, &links, output).unwrap();
        assert_eq!(result.results.cell(0, 5), Some(Some("Madrid")));
        assert!(matches!(result.scope, PreviewScope::PrefixLimited { .. }));
        std::fs::write(&path, "region,area\n").unwrap();
        assert!(matches!(
            join_sources(&base, &links, output),
            Err(Error::FileChanged(_))
        ));
    }
}
