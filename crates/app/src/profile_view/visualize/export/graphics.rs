//! Keep each row of dashboard tiles together when paginating. A large
//! pivot repeats its headers in both directions, including on narrow tiles.
use super::*;
use crate::profile_view::visualize::figures::Trending;
use crate::profile_view::visualize::flow::Flow;
use crate::profile_view::visualize::marks::{kept, parts, squarify, strength};
use crate::profile_view::visualize::tracks::{Tracks, limits, track_tip};

const WIDTH: u32 = 1320;
const FULL: u32 = WIDTH - 64;
const HALF: u32 = (FULL - 16) / 2;
const INK: &str = "#ececef";
const MUTED: &str = "#aeaeb8";
const QUIET: &str = "#6e6e76";

#[derive(Default)]
struct Block {
    body: String,
    height: u32,
}

impl Block {
    fn place(&mut self, block: &Self, x: u32, y: u32) {
        let _ = write!(
            self.body,
            r#"<g transform="translate({x} {y})">{}</g>"#,
            block.body
        );
        self.height = self.height.max(y + block.height);
    }

    fn text(
        &mut self,
        xy: (f64, f64),
        label: &str,
        size: u32,
        tone: &str,
        anchor: &str,
        width: f64,
    ) {
        let (x, y) = xy;
        let max = (width / (size as f64 * 0.61)) as usize;
        let mut short = label.chars().take(max).collect::<String>();
        if short.len() < label.len() {
            short.pop();
            short.push('…');
        }
        let weight = if size >= 17 { 600 } else { 400 };
        let _ = write!(
            self.body,
            r#"<text x="{x:.2}" y="{y:.2}" font-size="{size}" font-weight="{weight}" fill="{tone}" text-anchor="{anchor}">{}</text>"#,
            escape(&short)
        );
    }

    fn dashed(&mut self, from: (f64, f64), to: (f64, f64)) {
        let _ = write!(
            self.body,
            r#"<path d="M{:.2} {:.2}L{:.2} {:.2}" stroke="{MUTED}" stroke-width="1.5" stroke-dasharray="6 5"/>"#,
            from.0, from.1, to.0, to.1
        );
    }

    fn panel(&mut self, width: u32, height: u32, title: &str) {
        self.height = height;
        let _ = write!(
            self.body,
            r##"<rect width="{width}" height="{height}" rx="12" fill="#1e1e22" stroke="#34343a"/>"##
        );
        self.text((24., 34.), title, 19, INK, "start", width as f64 - 48.);
    }
}

pub(super) struct Scene {
    header: Block,
    rows: Vec<Block>,
}

impl Scene {
    pub(super) fn svg(&self) -> String {
        self.page(&self.rows)
    }
    pub(super) fn pages(&self) -> impl Iterator<Item = String> {
        let mut rows = &self.rows[..];
        std::iter::from_fn(move || {
            if rows.is_empty() {
                return None;
            }
            let mut height = self.header.height;
            let mut n = 0;
            for row in rows {
                height += row.height + 16;
                if n > 0 && height > 1710 {
                    break;
                }
                n += 1;
            }
            let (page, rest) = rows.split_at(n);
            rows = rest;
            Some(self.page(page))
        })
    }

    fn page(&self, rows: &[Block]) -> String {
        let mut page = Block::default();
        page.place(&self.header, 32, 0);
        for row in rows {
            page.place(row, 32, page.height + 16);
        }
        // The maker's mark, small, under the last row.
        page.text(
            (f64::from(WIDTH - 32), f64::from(page.height + 34)),
            "Made with Kuery",
            12,
            QUIET,
            "end",
            200.,
        );
        let h = page.height + 52;
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="{WIDTH}" height="{h}" viewBox="0 0 {WIDTH} {h}" font-family="IBM Plex Sans, sans-serif"><rect width="{WIDTH}" height="{h}" fill="#161618"/>{}</svg>"##,
            page.body
        )
    }
}

impl Report {
    pub(super) fn scene(&self) -> Scene {
        let mut header = Block {
            height: 84,
            ..Default::default()
        };
        header.text(
            (0., 50.),
            &self.heading,
            28,
            INK,
            "start",
            FULL as f64 - 340.,
        );
        header.text((FULL as f64, 49.), &self.scope, 15, MUTED, "end", 320.);
        if !self.filters.is_empty() {
            header.text(
                (0., 78.),
                &format!("Filtered by {}", self.filters),
                15,
                MUTED,
                "start",
                FULL as f64,
            );
            header.height += 22;
        }
        let mut rows = Vec::new();
        let mut tiles = self.tiles.iter().peekable();
        while let Some(tile) = tiles.next() {
            if !tile.wide && tiles.peek().is_some_and(|next| !next.wide) {
                let left = tile.blocks(HALF);
                let right = tiles.next().unwrap().blocks(HALF);
                for i in 0..left.len().max(right.len()) {
                    let mut row = Block::default();
                    if let Some(b) = left.get(i) {
                        row.place(b, 0, 0);
                    }
                    if let Some(b) = right.get(i) {
                        row.place(b, HALF + 16, 0);
                    }
                    rows.push(row);
                }
            } else {
                rows.extend(tile.blocks(FULL));
            }
        }
        Scene { header, rows }
    }
}

