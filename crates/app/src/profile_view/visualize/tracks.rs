//! Charts with one horizontal track per group, over a scale they share: the
//! gap between values, a value against its target, and box plots.
use super::*;

/// What a track shows, with its places on the scale from 0 to 1.
pub(super) struct Track {
    /// The line or bar under the marks.
    pub span: Option<(f64, f64)>,
    /// The quartiles of a box plot.
    pub inner: Option<(f64, f64)>,
    /// The column of each value and its place.
    pub marks: Vec<(usize, f64)>,
    /// What the track comes to, at its end.
    pub note: String,
}

pub(super) struct Tracks {
    pub rows: Vec<Track>,
    /// The gridlines: their place and their label.
    pub ticks: Vec<(f64, String)>,
}

/// Round limits around `values`, and the gridlines between them.
pub(super) fn limits(values: impl Iterator<Item = f64>) -> (f64, f64, Vec<f64>) {
    let (lo, hi) = values.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
        (lo.min(v), hi.max(v))
    });
    // Keep zero in view when it is close: the size of a value reads true.
    let lo = if lo > 0. && lo < hi * 0.5 { 0. } else { lo };
    let (lo, hi) = if lo == hi {
        (lo - 1., hi + 1.)
    } else {
        (lo, hi)
    };
    let step = nice_step((hi - lo) / 4.);
    let (lo, hi) = ((lo / step).floor() * step, (hi / step).ceil() * step);
    let count = ((hi - lo) / step).round().min(12.);
    let ticks = (0..=count as usize).map(|i| lo + step * i as f64).collect();
    (lo, hi, ticks)
}

impl Tracks {
    pub fn new(pivot: &Pivot, shape: Shape) -> Result<Self, &'static str> {
        let series = pivot.cells[0].len();
        let used = match shape {
            Shape::Bullet if series < 2 => {
                return Err("Add a second value: the first is measured against it.");
            }
            Shape::Dumbbell if series < 2 => {
                return Err("Add a second value, or a field in Color, to show the gap.");
            }
            Shape::Bullet => 2,
            _ => series,
        };
        let value = |r: usize, c: usize| pivot.cells[r][c].as_ref().and_then(|cell| cell.value);
        let all = (0..pivot.groups.len()).flat_map(|r| (0..used).filter_map(move |c| value(r, c)));
        if all.clone().next().is_none() {
            return Err("All values are NULL. Choose another field.");
        }
        // A bar starts at zero; points only need the room between them.
        let base = (shape == Shape::Bullet).then_some(0.);
        let (low, high, ticks) = limits(all.chain(base));
        if !(high - low).is_finite() {
            return Err("The values are too far apart to chart.");
        }
        let at = |v: f64| (v - low) / (high - low);
        let rows = (0..pivot.groups.len())
            .map(|r| {
                let values: Vec<_> = (0..used).map(|c| value(r, c)).collect();
                let shown = values.iter().copied().flatten();
                let (from, to) = shown.fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| {
                    (a.min(v), b.max(v))
                });
                let mut track = Track {
                    span: (from <= to).then(|| (at(from), at(to))),
                    inner: None,
                    marks: Vec::new(),
                    note: String::new(),
                };
                let place = |c: usize| values[c].map(|v| (c, at(v)));
                match shape {
                    Shape::Bullet => {
                        track.span = values[0].map(|v| (at(v.min(0.)), at(v.max(0.))));
                        track.marks.extend(place(1));
                        if let [Some(v), Some(target)] = values[..]
                            && target != 0.
                        {
                            track.note = formatted(v / target * 100., true);
                        }
                    }
                    Shape::BoxPlot => {
                        if let [_, Some(q1), Some(median), Some(q3), _] = values[..] {
                            track.inner = Some((at(q1), at(q3)));
                            track.note = short_value(pivot, 2, median);
                        }
                        track.marks.extend(place(2));
                    }
                    _ => {
                        track.marks.extend((0..used).filter_map(place));
                        if let [Some(a), Some(b)] = values[..] {
                            let sign = if b > a { "+" } else { "" };
                            track.note = format!("{sign}{}", short_value(pivot, 1, b - a));
                        }
                    }
                }
                track
            })
            .collect();
        let percent = pivot.calculations.iter().all(|c| c.is_percent());
        Ok(Self {
            rows,
            ticks: ticks
                .into_iter()
                .map(|v| {
                    let label = if percent {
                        formatted(v, true)
                    } else {
                        compact(v)
                    };
                    (at(v), label)
                })
                .collect(),
        })
    }
}

