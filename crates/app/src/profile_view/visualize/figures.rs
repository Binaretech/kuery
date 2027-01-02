//! The latest figure of a value over time, and the line that led to it.
use super::*;

pub(super) struct Trending {
    /// The last group that has a value, and it.
    pub r: usize,
    pub value: f64,
    /// How it compares with the one before, in words.
    pub change: String,
    values: Vec<Option<f64>>,
}

impl Trending {
    pub fn new(pivot: &Pivot) -> Option<Self> {
        // Rows with no date come last, and are no moment in time.
        let n = pivot
            .groups
            .iter()
            .rposition(|group| *group != Match::Null)?
            + 1;
        let values: Vec<_> = pivot.cells[..n]
            .iter()
            .map(|row| row[0].as_ref().and_then(|cell| cell.value))
            .collect();
        let r = values.iter().rposition(Option::is_some)?;
        let value = values[r]?;
        let when = caption(&pivot.groups[r]);
        let before = (0..r).rev().find_map(|i| Some((i, values[i]?)));
        let change = match before {
            None => when,
            Some((i, before)) => {
                let arrow = hover::moved(pivot, 0, before, value);
                format!("{when} · {arrow} from {}", caption(&pivot.groups[i]))
            }
        };
        Some(Self {
            r,
            value,
            change,
            values,
        })
    }

    /// The place of value `i`, from 0 to 1 across and down.
    fn place(&self, i: usize, value: f64) -> (f64, f64) {
        let shown = self.values.iter().copied().flatten();
        let (low, high) = shown.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
            (lo.min(v), hi.max(v))
        });
        let across = if self.values.len() > 1 {
            i as f64 / (self.values.len() - 1) as f64
        } else {
            0.5
        };
        let span = high - low;
        let down = if span > 0. && span.is_finite() {
            (high - value) / span
        } else {
            0.5
        };
        (across, down)
    }

    /// The runs of values with none missing between them.
    pub fn lines(&self) -> Vec<Vec<(f64, f64)>> {
        let mut lines = vec![Vec::new()];
        for (i, value) in self.values.iter().enumerate() {
            match value {
                Some(v) => lines
                    .last_mut()
                    .expect("never empty")
                    .push(self.place(i, *v)),
                None => lines.push(Vec::new()),
            }
        }
        lines.retain(|line| line.len() > 1);
        lines
    }

    /// The value nearest to a place from 0 to 1 across.
    fn nearest(&self, x: f32) -> Option<usize> {
        let at = x * (self.values.len() - 1) as f32;
        let values = self.values.iter().enumerate();
        values
            .filter(|(_, value)| value.is_some())
            .map(|(i, _)| i)
            .min_by(|a, b| (*a as f32 - at).abs().total_cmp(&(*b as f32 - at).abs()))
    }

    pub fn last(&self) -> (f64, f64) {
        self.place(self.r, self.value)
    }
}

impl Studio {
    pub(super) fn trend(&self, view: Plot, pivot: &Pivot, cx: &mut Context<Self>) -> AnyElement {
        let fill = view.tile.is_none();
        let Some(trend) = Trending::new(pivot) else {
            return message("All values are NULL. Choose another field.").into_any_element();
        };
        let lines = trend.lines();
        let (last, value, change) = (trend.r, trend.value, trend.change.clone());
        let pointed = self.pointed(view).and_then(|(r, _)| {
            let value = (*trend.values.get(r)?)?;
            Some(trend.place(r, value))
        });
        let (x, y) = pointed.unwrap_or_else(|| trend.last());
        let tracker = self.tracker(view, move |x, _, _| Some((trend.nearest(x)?, None)), cx);
        let spark = div()
            .relative()
            .w_full()
            .flex_1()
            .min_h(px(40.))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        for line in &lines {
                            let mut path = PathBuilder::stroke(px(2.));
                            for (i, (x, y)) in line.iter().enumerate() {
                                let at = point(
                                    bounds.origin.x + bounds.size.width * *x as f32,
                                    bounds.origin.y + bounds.size.height * *y as f32,
                                );
                                if i == 0 {
                                    path.move_to(at);
                                } else {
                                    path.line_to(at);
                                }
                            }
                            if let Ok(path) = path.build() {
                                window.paint_path(path, color(COLORS[0]));
                            }
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .when(pointed.is_some(), |spark| {
                spark.child(
                    div()
                        .absolute()
                        .left(relative(x as f32))
                        .h_full()
                        .w(px(1.))
                        .bg(color(theme::CONTROL_BORDER)),
                )
            })
            .child(
                div()
                    .absolute()
                    .left(relative(x as f32))
                    .top(relative(y as f32))
                    .ml(px(-4.))
                    .mt(px(-4.))
                    .size(px(8.))
                    .rounded_full()
                    .bg(color(COLORS[0])),
            )
            .child(tracker);
        v_flex()
            .w_full()
            .gap(px(12.))
            .pb(px(8.))
            .when(fill, |v| v.flex_1().min_h(px(200.)).max_h(px(360.)))
            .when(!fill, |v| v.h(px(view.height + AXIS_LABELS)))
            .child(
                mark(view, pivot, last, 0, cx)
                    .mx(px(-8.))
                    .p(px(8.))
                    .rounded(px(6.))
                    .hover(|s| s.bg(color(theme::ACTIVE)))
                    .child(
                        div()
                            .text_size(px(if fill { 40. } else { 30. }))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(display_value(pivot, 0, value)),
                    )
                    .child(charts::footnote(change)),
            )
            .child(div().flex_1().min_h_0().px(px(5.)).flex().child(spark))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::grid;
    use super::*;

    #[test]
    fn a_trend_compares_the_last_value_with_the_one_before() {
        let mut pivot = grid(&[&[80.], &[100.], &[5.], &[125.], &[9.]]);
        pivot.cells[2][0] = None;
        pivot.groups[4] = Match::Null;
        let trend = Trending::new(&pivot).unwrap();
        assert_eq!((trend.r, trend.value), (3, 125.));
        assert_eq!(trend.change, "g3 · ▲ 25.0% from g1");
        // The gap breaks the line, and one value alone draws none.
        assert_eq!(trend.lines().len(), 1);
        assert_eq!(trend.last(), (1., 0.));
        // The third month has no value to point at.
        assert_eq!(
            [0.1, 0.6, 0.9].map(|x| trend.nearest(x)),
            [0, 1, 3].map(Some)
        );
        assert!(Trending::new(&grid(&[&[1.]])).unwrap().lines().is_empty());
    }
}
