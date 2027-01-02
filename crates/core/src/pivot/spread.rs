//! How the values of a numeric field spread: in bars of equal width, or in
//! the quartiles of each group.
use super::formula::{Arithmetic, Plan, Reduction};
use super::{Calculation, Cell, MAX_GROUPS, Pivot, Spec, aggregate};
use crate::result_set::ResultSet;
use crate::stats::{self, Match};

/// The names of the measures [`quartiles`] gives, in order.
pub const QUARTILES: [&str; 5] = [
    "Minimum",
    "Lower quartile",
    "Median",
    "Upper quartile",
    "Maximum",
];

const NOT_NUMERIC: &str = "The field contains non-numeric values. Choose a numeric field.";

/// Counts the rows in up to 14 ranges of `column`, which start on round
/// numbers. Rows with no value are left out.
pub fn histogram(
    set: &ResultSet,
    column: usize,
    filters: &[(usize, Match)],
) -> Result<Pivot, &'static str> {
    let width = set.columns().len();
    if column >= width || filters.iter().any(|(i, _)| *i >= width) {
        return Err("A selected field is missing from the result.");
    }
    let mut predicates: Vec<_> = filters
        .iter()
        .map(|(i, m)| (set.column_values(*i), m))
        .collect();
    let mut values = Vec::new();
    for value in set.column_values(column) {
        let mut keep = true;
        for (cursor, predicate) in &mut predicates {
            // Every cursor advances, even past a row already rejected.
            let v = cursor.next().flatten();
            keep = keep && predicate.accepts(v);
        }
        if let (true, Some(value)) = (keep, value) {
            values.push(stats::parse_number(value).ok_or(NOT_NUMERIC)?);
        }
    }
    let mut pivot = Pivot {
        rows: values.len(),
        measures: vec!["Rows".into()],
        calculations: vec![Calculation::Value],
        series: Vec::new(),
        groups: Vec::new(),
        cells: Vec::new(),
    };
    let low = values.iter().copied().fold(f64::INFINITY, f64::min);
    let high = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if values.is_empty() {
        return Ok(pivot);
    }
    let edges = edges(low, high).ok_or("The values are too far apart to chart.")?;
    let mut counts = vec![0_usize; edges.len() - 1];
    let last = counts.len();
    for value in values {
        let bar = edges.partition_point(|edge| *edge <= value);
        counts[bar.clamp(1, last) - 1] += 1;
    }
    for (pair, rows) in edges.windows(2).zip(counts) {
        pivot.groups.push(Match::Range {
            start: pair[0],
            end: pair[1],
            closed: false,
        });
        pivot.cells.push(vec![Some(Cell {
            rows,
            value: Some(rows as f64),
        })]);
    }
    Ok(pivot)
}

/// Round limits around every value from `low` to `high`, the last one over it.
fn edges(low: f64, high: f64) -> Option<Vec<f64>> {
    let span = high - low;
    if !span.is_finite() {
        return None;
    }
    let raw = if span > 0. {
        span / 12.
    } else {
        // One value only: a bar around it.
        low.abs().max(1.) / 10.
    };
    let power = 10_f64.powf(raw.log10().floor());
    let step = [1., 2., 2.5, 5., 10.]
        .into_iter()
        .find(|unit| raw / power <= *unit)
        .unwrap_or(10.)
        * power;
    let first = (low / step).floor();
    // Far from zero, a step this small is lost in rounding.
    if step <= 0. || !step.is_finite() || first.abs() > 1e14 {
        return None;
    }
    // Dividing by a whole number gives 0.3, where 3 × 0.1 does not.
    let edge = |i: f64| {
        if step < 1. {
            i / (1. / step).round()
        } else {
            i * step
        }
    };
    let mut edges = vec![edge(first)];
    while *edges.last()? <= high {
        edges.push(edge(first + edges.len() as f64));
    }
    Some(edges)
}