/// Breaks `text` into lines of up to `most` characters, at spaces.
fn wrapped(text: &str, most: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        let mut length = 0;
        for word in paragraph.split_whitespace() {
            let letters = word.chars().count();
            if length > 0 && length + 1 + letters > most {
                lines.push(std::mem::take(&mut line));
                length = 0;
            }
            if length > 0 {
                line.push(' ');
                length += 1;
            }
            line.push_str(word);
            length += letters;
        }
        lines.push(line);
    }
    lines
}

/// The attribute of a mark that is not in the highlight.
fn fade(quiet: bool) -> &'static str {
    if quiet { r#" opacity=".25""# } else { "" }
}

impl Tile {
    fn focus(&self) -> Focus {
        Focus::new(&self.notes.highlight, &self.data)
    }

    /// The frame of a chart `height` tall, with its note at the foot.
    fn panel(&self, b: &mut Block, width: u32, height: u32) {
        let room = f64::from(width) - 48.;
        let note = wrapped(&self.notes.note, (room / (14. * 0.62)) as usize);
        let extra = if note.is_empty() {
            0
        } else {
            note.len() as u32 * 20 + 14
        };
        b.panel(width, height + extra, &self.title);
        for (i, line) in note.iter().enumerate() {
            let y = f64::from(height) + 6. + i as f64 * 20.;
            b.text((24., y), line, 14, MUTED, "start", room);
        }
    }

    fn text(&self, width: u32) -> Block {
        let mut b = Block::default();
        let room = f64::from(width) - 48.;
        let lines = wrapped(&self.notes.note, (room / (16. * 0.62)) as usize);
        let top = if self.title.is_empty() { 36 } else { 68 };
        b.panel(width, top + lines.len() as u32 * 25 + 4, &self.title);
        for (i, line) in lines.iter().enumerate() {
            let y = f64::from(top) + i as f64 * 25.;
            b.text((24., y), line, 16, INK, "start", room);
        }
        b
    }

    fn blocks(&self, width: u32) -> Vec<Block> {
        match self.shape {
            Shape::Kpi => vec![self.kpis(width)],
            Shape::Pivot => self.tables(width),
            Shape::Scatter => vec![self.scatter(width)],
            Shape::Dumbbell | Shape::Bullet | Shape::BoxPlot => self.tracks(width),
            Shape::Flow => vec![self.flow(width)],
            Shape::Trend => vec![self.trend(width)],
            Shape::Text => vec![self.text(width)],
            Shape::Funnel => self.funnel(width),
            Shape::Treemap => vec![self.treemap(width)],
            _ => vec![self.chart(width)],
        }
    }

    fn kpis(&self, width: u32) -> Block {
        let mut b = Block::default();
        let n = self.columns.len().min((width / 230) as usize);
        let step = (width - 48) as f64 / n as f64;
        self.panel(
            &mut b,
            width,
            58 + 85 * self.columns.len().div_ceil(n) as u32,
        );
        for (i, name) in self.columns.iter().enumerate() {
            let x = 24. + step * (i % n) as f64;
            let y = 69. + 85. * (i / n) as f64;
            let value = self.data.cells[0][i]
                .as_ref()
                .and_then(|v| v.value)
                .map_or_else(|| "NULL".into(), number);
            b.text((x, y), name, 16, MUTED, "start", step - 8.);
            b.text((x, y + 40.), &value, 32, INK, "start", step - 8.);
        }
        b
    }

