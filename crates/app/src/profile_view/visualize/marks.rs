//! Charts of the parts of a whole that need no axis: funnels and treemaps.
use super::*;

/// The first value of each group and their total, for charts whose marks are
/// areas and so cannot show a loss.
pub(super) fn parts(pivot: &Pivot) -> Result<(Vec<f64>, f64), &'static str> {
    let values: Vec<f64> = pivot
        .cells
        .iter()
        .map(|row| row[0].as_ref().and_then(|cell| cell.value).unwrap_or(0.))
        .collect();
    if values.iter().any(|v| *v < 0. || !v.is_finite()) {
        return Err("This chart needs values of zero or more. Use bars for gains and losses.");
    }
    let total: f64 = values.iter().sum();
    if total <= 0. {
        return Err("Every value is zero or NULL.");
    }
    if !total.is_finite() {
        return Err("The total exceeds the numeric range. Use bars.");
    }
    Ok((values, total))
}

/// What a stage keeps of the first one, when that is not zero.
pub(super) fn kept(values: &[f64], r: usize) -> String {
    if values[0] > 0. {
        format!("{:.1}%", values[r] / values[0] * 100.)
    } else {
        "—".into()
    }
}

/// Left, top, width and height.
type Area = [f64; 4];

/// Fills a `width` by `height` space with one rectangle per value over zero,
/// its area in proportion and as square as it comes, largest first. Each goes
/// with the place of its value.
pub(super) fn squarify(values: &[f64], width: f64, height: f64) -> Vec<(usize, Area)> {
    let mut order: Vec<usize> = (0..values.len()).filter(|i| values[*i] > 0.).collect();
    order.sort_by(|a, b| values[*b].total_cmp(&values[*a]));
    let total: f64 = order.iter().map(|i| values[*i]).sum();
    let area = |i: &usize| values[*i] / total * width * height;
    let (mut x, mut y, mut w, mut h) = (0., 0., width, height);
    let mut placed = Vec::with_capacity(order.len());
    let mut rest = &order[..];
    while !rest.is_empty() {
        let side = w.min(h);
        // Rounding may leave no room for what is too small to see.
        if side <= 0. {
            break;
        }
        // The longest side over the shortest, of the worst of the first `n`
        // when they share a row.
        let worst = |n: usize| {
            let sum: f64 = rest[..n].iter().map(area).sum();
            let (largest, smallest) = (area(&rest[0]), area(&rest[n - 1]));
            let square = (side / sum) * (side / sum);
            (largest * square).max(1. / (smallest * square))
        };
        let mut n = 1;
        while n < rest.len() && worst(n + 1) <= worst(n) {
            n += 1;
        }
        let (row, others) = rest.split_at(n);
        let depth = row.iter().map(area).sum::<f64>() / side;
        let mut at = 0.;
        for i in row {
            let length = area(i) / depth;
            placed.push((
                *i,
                if w >= h {
                    [x, y + at, depth, length]
                } else {
                    [x + at, y, length, depth]
                },
            ));
            at += length;
        }
        if w >= h {
            x += depth;
            w -= depth;
        } else {
            y += depth;
            h -= depth;
        }
        rest = others;
    }
    placed
}

/// How strong the one colour of a treemap is, so that text on it reads.
pub(super) fn strength(value: f64, largest: f64) -> f64 {
    0.18 + 0.42 * value / largest
}

impl Studio {
    /// One centred bar per group, and what it keeps of the first.
    pub(super) fn funnel(
        &self,
        view: Plot,
        pivot: &Pivot,
        mono: SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let fill = view.tile.is_none();
        let values = match parts(pivot) {
            Ok((values, _)) => values,
            Err(error) => return message(error).into_any_element(),
        };
        let largest = values.iter().copied().fold(0., f64::max);
        let mut rows = Vec::with_capacity(values.len());
        for (r, value) in values.iter().enumerate() {
            let width = (value / largest) as f32;
            let share = kept(&values, r);
            let tip = format!("{}\n{share} of the first", describe(pivot, r, 0));
            rows.push(
                h_flex()
                    .h(px(if fill { 38. } else { 30. }))
                    .gap(px(10.))
                    .child(
                        div()
                            .w(px(110.))
                            .flex_shrink_0()
                            .text_right()
                            .truncate()
                            .text_color(color(theme::TEXT_SECONDARY))
                            .child(caption(&pivot.groups[r])),
                    )
                    .child(
                        div().relative().flex_1().min_w_0().h_full().child(
                            mark_with(view, pivot, r, 0, Some(tip), cx)
                                .absolute()
                                .left(relative((1. - width) / 2.))
                                .w(relative(width))
                                .min_w(px(1.))
                                .top(px(2.))
                                .bottom(px(2.))
                                .rounded(px(3.))
                                .bg(color(COLORS[0]).opacity(0.86))
                                .hover(|s| s.bg(color(COLORS[0]))),
                        ),
                    )
                    .child(
                        div()
                            .w(px(64.))
                            .flex_shrink_0()
                            .text_right()
                            .font_family(mono.clone())
                            .text_size(px(11.))
                            .child(short_value(pivot, 0, *value)),
                    )
                    .child(
                        div()
                            .w(px(52.))
                            .flex_shrink_0()
                            .text_right()
                            .text_color(color(theme::TEXT_TERTIARY))
                            .child(share),
                    ),
            );
        }
        div()
            .id(("visual-funnel", view.id()))
            .overflow_y_scroll()
            .w_full()
            .when(fill, |list| list.flex_1().min_h_0())
            .when(!fill, |list| list.h(px(view.height + AXIS_LABELS)))
            .text_size(px(11.5))
            .child(v_flex().py_1().children(rows))
            .into_any_element()
    }