/// The five numbers of a box plot of `column` for each group of `spec`, as
/// the measures in [`QUARTILES`].
pub fn quartiles(
    set: &ResultSet,
    spec: Spec,
    column: usize,
    filters: &[(usize, Match)],
    max_groups: usize,
) -> Result<Pivot, &'static str> {
    if column >= set.columns().len() {
        return Err("A selected field is missing from the result.");
    }
    let plan = Plan {
        fields: vec![column],
        reductions: [0, 25, 50, 75, 100]
            .map(|percent| Reduction::Quantile(Arithmetic::Slot(0), percent))
            .into(),
        outputs: (0..QUARTILES.len()).map(Arithmetic::Slot).collect(),
    };
    let spec = Spec {
        series: None,
        ..spec
    };
    let names = QUARTILES.map(String::from).to_vec();
    aggregate(
        set,
        Some(spec),
        &plan,
        names,
        filters,
        max_groups.max(MAX_GROUPS),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::result_set::BatchBuilder;

    fn set(rows: &[(&str, Option<&str>)]) -> ResultSet {
        let mut set = ResultSet::new(vec!["group".into(), "value".into()]);
        let mut batch = BatchBuilder::new(2, rows.len());
        for (group, value) in rows {
            batch.push_row(|i| if i == 0 { Some(*group) } else { *value });
        }
        set.push(batch.finish());
        set
    }

    #[test]
    fn bars_hold_every_value_once_and_find_their_rows() {
        let values: Vec<String> = (0..=100).map(|v| v.to_string()).collect();
        let mut rows: Vec<_> = values.iter().map(|v| ("a", Some(v.as_str()))).collect();
        rows.push(("a", None));
        let set = set(&rows);
        let pivot = histogram(&set, 1, &[]).unwrap();
        assert_eq!(pivot.rows, 101);
        assert_eq!(
            pivot.groups[0],
            Match::Range {
                start: 0.,
                end: 10.,
                closed: false
            }
        );
        let total: usize = pivot.cells.iter().flatten().flatten().map(|c| c.rows).sum();
        assert_eq!(total, 101);
        for (group, row) in pivot.groups.iter().zip(&pivot.cells) {
            let kept = set.keep(|row| group.accepts(row[1])).rows();
            assert_eq!(kept, row[0].as_ref().unwrap().rows);
        }
    }

    #[test]
    fn a_histogram_takes_one_value_none_and_refuses_text() {
        let one = histogram(&set(&[("a", Some("7")), ("b", Some("7"))]), 1, &[]).unwrap();
        assert_eq!(one.cells.len(), 1);
        assert_eq!(one.cells[0][0].as_ref().unwrap().rows, 2);
        assert!(one.groups[0].accepts(Some("7")));
        let none = histogram(&set(&[("a", None)]), 1, &[]).unwrap();
        assert!(none.groups.is_empty());
        assert!(histogram(&set(&[("a", Some("x"))]), 1, &[]).is_err());
        let only = [(0, Match::Value("b".into()))];
        let kept = histogram(&set(&[("a", Some("x")), ("b", Some("3"))]), 1, &only).unwrap();
        assert_eq!(kept.rows, 1);
    }

    #[test]
    fn boxes_have_the_quartiles_of_each_group() {
        let rows = [
            ("a", Some("1")),
            ("a", Some("2")),
            ("a", Some("3")),
            ("a", Some("4")),
            ("a", Some("5")),
            ("a", None),
            ("b", None),
        ];
        let spec = Spec {
            dimension: 0,
            period: None,
            series: None,
        };
        let pivot = quartiles(&set(&rows), spec, 1, &[], 0).unwrap();
        let values = |r: usize| -> Vec<Option<f64>> {
            let cells = pivot.cells[r].iter();
            cells.map(|cell| cell.as_ref().unwrap().value).collect()
        };
        assert_eq!(values(0), [1., 2., 3., 4., 5.].map(Some));
        assert_eq!(values(1), [None; 5]);
    }
}