    fn tables(&self, width: u32) -> Vec<Block> {
        let mut blocks = Vec::new();
        let longer = self
            .data
            .calculations
            .iter()
            .any(|c| *c != Calculation::Value);
        let n = ((width - 224) / if longer { 256 } else { 124 }) as usize;
        let p = &self.data;
        let maxima = heatmap_maxima(p);
        for (j, names) in self.columns.chunks(n).enumerate() {
            let step = (width - 224) as f64 / names.len() as f64;
            for (k, rows) in p.cells.chunks(24).enumerate() {
                let mut b = Block::default();
                self.panel(&mut b, width, 100 + rows.len() as u32 * 34);
                b.text((24., 71.), &self.group, 15, MUTED, "start", 174.);
                for (i, label) in names.iter().enumerate() {
                    b.text(
                        (191. + step * (i + 1) as f64, 71.),
                        label,
                        if longer { 13 } else { 15 },
                        MUTED,
                        "end",
                        step - 16.,
                    );
                }
                for (r, row) in rows.iter().enumerate() {
                    let y = 83. + r as f64 * 34.;
                    b.text(
                        (24., y + 21.),
                        &caption(&p.groups[k * 24 + r]),
                        15,
                        INK,
                        "start",
                        174.,
                    );
                    for (i, cell) in row[j * n..j * n + names.len()].iter().enumerate() {
                        let x = 200. + step * i as f64;
                        let v = cell.as_ref().and_then(|c| c.value);
                        let max = maxima[(j * n + i) % maxima.len()];
                        let opacity = if max > 0. {
                            0.55 * v.unwrap_or_default().abs() / max
                        } else {
                            0.
                        };
                        let tone = if v.is_some_and(|v| v < 0.) {
                            "#ffb340"
                        } else {
                            "#439aff"
                        };
                        let _ = write!(
                            b.body,
                            r#"<rect x="{x}" y="{y}" width="{}" height="31" fill="{tone}" fill-opacity="{opacity:.3}" rx="4"/>"#,
                            step - 3.
                        );
                        let value = v.map_or_else(
                            || {
                                if cell.is_none() {
                                    "—".into()
                                } else {
                                    "NULL".into()
                                }
                            },
                            |v| display_value(p, j * n + i, v),
                        );
                        b.text((x + step - 9., y + 21.), &value, 15, INK, "end", step - 16.);
                    }
                }
                blocks.push(b);
            }
        }
        blocks
    }

    /// Says in the panel of the chart why there is nothing in it.
    fn empty(&self, width: u32, reason: &str) -> Block {
        let mut b = Block::default();
        self.panel(&mut b, width, 130);
        b.text((24., 84.), reason, 16, MUTED, "start", width as f64 - 48.);
        b
    }

    fn tip(&self, r: usize, value: f64, note: &str) -> String {
        escape(&format!(
            "{:.256} · {:.256} · {}{note}",
            caption(&self.data.groups[r]),
            self.columns[0],
            display_value(&self.data, 0, value)
        ))
    }

    fn funnel(&self, width: u32) -> Vec<Block> {
        let values = match parts(&self.data) {
            Ok((values, _)) => values,
            Err(reason) => return vec![self.empty(width, reason)],
        };
        let focus = self.focus();
        let largest = values.iter().copied().fold(0., f64::max);
        let (left, right) = (200., width as f64 - 190.);
        let mut blocks = Vec::new();
        for (k, rows) in values.chunks(24).enumerate() {
            let mut b = Block::default();
            self.panel(&mut b, width, 76 + rows.len() as u32 * 38);
            for (i, value) in rows.iter().enumerate() {
                let r = k * 24 + i;
                let y = 60. + i as f64 * 38.;
                let w = (right - left) * value / largest;
                let share = kept(&values, r);
                let name = caption(&self.data.groups[r]);
                b.text((left - 14., y + 21.), &name, 15, MUTED, "end", left - 38.);
                let tip = self.tip(r, *value, &format!(" · {share} of the first"));
                let _ = write!(
                    b.body,
                    r##"<rect x="{:.2}" y="{y}" width="{w:.2}" height="32" rx="3" fill="#439aff"{}><title>{tip}</title></rect>"##,
                    left + (right - left - w) / 2.,
                    fade(focus.quiet(r, 0))
                );
                let value = short_value(&self.data, 0, *value);
                b.text((right + 90., y + 21.), &value, 15, INK, "end", 80.);
                b.text((right + 166., y + 21.), &share, 14, MUTED, "end", 72.);
            }
            blocks.push(b);
        }
        blocks
    }

