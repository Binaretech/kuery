//! Flows between two fields: each group at the left, each value of Color at
//! the right, and a band between them as wide as what they share.
use super::*;

/// A band, by the places of its ends from 0 (top) to 1.
pub(super) struct Band {
    pub r: usize,
    pub c: usize,
    pub left: (f64, f64),
    pub right: (f64, f64),
}

pub(super) struct Flow {
    pub bands: Vec<Band>,
    /// The ends, one per group and one per value of Color; empty ones have
    /// no height.
    pub left: Vec<(f64, f64)>,
    pub right: Vec<(f64, f64)>,
}

const MAX_ENDS: usize = 40;

/// The height of an edge of a band at `t` of its way, from 0 to 1.
fn between(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t * t * (3. - 2. * t)
}

impl Flow {
    pub fn new(pivot: &Pivot) -> Result<Self, &'static str> {
        if pivot.series.is_empty() {
            return Err("Choose a field in To: the bands run from each group to its values.");
        }
        if pivot.groups.len() > MAX_ENDS {
            return Err("Flows read up to 40 groups. Keep the top ones or filter the data.");
        }
        let m = pivot.measures.len();
        let (rows, columns) = (pivot.groups.len(), pivot.series.len());
        let value = |r: usize, c: usize| {
            let cell = pivot.cells[r][c * m].as_ref();
            cell.and_then(|cell| cell.value).unwrap_or(0.)
        };
        let mut lefts = vec![0.; rows];
        let mut rights = vec![0.; columns];
        for (r, left) in lefts.iter_mut().enumerate() {
            for (c, right) in rights.iter_mut().enumerate() {
                let v = value(r, c);
                if v < 0. {
                    return Err("Flows need values of zero or more. Use bars for losses.");
                }
                *left += v;
                *right += v;
            }
        }
        let total: f64 = lefts.iter().sum();
        if total <= 0. {
            return Err("Every value is zero or NULL.");
        }
        if !total.is_finite() {
            return Err("The total exceeds the numeric range. Use bars.");
        }
        // Both sides use one scale, the most crowded with the widest gaps.
        let most = rows.max(columns);
        let gap = if most > 1 {
            (0.25 / (most - 1) as f64).min(0.04)
        } else {
            0.
        };
        let room = 1. - gap * (most - 1) as f64;
        let ends = |sums: &[f64]| -> Vec<(f64, f64)> {
            // The side with fewer ends sits in the middle.
            let mut at = gap * (most - sums.len()) as f64 / 2.;
            sums.iter()
                .map(|sum| {
                    let end = (at, at + sum / total * room);
                    at = end.1 + gap;
                    end
                })
                .collect()
        };
        let (left, right) = (ends(&lefts), ends(&rights));
        let mut from: Vec<f64> = left.iter().map(|end| end.0).collect();
        let mut to: Vec<f64> = right.iter().map(|end| end.0).collect();
        let mut bands = Vec::new();
        for (r, from) in from.iter_mut().enumerate() {
            for (c, to) in to.iter_mut().enumerate() {
                let size = value(r, c) / total * room;
                if size > 0. {
                    bands.push(Band {
                        r,
                        c,
                        left: (*from, *from + size),
                        right: (*to, *to + size),
                    });
                    *from += size;
                    *to += size;
                }
            }
        }
        Ok(Self { bands, left, right })
    }
}

