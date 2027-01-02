//! The detail of what the cursor is over: a card with every value of the
//! place, how each compares and the rows behind it.
use super::*;
use gpui_kit::{
    HitboxBehavior, MouseExitEvent, MouseMoveEvent, Pixels, Point, Size, anchored, deferred,
};

/// Short: a chart is read by moving over it.
pub(super) const DELAY: std::time::Duration = std::time::Duration::from_millis(80);

/// A place of a chart: its group, or the part of a ring, and its column.
pub(super) type Place = (usize, Option<usize>);

/// The place under the cursor in a chart that follows it.
pub(super) struct Pointed {
    /// The chart, by [`Plot::id`].
    view: usize,
    place: Place,
    at: Point<Pixels>,
}

#[derive(Debug, PartialEq)]
struct Line {
    tone: Option<u32>,
    name: String,
    value: String,
    /// The one under the cursor, among several.
    strong: bool,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Detail {
    title: String,
    /// What is measured, when the lines name something else.
    about: String,
    lines: Vec<Line>,
    notes: Vec<String>,
}

/// What a pivot does not say about its chart.
#[derive(Clone, Copy, Default)]
pub(super) struct Reading {
    /// The groups are periods in order, so each follows from the one before.
    pub dated: bool,
    /// The values of a group add up to one of their own.
    pub adds: bool,
}

/// How a value moved from the one before it: `▲ 25.0%`.
pub(super) fn moved(pivot: &Pivot, column: usize, before: f64, value: f64) -> String {
    let by = value - before;
    let percent = pivot.calculations[column % pivot.measures.len()].is_percent();
    let size = if percent {
        format!("{} points", number((by.abs() * 100.).round() / 100.))
    } else if before != 0. {
        format!("{:.1}%", (by / before).abs() * 100.)
    } else {
        compact(by.abs())
    };
    if by > 0. {
        format!("▲ {size}")
    } else if by < 0. {
        format!("▼ {size}")
    } else {
        "No change".into()
    }
}

/// How many slices of a donut with `groups` stand for one group. The rest
/// share the last slice.
pub(super) fn slices(groups: usize) -> usize {
    if groups > DONUT_SLICES {
        DONUT_SLICES - 1
    } else {
        groups
    }
}

/// The slice at `(x, y)` from the centre of a ring of radius 1.
fn slice_at(values: &[f64], x: f64, y: f64) -> Option<usize> {
    if !(DONUT_HOLE..=1.).contains(&x.hypot(y)) {
        return None;
    }
    let turn = (y.atan2(x) + std::f64::consts::FRAC_PI_2).rem_euclid(std::f64::consts::TAU);
    let mut left = turn / std::f64::consts::TAU * values.iter().sum::<f64>();
    let last = values.iter().rposition(|v| *v > 0.)?;
    for (i, value) in values.iter().enumerate() {
        if left < *value {
            return Some(i);
        }
        left -= value;
    }
    Some(last)
}

/// Finds the slice at a place of the square around a ring, from 0 to 1.
pub(super) fn ring(values: Vec<f64>) -> impl Fn(f32, f32, Size<Pixels>) -> Option<Place> {
    move |x, y, _| {
        let from = |v: f32| f64::from(v) * 2. - 1.;
        Some((slice_at(&values, from(x), from(y))?, None))
    }
}

impl Detail {
    /// The values of group `r`, or only that of column `c` in the charts
    /// where each mark stands alone.
    pub fn new(
        pivot: &Pivot,
        shape: Shape,
        r: usize,
        c: Option<usize>,
        reading: Reading,
    ) -> Option<Self> {
        let m = pivot.measures.len();
        let measure = |c: usize| readable(&pivot.measures[c % m]);
        let first = || {
            let row = pivot.cells.iter();
            row.map(|row| row[0].as_ref().and_then(|cell| cell.value).unwrap_or(0.))
                .collect::<Vec<_>>()
        };
        let share = |part: f64, whole: f64| format!("{:.1}%", part / whole * 100.);
        let only = |name: String, value: f64| {
            vec![Line {
                tone: None,
                name,
                value: display_value(pivot, 0, value),
                strong: false,
            }]
        };
        if shape == Shape::Waterfall && r == pivot.groups.len() {
            let (_, total) = steps(pivot).pop()?[0]?;
            return Some(Self {
                title: "Total".into(),
                lines: only(measure(0), total),
                ..Self::default()
            });
        }
        if shape == Shape::Donut && r == slices(pivot.groups.len()) && r < pivot.groups.len() {
            let values = first();
            let rest: f64 = values[r..].iter().sum();
            return Some(Self {
                title: format!("{} others", values.len() - r),
                lines: only(measure(0), rest),
                notes: vec![format!(
                    "{} of the total",
                    share(rest, values.iter().sum::<f64>())
                )],
                ..Self::default()
            });
        }
        let (row, group) = (pivot.cells.get(r)?, pivot.groups.get(r)?);
        let value = |c: usize| row.get(c)?.as_ref()?.value;
        let given = c;
        let column = c.unwrap_or(0).min(row.len().checked_sub(1)?);
        let split = pivot.series.get(column / m).map(caption);
        let (columns, alone) = match shape {
            _ if shape.single() => (0..1, false),
            Shape::Pivot | Shape::Flow => (column..column + 1, true),
            Shape::Scatter => {
                let start = column / m * m;
                (start..start + m.min(3), true)
            }
            _ => (0..row.len(), false),
        };
        let title = match split {
            Some(split) if shape == Shape::Flow => format!("{} → {split}", caption(group)),
            Some(split) if alone => format!("{} · {split}", caption(group)),
            _ => caption(group),
        };
        let named = !alone && !shape.single() && !pivot.series.is_empty();
        let name = |c: usize| match pivot.series.get(c / m) {
            Some(split) if named && m > 1 => format!("{} · {}", caption(split), measure(c)),
            Some(split) if named => caption(split),
            _ => measure(c),
        };
        let mut spans = if shape == Shape::StackedPercent {
            intervals((0..row.len()).map(value), true)
        } else {
            Vec::new()
        };
        as_shares(&mut spans);
        let several = columns.len() > 1;
        let coloured = several && !alone && !matches!(shape, Shape::Bullet | Shape::BoxPlot);
        let mut lines: Vec<_> = columns
            .clone()
            .map(|c| {
                let mut shown = match value(c) {
                    Some(v) => display_value(pivot, c, v),
                    None if row[c].is_none() => "—".into(),
                    None => "NULL".into(),
                };
                if let Some(Some((from, to))) = spans.get(c) {
                    shown = format!("{shown} · {}", formatted((to - from).abs(), true));
                }
                Line {
                    tone: COLORS.get(c).copied().filter(|_| coloured),
                    name: name(c),
                    value: shown,
                    strong: several && !alone && given == Some(c),
                }
            })
            .collect();
        let stacked = matches!(shape, Shape::Stacked | Shape::StackedArea);
        if stacked && several && m == 1 && reading.adds {
            let total = columns.clone().filter_map(value).sum();
            lines.extend(only("Total".into(), total));
        }
        let mut notes = Vec::new();
        if let Some(v) = value(column) {
            let before = (0..r).rev().find_map(|i| {
                let cell = pivot.cells[i].get(column)?.as_ref()?;
                Some((i, cell.value?))
            });
            if let Some((i, before)) = before
                && reading.dated
                && *group != Match::Null
                && (given.is_some() || !several)
            {
                let who = if several {
                    format!("{}: ", name(column))
                } else {
                    String::new()
                };
                let change = moved(pivot, column, before, v);
                notes.push(format!("{who}{change} from {}", caption(&pivot.groups[i])));
            }
            match shape {
                Shape::Donut | Shape::Treemap => {
                    let total = first().iter().sum::<f64>();
                    notes.push(format!("{} of the total", share(v, total)));
                }
                Shape::Funnel => notes.push(format!("{} of the first", marks::kept(&first(), r))),
                Shape::Waterfall => {
                    if let Some((_, sum)) = steps(pivot)[r][0] {
                        notes.push(format!("{} so far", display_value(pivot, 0, sum)));
                    }
                }
                Shape::Flow => {
                    let from: f64 = (0..row.len()).step_by(m).filter_map(value).sum();
                    let to = pivot.cells.iter();
                    let to: f64 = to.filter_map(|row| row[column].as_ref()?.value).sum();
                    notes.push(format!("{} of {}", share(v, from), caption(group)));
                    if let Some(split) = pivot.series.get(column / m) {
                        notes.push(format!("{} of {}", share(v, to), caption(split)));
                    }
                }
                _ => {}
            }
        }
        // The measures of a split come from the same rows.
        let rows = |c: usize| row[c].as_ref().map_or(0, |cell| cell.rows);
        let rows = if alone || shape.single() {
            rows(column)
        } else {
            (0..row.len()).step_by(m).map(rows).sum()
        };
        let plural = if rows == 1 { "row" } else { "rows" };
        notes.push(format!("{} {plural}", thousands(rows as u64)));
        Some(Self {
            title,
            about: if named && m == 1 {
                measure(0)
            } else {
                String::new()
            },
            lines,
            notes,
        })
    }