    fn treemap(&self, width: u32) -> Block {
        let (values, total) = match parts(&self.data) {
            Ok(parts) => parts,
            Err(reason) => return self.empty(width, reason),
        };
        let mut b = Block::default();
        self.panel(&mut b, width, 380);
        let focus = self.focus();
        let largest = values.iter().copied().fold(0., f64::max);
        for (r, [x, y, w, h]) in squarify(&values, width as f64 - 48., 300.) {
            let (x, y) = (x + 24., y + 56.);
            let share = format!("{:.1}%", values[r] / total * 100.);
            let tip = self.tip(r, values[r], &format!(" · {share} of the total"));
            let _ = write!(
                b.body,
                r##"<rect x="{x:.2}" y="{y:.2}" width="{:.2}" height="{:.2}" rx="3" fill="#439aff" fill-opacity="{:.3}"{}><title>{tip}</title></rect>"##,
                (w - 2.).max(0.5),
                (h - 2.).max(0.5),
                strength(values[r], largest),
                fade(focus.quiet(r, 0))
            );
            if w > 60. && h > 28. {
                let name = caption(&self.data.groups[r]);
                b.text((x + 9., y + 20.), &name, 14, INK, "start", w - 18.);
            }
            if w > 90. && h > 48. {
                let text = format!("{} · {share}", short_value(&self.data, 0, values[r]));
                b.text((x + 9., y + 40.), &text, 14, INK, "start", w - 18.);
            }
        }
        b
    }

    fn scatter(&self, width: u32) -> Block {
        let p = &self.data;
        let m = p.measures.len();
        if m < 2 {
            return self.empty(width, "Add a second value: the first runs across.");
        }
        let splits = p.cells[0].len() / m;
        let value = |r: usize, c: usize| p.cells[r][c].as_ref().and_then(|cell| cell.value);
        let mut points = Vec::new();
        for r in 0..p.cells.len() {
            for k in 0..splits {
                if let (Some(x), Some(y)) = (value(r, k * m), value(r, k * m + 1)) {
                    let size = (m > 2).then(|| value(r, k * m + 2)).flatten();
                    points.push((r, k, x, y, size.map(f64::abs)));
                }
            }
        }
        if points.is_empty() {
            return self.empty(width, "No group has both values.");
        }
        let mut b = Block::default();
        let legend = if splits > 1 { 26. } else { 0. };
        let (top, bottom) = (78. + legend, 330. + legend);
        let (left, end) = (92., width as f64 - 30.);
        self.panel(&mut b, width, bottom as u32 + 62);
        if splits > 1 {
            let step = (width - 48) as f64 / splits as f64;
            for k in 0..splits {
                let x = 24. + step * k as f64;
                let _ = write!(
                    b.body,
                    r##"<circle cx="{}" cy="61" r="5" fill="#{:06x}"/>"##,
                    x + 5.,
                    COLORS[k]
                );
                let name = caption(&p.series[k]);
                b.text((x + 17., 66.), &name, 14, MUTED, "start", step - 24.);
            }
        }
        let (x0, x1, across) = limits(points.iter().map(|point| point.2));
        let trend = self.notes.trend && splits == 1;
        let trend = trend.then(|| trend_across(&points)).flatten();
        let ends = trend.into_iter().flat_map(|(from, to)| [from.1, to.1]);
        let (y0, y1, up) = limits(points.iter().map(|point| point.3).chain(ends));
        let x = |v: f64| left + (v - x0) / (x1 - x0) * (end - left);
        let y = |v: f64| bottom - (v - y0) / (y1 - y0) * (bottom - top);
        for v in up {
            let pos = y(v);
            let _ = write!(
                b.body,
                r##"<path d="M{left} {pos:.2}H{end}" stroke="#36363b"/>"##
            );
            let label = short_value(p, 1, v);
            b.text((80., pos + 5.), &label, 13, MUTED, "end", 73.);
        }
        for v in across {
            let pos = x(v);
            let _ = write!(
                b.body,
                r##"<path d="M{pos:.2} {top}V{bottom}" stroke="#36363b"/>"##
            );
            let label = short_value(p, 0, v);
            b.text((pos, bottom + 20.), &label, 13, MUTED, "middle", 73.);
        }
        if let Some((from, to)) = trend {
            b.dashed((x(from.0), y(from.1)), (x(to.0), y(to.1)));
        }
        let focus = self.focus();
        let largest = points.iter().filter_map(|point| point.4).fold(0., f64::max);
        let radius = |size: Option<f64>| match size {
            _ if m < 3 => 6.,
            Some(v) if largest > 0. => 4. + 20. * (v / largest).sqrt(),
            _ => 4.,
        };
        points.sort_by(|a, b| radius(b.4).total_cmp(&radius(a.4)));
        let named = points.len() <= 30;
        for (r, k, across, up, size) in points {
            let name = caption(&p.groups[r]);
            let tip = escape(&format!(
                "{name:.256} · {} · {}",
                display_value(p, 0, across),
                display_value(p, 1, up)
            ));
            let (cx, cy, radius) = (x(across), y(up), radius(size));
            let _ = write!(
                b.body,
                r##"<circle cx="{cx:.2}" cy="{cy:.2}" r="{radius:.2}" fill="#{:06x}" fill-opacity=".75"{}><title>{tip}</title></circle>"##,
                COLORS[k],
                fade(focus.quiet(r, k))
            );
            if named {
                // On the left of the points that have no room on the right.
                let (at, anchor) = if cx + radius + 130. > end {
                    (cx - radius - 5., "end")
                } else {
                    (cx + radius + 5., "start")
                };
                b.text((at, cy + 4.), &name, 12, MUTED, anchor, 120.);
            }
        }
        let names = format!(
            "{} across, {} up",
            readable(&p.measures[0]),
            readable(&p.measures[1])
        );
        b.text(
            ((left + end) / 2., bottom + 46.),
            &names,
            13,
            MUTED,
            "middle",
            end - left,
        );
        b
    }

