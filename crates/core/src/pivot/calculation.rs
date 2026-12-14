//! Table calculations run after filtering and grouping. Each physical column
//! is one measure in one split, so calculations never mix split values.
use super::{Match, Pivot};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Calculation {
    #[default]
    Value,
    PercentOfTotal,
    RunningTotal,
    Rank,
    Difference,
    PercentChange,
}

impl Calculation {
    pub fn label(self) -> &'static str {
        match self {
            Self::Value => "Value",
            Self::PercentOfTotal => "% of total",
            Self::RunningTotal => "Running total",
            Self::Rank => "Rank",
            Self::Difference => "Difference",
            Self::PercentChange => "% change",
        }
    }

    pub fn is_percent(self) -> bool {
        matches!(self, Self::PercentOfTotal | Self::PercentChange)
    }

    fn apply(self, values: &mut [Option<f64>]) -> Result<(), &'static str> {
        match self {
            Self::Value => return Ok(()),
            Self::PercentOfTotal => {
                let total: f64 = values.iter().flatten().sum();
                if !total.is_finite() {
                    return Err("The total exceeds the numeric range.");
                }
                for value in values.iter_mut() {
                    *value = value.filter(|_| total != 0.).map(|v| v / total * 100.);
                }
            }
            Self::RunningTotal => {
                let mut sum = 0.;
                for value in values.iter_mut().flatten() {
                    sum += *value;
                    *value = sum;
                }
            }
            Self::Rank => {
                // Competition ranking. Ties share a rank and leave a gap.
                let mut sorted: Vec<_> = values.iter().flatten().copied().collect();
                sorted.sort_by(|a, b| b.total_cmp(a));
                for v in values.iter_mut().flatten() {
                    *v = (sorted.partition_point(|x| x > v) + 1) as f64;
                }
            }
            Self::Difference | Self::PercentChange => {
                let mut previous: Option<f64> = None;
                for value in values.iter_mut() {
                    let current = *value;
                    *value = current.zip(previous).and_then(|(v, prev)| match self {
                        Self::Difference => Some(v - prev),
                        _ if prev == 0. => None,
                        _ => Some((v - prev) / prev.abs() * 100.),
                    });
                    // A missing period breaks the comparison, even when there
                    // is an earlier observation with a valid number.
                    previous = current;
                }
            }
        }
        if values.iter().flatten().any(|v| !v.is_finite()) {
            return Err("The table calculation exceeds the numeric range.");
        }
        Ok(())
    }
}

impl Pivot {
    /// Convert a fresh pivot, preserving drill-down keys and row counts.
    pub fn calculate(mut self, calculations: &[Calculation]) -> Result<Self, &'static str> {
        if calculations.len() != self.measures.len()
            || self.calculations.iter().any(|c| *c != Calculation::Value)
        {
            return Err("Choose one calculation per original measure.");
        }
        let width = self.measures.len();
        for (i, &calc) in calculations.iter().enumerate() {
            if calc == Calculation::Value {
                continue;
            }
            self.calculations[i] = calc;
            self.measures[i] = format!("{} · {}", calc.label(), self.measures[i]);
            let ordered = matches!(
                calc,
                Calculation::RunningTotal | Calculation::Difference | Calculation::PercentChange
            );
            for c in (i..self.series.len().max(1) * width).step_by(width) {
                let mut values = self
                    .cells
                    .iter()
                    .zip(&self.groups)
                    .map(|(row, group)| {
                        if ordered && matches!(group, Match::Null) {
                            None
                        } else {
                            row[c].as_ref().and_then(|cell| cell.value)
                        }
                    })
                    .collect::<Vec<_>>();
                calc.apply(&mut values)?;
                for (row, value) in self.cells.iter_mut().zip(values) {
                    if let Some(cell) = &mut row[c] {
                        cell.value = value;
                    }
                }
            }
        }
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compare::Aggregate;
    use crate::pivot::{Measure, Spec, build};
    use crate::result_set::{BatchBuilder, ResultSet};
    use crate::stats::Granularity;

    #[test]
    fn ranks_ties_and_preserves_holes_and_zeroes() {
        let mut values = [Some(8.), Some(10.), None, Some(8.), Some(0.), Some(-1.)];
        Calculation::Rank.apply(&mut values).unwrap();
        assert_eq!(
            values,
            [Some(2.), Some(1.), None, Some(2.), Some(4.), Some(5.)]
        );
        let mut zero = [Some(-1.), Some(1.), None];
        Calculation::PercentOfTotal.apply(&mut zero).unwrap();
        assert_eq!(zero, [None; 3]);
        assert!(
            Calculation::RunningTotal
                .apply(&mut [Some(f64::MAX); 2])
                .is_err()
        );
    }

    #[test]
    fn splits_are_independent_and_filters_run_before_calculations() {
        let mut set = ResultSet::new(["date", "region", "sales"].map(String::from).to_vec());
        let mut batch = BatchBuilder::new(3, 6);
        for row in [
            ["2026-01-01", "A", "25"],
            ["2026-01-05", "A", "15"],
            ["2026-02-01", "A", "60"],
            ["2026-01-01", "B", "30"],
            ["2026-02-01", "B", "10"],
            ["2026-04-01", "B", "10"],
        ] {
            batch.push_row(|i| Some(row[i]));
        }
        set.push(batch.finish());
        let spec = Spec {
            dimension: 0,
            period: Some(Granularity::Month),
            series: Some(1),
        };
        let measures = vec![Measure::Column(2, Aggregate::Sum); 6];
        use Calculation::*;
        let modes = [
            Value,
            PercentOfTotal,
            RunningTotal,
            Rank,
            Difference,
            PercentChange,
        ];
        let pivot = build(&set, spec, &measures, &[])
            .unwrap()
            .calculate(&modes)
            .unwrap();
        let values = |r: usize| {
            pivot.cells[r]
                .iter()
                .map(|c| c.as_ref().and_then(|v| v.value))
                .collect::<Vec<_>>()
        };
        assert_eq!(pivot.rows, 6);
        assert_eq!(pivot.cells[0][1].as_ref().unwrap().rows, 2);
        assert_eq!(
            values(0)[..6],
            [Some(40.), Some(40.), Some(40.), Some(2.), None, None]
        );
        assert_eq!(
            values(1)[..6],
            [
                Some(60.),
                Some(60.),
                Some(100.),
                Some(1.),
                Some(20.),
                Some(50.)
            ]
        );
        assert_eq!(values(1)[7], Some(20.));
        assert!(pivot.cells[2].iter().all(Option::is_none));
        assert_eq!(
            values(3)[6..],
            [Some(10.), Some(20.), Some(50.), Some(2.), None, None]
        );
        let filtered = build(
            &set,
            spec,
            &measures,
            &[(0, Match::Value("2026-02-01".into()))],
        )
        .unwrap()
        .calculate(&modes)
        .unwrap();
        assert_eq!(filtered.cells[0][1].as_ref().unwrap().value, Some(100.));
        assert_eq!(filtered.cells[0][4].as_ref().unwrap().value, None);
        assert!(filtered.calculate(&modes).is_err());
    }

    #[test]
    fn comparisons_require_an_immediate_nonzero_base_for_percent_change() {
        let mut values = [Some(-10.), Some(-5.), Some(0.), Some(1.), None, Some(3.)];
        Calculation::PercentChange.apply(&mut values).unwrap();
        assert_eq!(values, [None, Some(50.), Some(100.), None, None, None]);
    }
}