    fn element(&self) -> Div {
        v_flex()
            .py(px(4.))
            .gap(px(3.))
            .max_w(px(340.))
            .text_size(px(12.))
            .text_color(color(theme::TEXT_SECONDARY))
            .child(
                div()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(color(theme::TEXT))
                    .child(self.title.clone()),
            )
            .when(!self.about.is_empty(), |card| {
                card.child(
                    div()
                        .truncate()
                        .text_color(color(theme::TEXT_TERTIARY))
                        .child(self.about.clone()),
                )
            })
            .children(self.lines.iter().map(|line| {
                h_flex()
                    .gap(px(7.))
                    .when(line.strong, |row| {
                        row.font_weight(FontWeight::SEMIBOLD)
                            .text_color(color(theme::TEXT))
                    })
                    .children(line.tone.map(|tone| {
                        div()
                            .size(px(8.))
                            .flex_shrink_0()
                            .rounded(px(2.))
                            .bg(color(tone))
                    }))
                    .child(div().flex_1().min_w_0().truncate().child(line.name.clone()))
                    .child(
                        div()
                            .flex_shrink_0()
                            .pl(px(12.))
                            .text_color(color(theme::TEXT))
                            .child(line.value.clone()),
                    )
            }))
            .children(self.notes.iter().map(|note| {
                div()
                    .text_size(px(11.))
                    .text_color(color(theme::TEXT_TERTIARY))
                    .child(note.clone())
            }))
    }
}

impl Studio {
    fn detail(&self, view: Plot, pivot: &Pivot, (r, c): Place) -> Option<Detail> {
        let (sort, measure) = match view.tile {
            Some(i) => {
                let chart = self.dashboard.charts.get(i)?;
                (chart.sort, chart.measures.first())
            }
            None => (self.sort, self.measures.first()),
        };
        let reading = Reading {
            dated: view.spec.period.is_some() && (sort.is_natural() || !view.shape.ordered()),
            adds: measure.is_some_and(Metric::adds),
        };
        Detail::new(pivot, view.shape, r, c, reading)
    }