    fn tracks(&self, width: u32) -> Vec<Block> {
        let tracks = match Tracks::new(&self.data, self.shape) {
            Ok(tracks) => tracks,
            Err(reason) => return vec![self.empty(width, reason)],
        };
        let focus = self.focus();
        let boxed = self.shape == Shape::BoxPlot;
        let bullet = self.shape == Shape::Bullet;
        let (left, end) = (200., width as f64 - 106.);
        let x = |at: f64| left + at * (end - left);
        let names: Vec<_> = match self.shape {
            Shape::BoxPlot => Vec::new(),
            Shape::Bullet => self.columns.iter().take(2).collect(),
            _ => self.columns.iter().collect(),
        };
        let cols = names.len().clamp(1, (width / 200) as usize);
        let top = 62. + 26. * names.len().div_ceil(cols) as f64;
        let mut blocks = Vec::new();
        for (k, rows) in tracks.rows.chunks(24).enumerate() {
            let mut b = Block::default();
            let bottom = top + rows.len() as f64 * 34.;
            self.panel(&mut b, width, bottom as u32 + 40);
            let step = (width - 48) as f64 / cols as f64;
            for (i, name) in names.iter().enumerate() {
                let tone = if bullet && i > 0 {
                    INK.to_owned()
                } else {
                    format!("#{:06x}", COLORS[i])
                };
                let at = 24. + (i % cols) as f64 * step;
                let y = 61. + (i / cols) as f64 * 26.;
                let _ = write!(
                    b.body,
                    r#"<circle cx="{}" cy="{y}" r="5" fill="{tone}"/>"#,
                    at + 5.
                );
                b.text((at + 17., y + 5.), name, 14, MUTED, "start", step - 24.);
            }
            for (at, label) in &tracks.ticks {
                let at = x(*at);
                let _ = write!(
                    b.body,
                    r##"<path d="M{at:.2} {top}V{bottom}" stroke="#36363b"/>"##
                );
                b.text((at, bottom + 20.), label, 13, MUTED, "middle", 73.);
            }
            for (i, track) in rows.iter().enumerate() {
                let r = k * 24 + i;
                let y = top + 17. + i as f64 * 34.;
                let name = caption(&self.data.groups[r]);
                b.text((left - 14., y + 5.), &name, 15, MUTED, "end", left - 38.);
                let tip = track_tip(&self.data, &self.columns, r);
                let quiet = fade(focus.quiet_group(r));
                let _ = write!(b.body, "<g{quiet}><title>{}</title>", escape(&tip));
                if let Some((from, to)) = track.span {
                    let (from, to) = (x(from), x(to));
                    let _ = if bullet {
                        write!(
                            b.body,
                            r##"<rect x="{from:.2}" y="{}" width="{:.2}" height="16" rx="3" fill="#439aff"/>"##,
                            y - 8.,
                            to - from
                        )
                    } else {
                        write!(
                            b.body,
                            r##"<path d="M{from:.2} {y}H{to:.2}" stroke="#{OTHER:06x}" stroke-width="2"/>"##
                        )
                    };
                }
                if let Some((from, to)) = track.inner {
                    let (from, to) = (x(from), x(to));
                    let _ = write!(
                        b.body,
                        r##"<rect x="{from:.2}" y="{}" width="{:.2}" height="20" rx="3" fill="#24466f" stroke="#439aff"/>"##,
                        y - 10.,
                        (to - from).max(1.)
                    );
                }
                for (c, at) in &track.marks {
                    let at = x(*at);
                    let _ = if bullet || boxed {
                        write!(
                            b.body,
                            r#"<path d="M{at:.2} {}v22" stroke="{INK}" stroke-width="2"/>"#,
                            y - 11.
                        )
                    } else {
                        write!(
                            b.body,
                            r##"<circle cx="{at:.2}" cy="{y}" r="6" fill="#{:06x}"/>"##,
                            COLORS[*c]
                        )
                    };
                }
                b.body.push_str("</g>");
                b.text((end + 82., y + 5.), &track.note, 14, INK, "end", 76.);
            }
            blocks.push(b);
        }
        blocks
    }