    /// One rectangle per group, its area the group's share of the total.
    pub(super) fn treemap(&self, view: Plot, pivot: &Pivot, cx: &mut Context<Self>) -> AnyElement {
        let fill = view.tile.is_none();
        let (values, total) = match parts(pivot) {
            Ok(parts) => parts,
            Err(error) => return message(error).into_any_element(),
        };
        // About the room it gets: places are relative, so it follows the rest.
        let (width, height) = (
            f64::from(view.width),
            f64::from(if fill {
                420.
            } else {
                view.height + AXIS_LABELS
            }),
        );
        let largest = values.iter().copied().fold(0., f64::max);
        let mut map = div()
            .relative()
            .w_full()
            .when(fill, |map| map.flex_1().min_h(px(260.)))
            .when(!fill, |map| map.h(px(view.height + AXIS_LABELS)))
            .text_size(px(11.5));
        for (r, [x, y, w, h]) in squarify(&values, width, height) {
            let share = format!("{:.1}%", values[r] / total * 100.);
            let tip = format!("{}\n{share} of the total", describe(pivot, r, 0));
            let shade = strength(values[r], largest) as f32;
            map = map.child(
                mark_with(view, pivot, r, 0, Some(tip), cx)
                    .absolute()
                    .left(relative((x / width) as f32))
                    .top(relative((y / height) as f32))
                    .w(relative((w / width) as f32))
                    .h(relative((h / height) as f32))
                    .overflow_hidden()
                    .border_1()
                    .border_color(color(theme::SIDEBAR))
                    .rounded(px(3.))
                    .bg(color(COLORS[0]).opacity(shade))
                    .hover(|s| s.border_color(color(theme::TEXT)))
                    .when(w > 52. && h > 24., |area| {
                        area.px(px(6.)).pt(px(4.)).child(
                            div()
                                .truncate()
                                .text_color(color(theme::TEXT))
                                .child(caption(&pivot.groups[r])),
                        )
                    })
                    .when(w > 64. && h > 42., |area| {
                        area.child(
                            div()
                                .truncate()
                                .text_color(color(theme::TEXT))
                                .child(format!("{} · {share}", short_value(pivot, 0, values[r]))),
                        )
                    }),
            );
        }
        map.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_treemap_fills_its_space_in_proportion() {
        let values = [6., 0., 6., 4., 3., 2., 2., 1.];
        let areas = squarify(&values, 600., 400.);
        assert_eq!(areas.len(), 7);
        for (i, [x, y, w, h]) in &areas {
            assert!((w * h - values[*i] * 10_000.).abs() < 1e-6);
            assert!(*x >= 0. && *y >= 0. && x + w <= 600.001 && y + h <= 400.001);
            assert!((w / h).max(h / w) < 4., "{w} by {h}");
        }
        for (n, (_, a)) in areas.iter().enumerate() {
            for (_, b) in &areas[n + 1..] {
                let across = (a[0] + a[2]).min(b[0] + b[2]) - a[0].max(b[0]);
                let down = (a[1] + a[3]).min(b[1] + b[3]) - a[1].max(b[1]);
                assert!(across < 1e-6 || down < 1e-6, "{a:?} over {b:?}");
            }
        }
    }

    #[test]
    fn a_funnel_measures_each_stage_against_the_first() {
        let values = [200., 50., 0.];
        assert_eq!(
            [0, 1, 2].map(|r| kept(&values, r)),
            ["100.0%", "25.0%", "0.0%"]
        );
        assert_eq!(kept(&[0., 5.], 1), "—");
    }
}