    /// The detail of a mark, as its tooltip. Worked out when it shows: a
    /// chart can have thousands of marks.
    pub(super) fn mark_detail(&self, view: Plot, r: usize, c: usize) -> Option<Detail> {
        let output = match view.tile {
            Some(i) => self.dashboard.results.get(i),
            None => self.output.as_ref(),
        };
        let pivot = output?.as_ref().ok()?;
        let mut detail = self.detail(view, pivot, (r, Some(c)))?;
        if view.tile.is_some() {
            detail
                .notes
                .push("Click to filter, Shift-click for its rows".into());
        }
        Some(detail)
    }

    /// The place of chart `view` under the cursor.
    pub(super) fn pointed(&self, view: Plot) -> Option<Place> {
        let pointed = self.pointed.as_ref()?;
        (pointed.view == view.id()).then_some(pointed.place)
    }

    fn point_at(
        &mut self,
        view: usize,
        place: Option<Place>,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let now = self.pointed.as_ref().filter(|p| p.view == view);
        if now.map(|p| p.place) == place {
            return;
        }
        self.pointed = place.map(|place| Pointed { view, place, at });
        cx.notify();
    }

    /// Follows the cursor over the element it fills. `find` gets where it
    /// is, from 0 to 1 across and down, and the size of the element.
    pub(super) fn tracker(
        &self,
        view: Plot,
        find: impl Fn(f32, f32, Size<Pixels>) -> Option<Place> + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = view.id();
        let studio = cx.entity().downgrade();
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |bounds, hitbox, window, _| {
                let left = studio.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if !phase.bubble() {
                        return;
                    }
                    let over = event.pressed_button.is_none() && hitbox.is_hovered(window);
                    let from = event.position - bounds.origin;
                    let place = over
                        .then(|| {
                            let x = from.x / bounds.size.width;
                            let y = from.y / bounds.size.height;
                            find(x, y, bounds.size)
                        })
                        .flatten();
                    studio
                        .update(cx, |studio, cx| {
                            studio.point_at(id, place, event.position, cx)
                        })
                        .ok();
                });
                window.on_mouse_event(move |event: &MouseExitEvent, _, _, cx| {
                    left.update(cx, |studio, cx| {
                        studio.point_at(id, None, event.position, cx)
                    })
                    .ok();
                });
            },
        )
        .absolute()
        .size_full()
        .into_any_element()
    }

    /// The card next to the cursor, over the chart it follows.
    pub(super) fn hover_card(&self, view: Plot, pivot: &Pivot) -> Option<impl IntoElement> {
        let pointed = self.pointed.as_ref().filter(|p| p.view == view.id())?;
        let detail = self.detail(view, pivot, pointed.place)?;
        Some(deferred(
            anchored()
                .position(pointed.at)
                .offset(point(px(14.), px(14.)))
                .snap_to_window_with_margin(px(8.))
                .child(
                    detail
                        .element()
                        .px(px(10.))
                        .bg(color(theme::CONTROL))
                        .border_1()
                        .border_color(color(theme::CONTROL_BORDER))
                        .rounded(px(6.))
                        .shadow_md(),
                ),
        ))
    }
}