    fn flow(&self, width: u32) -> Block {
        let flow = match Flow::new(&self.data) {
            Ok(flow) => flow,
            Err(reason) => return self.empty(width, reason),
        };
        let p = &self.data;
        let mut b = Block::default();
        let (top, tall) = (60., 300.);
        self.panel(&mut b, width, 380);
        let (left, right) = (170., width as f64 - 170.);
        let middle = (left + right) / 2.;
        let y = |at: f64| top + at * tall;
        let m = p.measures.len();
        let focus = self.focus();
        for band in &flow.bands {
            let value = p.cells[band.r][band.c * m]
                .as_ref()
                .and_then(|cell| cell.value)
                .unwrap_or_default();
            let tip = escape(&format!(
                "{:.256} → {:.256} · {}",
                caption(&p.groups[band.r]),
                caption(&p.series[band.c]),
                display_value(p, 0, value)
            ));
            let (a0, a1) = (y(band.left.0), y(band.left.1));
            let (b0, b1) = (y(band.right.0), y(band.right.1));
            let _ = write!(
                b.body,
                r##"<path d="M{left} {a0:.2}C{middle} {a0:.2} {middle} {b0:.2} {right} {b0:.2}V{b1:.2}C{middle} {b1:.2} {middle} {a1:.2} {left} {a1:.2}Z" fill="#{:06x}" fill-opacity=".38"{}><title>{tip}</title></path>"##,
                COLORS[band.r % COLORS.len()],
                fade(focus.quiet(band.r, band.c))
            );
        }
        for (r, (from, to)) in flow.left.iter().enumerate().filter(|(_, e)| e.1 > e.0) {
            let _ = write!(
                b.body,
                r##"<rect x="{}" y="{:.2}" width="10" height="{:.2}" fill="#{:06x}"/>"##,
                left - 10.,
                y(*from),
                (to - from) * tall,
                COLORS[r % COLORS.len()]
            );
            let name = caption(&p.groups[r]);
            let at = y((from + to) / 2.) + 5.;
            b.text((left - 18., at), &name, 14, MUTED, "end", left - 42.);
        }
        for (c, (from, to)) in flow.right.iter().enumerate().filter(|(_, e)| e.1 > e.0) {
            let _ = write!(
                b.body,
                r##"<rect x="{right}" y="{:.2}" width="10" height="{:.2}" fill="#{OTHER:06x}"/>"##,
                y(*from),
                (to - from) * tall
            );
            let name = caption(&p.series[c]);
            let at = y((from + to) / 2.) + 5.;
            b.text((right + 18., at), &name, 14, MUTED, "start", left - 42.);
        }
        b
    }

    fn trend(&self, width: u32) -> Block {
        let Some(trend) = Trending::new(&self.data) else {
            return self.empty(width, "All values are NULL. Choose another field.");
        };
        let mut b = Block::default();
        self.panel(&mut b, width, 230);
        let room = width as f64 - 48.;
        let value = display_value(&self.data, 0, trend.value);
        b.text((24., 92.), &value, 38, INK, "start", room);
        b.text((24., 122.), &trend.change, 15, MUTED, "start", room);
        for line in trend.lines() {
            let mut path = String::new();
            for (i, (x, y)) in line.iter().enumerate() {
                let cmd = if i == 0 { 'M' } else { 'L' };
                let _ = write!(path, "{cmd}{:.2} {:.2}", 24. + x * room, 146. + y * 60.);
            }
            let _ = write!(
                b.body,
                r##"<path d="{path}" stroke="#439aff" stroke-width="2.5" fill="none"/>"##
            );
        }
        let (x, y) = trend.last();
        let _ = write!(
            b.body,
            r##"<circle cx="{:.2}" cy="{:.2}" r="4" fill="#439aff"/>"##,
            24. + x * room,
            146. + y * 60.
        );
        b
    }