/// Every value of group `r`, by name.
pub(super) fn track_tip(pivot: &Pivot, columns: &[String], r: usize) -> String {
    let mut tip = caption(&pivot.groups[r]);
    for (name, (c, cell)) in columns.iter().zip(pivot.cells[r].iter().enumerate()) {
        let value = cell.as_ref().and_then(|cell| cell.value);
        let value = value.map_or_else(|| "NULL".into(), |v| display_value(pivot, c, v));
        tip.push_str(&format!("\n{}: {value}", readable(name)));
    }
    tip
}

impl Studio {
    pub(super) fn tracks(
        &self,
        view: Plot,
        pivot: &Pivot,
        columns: &[String],
        mono: SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let fill = view.tile.is_none();
        let tracks = match Tracks::new(pivot, view.shape) {
            Ok(tracks) => tracks,
            Err(error) => return message(error).into_any_element(),
        };
        let chars = pivot
            .groups
            .iter()
            .map(|g| caption(g).chars().count())
            .max()
            .unwrap_or(1) as f32;
        let names = (chars * 6.6 + 12.).clamp(56., 200.);
        const NOTES: f32 = 64.;
        let mut rows = Vec::with_capacity(pivot.groups.len());
        for (r, track) in tracks.rows.iter().enumerate() {
            let tip = track_tip(pivot, columns, r);
            let mut line = div().relative().flex_1().min_w_0().h_full();
            for (at, _) in &tracks.ticks {
                line = line.child(
                    div()
                        .absolute()
                        .left(relative(*at as f32))
                        .w(px(1.))
                        .h_full()
                        .bg(color(theme::HAIRLINE)),
                );
            }
            let quiet = view.focus.quiet_group(r);
            // The first column with rows takes the clicks on the span.
            let first = pivot.cells[r].iter().position(Option::is_some).unwrap_or(0);
            let span = |(from, to): (f64, f64)| {
                div()
                    .absolute()
                    .left(relative(from as f32))
                    .w(relative((to - from) as f32))
                    .min_w(px(1.))
            };
            let bullet = view.shape == Shape::Bullet;
            let boxed = view.shape == Shape::BoxPlot;
            if let Some((from, to)) = track.span {
                line = if bullet {
                    line.child(
                        mark_with(view, pivot, r, first, Some(tip.clone()), cx)
                            .absolute()
                            .left(relative(from as f32))
                            .w(relative((to - from) as f32))
                            .min_w(px(1.))
                            .top(relative(0.25))
                            .h(relative(0.5))
                            .rounded(px(3.))
                            .bg(color(COLORS[0]).opacity(0.86))
                            .hover(|s| s.bg(color(COLORS[0]))),
                    )
                } else {
                    line.child(
                        span((from, to))
                            .when(quiet, |line| line.opacity(QUIET))
                            .top(relative(0.5))
                            .h(px(2.))
                            .mt(px(-1.))
                            .bg(color(OTHER)),
                    )
                };
            }
            if let Some((from, to)) = track.inner {
                line = line.child(
                    mark_with(view, pivot, r, first, Some(tip.clone()), cx)
                        .absolute()
                        .left(relative(from as f32))
                        .w(relative((to - from) as f32))
                        .min_w(px(2.))
                        .top(relative(0.18))
                        .h(relative(0.64))
                        .rounded(px(3.))
                        .border_1()
                        .border_color(color(COLORS[0]))
                        .bg(color(0x24466f))
                        .hover(|s| s.border_color(color(theme::TEXT))),
                );
            }
            for (c, at) in &track.marks {
                let c = *c;
                line = if bullet || boxed {
                    line.child(
                        div()
                            .when(quiet, |line| line.opacity(QUIET))
                            .absolute()
                            .left(relative(*at as f32))
                            .ml(px(-1.))
                            .w(px(2.))
                            .top(relative(if boxed { 0.18 } else { 0.1 }))
                            .h(relative(if boxed { 0.64 } else { 0.8 }))
                            .bg(color(theme::TEXT)),
                    )
                } else {
                    let tone = COLORS[c];
                    line.child(
                        mark_with(view, pivot, r, c, Some(tip.clone()), cx)
                            .absolute()
                            .left(relative(*at as f32))
                            .top(relative(0.5))
                            .ml(px(-6.))
                            .mt(px(-6.))
                            .size(px(12.))
                            .rounded_full()
                            .border_1()
                            .border_color(color(theme::SIDEBAR))
                            .bg(color(tone))
                            .hover(|s| s.border_color(color(theme::TEXT))),
                    )
                };
            }
            rows.push(
                h_flex()
                    .h(px(28.))
                    .gap(px(10.))
                    .child(
                        div()
                            .w(px(names))
                            .flex_shrink_0()
                            .text_right()
                            .truncate()
                            .text_color(color(theme::TEXT_SECONDARY))
                            .child(caption(&pivot.groups[r])),
                    )
                    .child(line)
                    .child(
                        div()
                            .w(px(NOTES))
                            .flex_shrink_0()
                            .font_family(mono.clone())
                            .text_size(px(11.))
                            .text_color(color(theme::TEXT_SECONDARY))
                            .child(track.note.clone()),
                    ),
            );
        }
        let scale =
            h_flex()
                .h(px(20.))
                .flex_shrink_0()
                .gap(px(10.))
                .child(div().w(px(names)).flex_shrink_0())
                .child(div().relative().flex_1().min_w_0().h_full().children(
                    tracks.ticks.iter().map(|(at, label)| {
                        div()
                            .absolute()
                            .left(relative(*at as f32))
                            .ml(px(-30.))
                            .w(px(60.))
                            .text_center()
                            .child(label.clone())
                    }),
                ))
                .child(div().w(px(NOTES)).flex_shrink_0())
                .font_family(mono)
                .text_size(px(10.5))
                .text_color(color(theme::TEXT_TERTIARY));
        v_flex()
            .w_full()
            .when(fill, |list| list.flex_1().min_h_0())
            .when(!fill, |list| list.h(px(view.height + AXIS_LABELS)))
            .text_size(px(11.5))
            .child(
                div()
                    .id(("visual-tracks", view.id()))
                    .overflow_y_scroll()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .child(v_flex().py_1().children(rows)),
            )
            .child(scale)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::grid;
    use super::*;

    #[test]
    fn a_bullet_starts_at_zero_and_says_how_much_of_the_target_it_is() {
        let tracks = Tracks::new(&grid(&[&[50., 100.], &[150., 100.]]), Shape::Bullet).unwrap();
        assert_eq!(tracks.rows[0].span, Some((0., 0.25)));
        assert_eq!(tracks.rows[0].marks, [(1, 0.5)]);
        assert_eq!(tracks.rows[0].note, "50%");
        assert_eq!(tracks.rows[1].note, "150%");
        assert!(Tracks::new(&grid(&[&[1.]]), Shape::Bullet).is_err());
    }

    #[test]
    fn a_dumbbell_spans_its_values_and_gives_the_gap() {
        let tracks = Tracks::new(&grid(&[&[30., 10.], &[20., 40.]]), Shape::Dumbbell).unwrap();
        assert_eq!(tracks.rows[0].span, Some((0.25, 0.75)));
        assert_eq!(tracks.rows[0].marks, [(0, 0.75), (1, 0.25)]);
        assert_eq!(tracks.rows[0].note, "-20");
        assert_eq!(tracks.rows[1].note, "+20");
    }

    #[test]
    fn a_box_keeps_its_scale_away_from_zero() {
        let pivot = grid(&[&[100., 110., 120., 130., 140.]]);
        let tracks = Tracks::new(&pivot, Shape::BoxPlot).unwrap();
        assert_eq!(tracks.ticks[0], (0., "100".into()));
        assert_eq!(tracks.rows[0].inner, Some((0.25, 0.75)));
        assert_eq!(tracks.rows[0].note, "120");
    }
}