/// The tooltip of the mark of group `r` and column `c`.
pub(super) fn tooltip(
    view: Plot,
    r: usize,
    c: usize,
    cx: &Context<Studio>,
) -> impl Fn(&mut Window, &mut App) -> gpui_kit::AnyView + use<> {
    let studio = cx.entity().downgrade();
    move |window, cx| {
        let detail = studio
            .upgrade()
            .and_then(|studio| studio.read(cx).mark_detail(view, r, c))
            .unwrap_or_default();
        Tooltip::element(move |_, _| detail.element()).build(window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{grid, open_studio};
    use super::*;
    use gpui::TestAppContext;

    fn split(rows: &[&[f64]]) -> Pivot {
        let mut pivot = grid(rows);
        pivot.measures.truncate(1);
        pivot.calculations.truncate(1);
        pivot.series = (0..rows[0].len())
            .map(|k| Match::Value(format!("s{k}")))
            .collect();
        pivot
    }

    const DATED: Reading = Reading {
        dated: true,
        adds: true,
    };

    #[test]
    fn a_group_lists_every_value_and_marks_the_nearest() {
        let pivot = split(&[&[10., 30.], &[20., 15.]]);
        let detail = Detail::new(&pivot, Shape::Stacked, 1, Some(1), DATED).unwrap();
        let lines: Vec<_> = detail
            .lines
            .iter()
            .map(|l| (l.name.as_str(), l.value.as_str(), l.strong))
            .collect();
        assert_eq!(
            lines,
            [
                ("s0", "20", false),
                ("s1", "15", true),
                ("Total", "35", false)
            ]
        );
        assert_eq!(detail.notes, ["s1: ▼ 50.0% from g0", "2 rows"]);
        let detail = Detail::new(&pivot, Shape::StackedPercent, 0, None, DATED).unwrap();
        assert_eq!(detail.lines[1].value, "30 · 75%");
        assert!(detail.lines.iter().all(|line| !line.strong));
        assert_eq!(detail.notes, ["2 rows"]);
    }

    #[test]
    fn a_part_says_its_share() {
        let notes = |pivot: &Pivot, shape, r, c| {
            Detail::new(pivot, shape, r, c, Reading::default())
                .unwrap()
                .notes
        };
        let pivot = grid(&[&[30.], &[10.]]);
        assert_eq!(
            notes(&pivot, Shape::Donut, 1, None),
            ["25.0% of the total", "1 row"]
        );
        assert_eq!(
            notes(&pivot, Shape::Waterfall, 1, None),
            ["40 so far", "1 row"]
        );
        let total = Detail::new(&pivot, Shape::Waterfall, 2, None, DATED).unwrap();
        assert_eq!(
            (total.title.as_str(), total.lines[0].value.as_str()),
            ("Total", "40")
        );
        let pivot = split(&[&[10., 30.], &[10., 0.]]);
        assert_eq!(
            notes(&pivot, Shape::Flow, 0, Some(0)),
            ["25.0% of g0", "50.0% of s0", "1 row"]
        );
        assert!(Detail::new(&pivot, Shape::Lines, 9, None, DATED).is_none());
    }

    #[test]
    fn the_rest_of_a_donut_adds_up() {
        let rows = vec![[1.]; 12];
        let rows: Vec<&[f64]> = rows.iter().map(|row| row.as_slice()).collect();
        let detail = Detail::new(&grid(&rows), Shape::Donut, 9, None, DATED).unwrap();
        assert_eq!(detail.title, "3 others");
        assert_eq!(detail.notes, ["25.0% of the total"]);
    }

    #[test]
    fn a_ring_finds_the_slice_under_the_cursor() {
        // A quarter, a half and a quarter, clockwise from the top.
        let values = [1., 2., 0., 1.];
        assert_eq!(slice_at(&values, 0.5, -0.6), Some(0));
        assert_eq!(slice_at(&values, 0.1, 0.8), Some(1));
        assert_eq!(slice_at(&values, -0.5, -0.6), Some(3));
        assert_eq!(slice_at(&values, 0.1, 0.1), None);
        assert_eq!(slice_at(&values, 0.9, 0.9), None);
    }

    #[gpui::test]
    fn the_card_draws_over_every_chart_that_follows_the_cursor(cx: &mut TestAppContext) {
        let (window, panel, _source) = open_studio(cx);
        cx.run_until_parked();
        for shape in [
            Shape::Bars,
            Shape::Lines,
            Shape::StackedArea,
            Shape::Waterfall,
            Shape::Histogram,
            Shape::Trend,
        ] {
            cx.update(|cx| {
                panel.update(cx, |panel, cx| {
                    panel.set_shape(shape, cx);
                    panel.point_at(0, Some((0, Some(0))), Point::default(), cx);
                })
            });
            cx.run_until_parked();
            cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
                .unwrap();
            cx.update(|cx| {
                let studio = panel.read(cx);
                let Some(Ok(pivot)) = &studio.output else {
                    panic!("{} has no data", shape.name());
                };
                let view = Plot {
                    query: studio.current,
                    spec: studio.chart().drawn(),
                    shape,
                    height: 0.,
                    width: 320.,
                    focus: Focus::default(),
                    tile: None,
                };
                // A loss leaves no area to stack, but the group still reads.
                assert!(studio.hover_card(view, pivot).is_some(), "{}", shape.name());
            });
        }
        cx.update(|cx| {
            panel.update(cx, |panel, cx| {
                // Another chart leaving the cursor does not take the card.
                panel.point_at(3, None, Point::default(), cx);
                assert!(panel.pointed.is_some());
                panel.point_at(0, None, Point::default(), cx);
                assert!(panel.pointed.is_none());
            })
        });
    }
}