    fn chart(&self, width: u32) -> Block {
        let mut b = Block::default();
        let n = if self.shape.single() {
            1
        } else {
            self.columns.len()
        };
        let legend = n > 1 || !self.split.is_empty();
        let cols = n.min((width / 200) as usize);
        let top = 75.
            + if legend {
                26. * n.div_ceil(cols) as f64
            } else {
                0.
            };
        let bottom = top + 214.;
        self.panel(&mut b, width, bottom as u32 + 57);
        if legend {
            let step = (width - 48) as f64 / cols as f64;
            for (i, label) in self.columns.iter().enumerate().take(n) {
                let label = if self.shape == Shape::Combo && i > 0 {
                    format!("{label} (right axis)")
                } else {
                    label.clone()
                };
                let x = 24. + (i % cols) as f64 * step;
                let y = 61. + (i / cols) as f64 * 26.;
                let _ = write!(
                    b.body,
                    r##"<circle cx="{}" cy="{y}" r="5" fill="#{:06x}"/>"##,
                    x + 5.,
                    COLORS[i]
                );
                b.text((x + 17., y + 5.), &label, 14, MUTED, "start", step - 24.);
            }
        }
        let mut frame = match Frame::new(&self.data, self.shape) {
            Ok(frame) => frame,
            Err(message) => {
                b.text(
                    (24., top + 40.),
                    message,
                    16,
                    MUTED,
                    "start",
                    width as f64 - 48.,
                );
                return b;
            }
        };
        let references = self.notes.lines(&self.data, self.shape);
        let trend = self.notes.trend(&self.data, self.shape);
        frame.reach(&references, trend);
        let focus = self.focus();
        let values = self.notes.values && self.shape.annotates();
        let axes = &frame.left;
        let count = frame.names.len();
        let y = |v| top + axes.y(v) * (bottom - top);
        let end = (width - if frame.right.is_some() { 92 } else { 24 }) as f64;
        let step = (end - 92.) / count as f64;
        let x = |i: usize| 92. + step * (i as f64 + 0.5);
        for v in axes.ticks() {
            let pos = y(v);
            let _ = write!(b.body, r##"<path d="M92 {pos}H{end}" stroke="#36363b"/>"##);
            b.text((80., pos + 5.), &axes.label(v), 13, MUTED, "end", 73.);
        }
        if let Some(axes) = &frame.right {
            for v in axes.ticks() {
                let pos = top + axes.y(v) * (bottom - top);
                b.text(
                    (end + 12., pos + 5.),
                    &axes.label(v),
                    13,
                    MUTED,
                    "start",
                    73.,
                );
            }
        }
        let _ = write!(
            b.body,
            r##"<path d="M92 {}H{end}" stroke="#64646b"/>"##,
            y(0.)
        );
        let label_width = frame
            .names
            .iter()
            .map(|name| name.chars().take(10).count())
            .max()
            .unwrap_or(0) as f64
            * 9.
            + 10.;
        let stride = (label_width / step).ceil() as usize;
        for (r, name) in frame.names.iter().enumerate().step_by(stride) {
            let w = (step * stride as f64)
                .min(2. * (width as f64 - x(r) - 5.))
                .min(2. * x(r) - 10.);
            b.text((x(r), bottom + 31.), name, 14, MUTED, "middle", w - 4.);
        }
        // Horizontal bars and donuts print as columns: one figure per group.
        let lines = matches!(self.shape, Shape::Lines | Shape::Area | Shape::StackedArea);
        let combo = self.shape == Shape::Combo;
        let stacked = self.shape.stack() != Stack::None;
        let lanes = if stacked || combo { 1 } else { n };
        let bar = if self.shape == Shape::Histogram {
            step
        } else {
            (step * 0.7 / lanes as f64).min(84.)
        };
        for (c, tone) in COLORS.iter().enumerate().take(n) {
            let color = format!("#{tone:06x}");
            let split = c / self.data.measures.len();
            let quiet = fade(focus.quiet_split(split));
            let axes = frame.axis(c);
            let rows = &axes.spans;
            let y = |v| top + axes.y(v) * (bottom - top);
            let bars = !lines && !(combo && c > 0);
            if !bars {
                // Break the path at absent dates and NULL measures.
                let mut path = String::new();
                let mut start = 0.;
                for (i, row) in rows.iter().enumerate() {
                    if let Some((_, v)) = row[c] {
                        if path.is_empty() {
                            start = x(i);
                        }
                        let cmd = if path.is_empty() { 'M' } else { 'L' };
                        let _ = write!(path, "{cmd}{:.2} {:.2}", x(i), y(v));
                        if rows.get(i + 1).is_none_or(|next| next[c].is_none()) {
                            if self.shape == Shape::Area {
                                let _ = write!(
                                    b.body,
                                    r#"<path d="{path} V{} H{start} Z" fill="{color}" fill-opacity=".2"{quiet}/>"#,
                                    y(0.)
                                );
                            }
                            if self.shape == Shape::StackedArea {
                                // Back along the layer under it.
                                let mut layer = path.clone();
                                for j in (0..=i).rev() {
                                    let floor = rows[j][c].map_or(0., |(from, _)| from);
                                    let _ = write!(layer, "L{:.2} {:.2}", x(j), y(floor));
                                }
                                let _ = write!(
                                    b.body,
                                    r#"<path d="{layer}Z" fill="{color}" fill-opacity=".5"{quiet}/>"#
                                );
                            }
                            let _ = write!(
                                b.body,
                                r#"<path d="{path}" stroke="{color}" stroke-width="2.5" fill="none"{quiet}/>"#
                            );
                            path.clear();
                        }
                    }
                }
            }
            for (i, row) in rows.iter().enumerate() {
                let Some((from, to)) = row[c] else { continue };
                let px = x(i);
                let py = y(to);
                // The total of a waterfall is no group to step back.
                let quiet = fade(i < self.data.cells.len() && focus.quiet(i, split));
                // A waterfall ends in a total that is no group's.
                let value = match self.data.cells.get(i) {
                    Some(row) => row[c].as_ref().and_then(|cell| cell.value),
                    None => Some(to),
                };
                let value = value.unwrap_or_default();
                let mut shown = display_value(&self.data, c, value);
                if self.shape == Shape::StackedPercent {
                    let _ = write!(shown, " ({})", formatted((to - from).abs(), true));
                }
                let tip = escape(&format!(
                    "{:.256} · {:.256} · {shown}",
                    frame.names[i], self.columns[c],
                ));
                let color = match frame.tone(i, (from, to)) {
                    Some(tone) => format!("#{tone:06x}"),
                    None => color.clone(),
                };
                if bars {
                    let left = px - bar * lanes as f64 / 2. + bar * (c % lanes) as f64;
                    let h = (y(from) - py).abs();
                    let _ = write!(
                        b.body,
                        r#"<rect x="{left:.2}" y="{:.2}" width="{:.2}" height="{h:.2}" rx="{}" fill="{color}"{quiet}><title>{tip}</title></rect>"#,
                        py.min(y(from)),
                        bar * 0.96,
                        if stacked { 0 } else { 3 }
                    );
                    if stacked && values && bar >= 30. && h >= 18. {
                        let text = if self.shape == Shape::StackedPercent {
                            formatted((to - from).abs().round(), true)
                        } else {
                            short_value(&self.data, c, value)
                        };
                        let middle = (py + y(from)) / 2. + 5.;
                        b.text((px, middle), &text, 13, INK, "middle", bar);
                    } else if !stacked && values && n > 1 && bar >= 30. {
                        let at = if value < 0. {
                            py.max(y(from)) + 16.
                        } else {
                            py - 7.
                        };
                        let text = short_value(&self.data, c, value);
                        b.text((left + bar / 2., at), &text, 13, INK, "middle", bar);
                    }
                    let room = if values { 40. } else { 85. };
                    if n == 1 && step >= room && !(stacked && values) {
                        b.text(
                            (
                                px,
                                if value < 0. {
                                    py.max(y(from)) + 18.
                                } else {
                                    py - 9.
                                },
                            ),
                            &shown,
                            15,
                            INK,
                            "middle",
                            step,
                        );
                    }
                } else {
                    let _ = write!(
                        b.body,
                        r#"<circle cx="{px:.2}" cy="{py:.2}" r="{}" fill="{color}"{quiet}><title>{tip}</title></circle>"#,
                        if count < 50 { 4 } else { 2 }
                    );
                    if values && step >= 30. {
                        let text = short_value(&self.data, c, value);
                        b.text((px, py - 9.), &text, 13, INK, "middle", step);
                    }
                }
            }
        }
        if let Some((from, to)) = trend {
            b.dashed((x(0), y(from)), (x(count - 1), y(to)));
        }
        for line in references {
            let pos = y(line.value);
            let tone = format!("#{:06x}", line.tone);
            let _ = write!(
                b.body,
                r#"<path d="M92 {pos:.2}H{end}" stroke="{tone}" stroke-width="1.5" stroke-dasharray="6 5"/>"#
            );
            b.text((end - 4., pos - 7.), &line.text, 13, &tone, "end", 300.);
        }
        let annotations = if self.shape.annotates() {
            self.notes.placed(&frame.names)
        } else {
            Vec::new()
        };
        for (i, (r, text)) in annotations.into_iter().enumerate() {
            let at = x(r);
            let row = top + 4. + (i % 3) as f64 * 20.;
            let _ = write!(
                b.body,
                r#"<path d="M{at:.2} {top}V{bottom}" stroke="{MUTED}" stroke-dasharray="3 4"/>"#
            );
            if at < (92. + end) / 2. {
                b.text((at + 6., row), text, 14, INK, "start", end - at);
            } else {
                b.text((at - 6., row), text, 14, INK, "end", at - 92.);
            }
        }
        b
    }
}