impl Studio {
    pub(super) fn flow(
        &self,
        view: Plot,
        pivot: &Pivot,
        mono: SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let fill = view.tile.is_none();
        let flow = match Flow::new(pivot) {
            Ok(flow) => flow,
            Err(error) => return message(error).into_any_element(),
        };
        let m = pivot.measures.len();
        let pointed = self.pointed(view);
        let shapes: Vec<_> = flow
            .bands
            .iter()
            .map(|band| {
                let places = [band.left.0, band.left.1, band.right.0, band.right.1];
                let quiet = view.focus.quiet(band.r, band.c);
                let strength = match pointed {
                    Some(place) if place == (band.r, Some(band.c * m)) => 1.8,
                    Some(_) => QUIET,
                    None if quiet => QUIET,
                    None => 1.,
                };
                (
                    places.map(|v| v as f32),
                    COLORS[band.r % COLORS.len()],
                    strength,
                )
            })
            .collect();
        let places: Vec<_> = flow
            .bands
            .iter()
            .zip(&shapes)
            .map(|(band, (ends, ..))| ((band.r, Some(band.c * m)), *ends))
            .collect();
        let tracker = self.tracker(
            view,
            move |x, y, _| {
                // The last one drawn is on top.
                let band = places.iter().rev().find(|(_, [a0, a1, b0, b1])| {
                    (between(*a0, *b0, x)..=between(*a1, *b1, x)).contains(&y)
                });
                band.map(|(place, _)| *place)
            },
            cx,
        );
        let ribbons = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                const STEPS: usize = 24;
                for ([a0, a1, b0, b1], tone, strength) in &shapes {
                    let at = |i: usize, from: f32, to: f32| {
                        let t = i as f32 / STEPS as f32;
                        point(
                            bounds.origin.x + bounds.size.width * t,
                            bounds.origin.y + bounds.size.height * between(from, to, t),
                        )
                    };
                    let mut path = PathBuilder::fill();
                    path.move_to(at(0, *a0, *b0));
                    for i in 1..=STEPS {
                        path.line_to(at(i, *a0, *b0));
                    }
                    for i in (0..=STEPS).rev() {
                        path.line_to(at(i, *a1, *b1));
                    }
                    path.close();
                    if let Ok(path) = path.build() {
                        window.paint_path(path, color(*tone).opacity(0.38 * strength));
                    }
                }
            },
        )
        .size_full();
        // The ends of each band take the clicks.
        let mut sides = [(); 2].map(|_| div().relative().w(px(12.)).flex_shrink_0().h_full());
        for (n, band) in flow.bands.iter().enumerate() {
            let (r, c) = (band.r, band.c * m);
            for (side, place) in [(0, band.left), (1, band.right)] {
                let tone = if side == 0 {
                    COLORS[r % COLORS.len()]
                } else {
                    OTHER
                };
                // The same mark stands at both ends, each under its own id.
                let end = div()
                    .id(("flow-end", n * 2 + side))
                    .absolute()
                    .w_full()
                    .top(relative(place.0 as f32))
                    .h(relative((place.1 - place.0) as f32))
                    .min_h(px(1.))
                    .child(
                        mark(view, pivot, r, c, cx)
                            .size_full()
                            .bg(color(tone))
                            .hover(|s| s.bg(color(theme::TEXT))),
                    );
                let column = std::mem::replace(&mut sides[side], div());
                sides[side] = column.child(end);
            }
        }
        let [left, right] = sides;
        let names = |ends: &[(f64, f64)], names: Vec<String>, before: bool| {
            let total = |i: usize| ends[i].1 - ends[i].0;
            div()
                .relative()
                .w(px(if fill { 150. } else { 96. }))
                .flex_shrink_0()
                .h_full()
                .children(
                    names
                        .into_iter()
                        .enumerate()
                        .filter(|(i, _)| total(*i) > 0.)
                        .map(|(i, name)| {
                            div()
                                .absolute()
                                .w_full()
                                .top(relative(((ends[i].0 + ends[i].1) / 2.) as f32))
                                .mt(px(-8.))
                                .truncate()
                                .when(before, |name| name.text_right())
                                .child(name)
                        }),
                )
        };
        let groups = pivot.groups.iter().map(caption).collect();
        let splits = pivot.series.iter().map(caption).collect();
        h_flex()
            .w_full()
            .items_start()
            .gap(px(8.))
            .py(px(8.))
            .when(fill, |chart| chart.flex_1().min_h(px(240.)))
            .when(!fill, |chart| chart.h(px(view.height + AXIS_LABELS)))
            .font_family(mono)
            .text_size(px(11.))
            .text_color(color(theme::TEXT_SECONDARY))
            .child(names(&flow.left, groups, true))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(left)
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(ribbons)
                            .child(tracker),
                    )
                    .child(right),
            )
            .child(names(&flow.right, splits, false))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::grid;
    use super::*;

    #[test]
    fn bands_fill_both_ends_without_overlap() {
        let mut pivot = grid(&[&[3., 1.], &[0., 4.], &[2., 0.]]);
        assert!(Flow::new(&pivot).is_err());
        pivot.measures.truncate(1);
        pivot.calculations.truncate(1);
        pivot.series = ["x", "y"].map(|v| Match::Value(v.into())).to_vec();
        let flow = Flow::new(&pivot).unwrap();
        assert_eq!(flow.bands.len(), 4);
        for (r, end) in flow.left.iter().enumerate() {
            let sizes = flow.bands.iter().filter(|band| band.r == r);
            let size: f64 = sizes.map(|band| band.left.1 - band.left.0).sum();
            assert!((size - (end.1 - end.0)).abs() < 1e-9);
        }
        for pair in flow.right.windows(2) {
            assert!(pair[0].1 < pair[1].0);
        }
        assert!(flow.left.last().unwrap().1 <= 1. + 1e-9);
        pivot.cells[0][0].as_mut().unwrap().value = Some(-1.);
        assert!(Flow::new(&pivot).is_err());
    }
}
