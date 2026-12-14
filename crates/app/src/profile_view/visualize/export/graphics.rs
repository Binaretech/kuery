//! Keep each row of dashboard tiles together when paginating. A large
//! pivot repeats its headers in both directions, including on narrow tiles.
use super::*;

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

impl Tile {
    fn blocks(&self, width: u32) -> Vec<Block> {
        match self.shape {
            Shape::Kpi => vec![self.kpis(width)],
            // A scatter's two values per group print as their table.
            Shape::Pivot | Shape::Scatter => self.tables(width),
            _ => vec![self.chart(width)],
        }
    }

    fn kpis(&self, width: u32) -> Block {
        let mut b = Block::default();
        let n = self.columns.len().min((width / 230) as usize);
        let step = (width - 48) as f64 / n as f64;
        b.panel(
            width,
            58 + 85 * self.columns.len().div_ceil(n) as u32,
            &self.title,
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
                b.panel(width, 100 + rows.len() as u32 * 34, &self.title);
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

    fn chart(&self, width: u32) -> Block {
        let mut b = Block::default();
        let n = self.columns.len();
        let count = self.data.groups.len();
        let legend = n > 1 || !self.split.is_empty();
        let cols = n.min((width / 200) as usize);
        let top = 75.
            + if legend {
                26. * n.div_ceil(cols) as f64
            } else {
                0.
            };
        let bottom = top + 214.;
        b.panel(width, bottom as u32 + 57, &self.title);
        if legend {
            let step = (width - 48) as f64 / cols as f64;
            for (i, label) in self.columns.iter().enumerate() {
                let x = 24. + (i % cols) as f64 * step;
                let y = 61. + (i / cols) as f64 * 26.;
                let _ = write!(
                    b.body,
                    r##"<circle cx="{}" cy="{y}" r="5" fill="#{:06x}"/>"##,
                    x + 5.,
                    COLORS[i]
                );
                b.text((x + 17., y + 5.), label, 14, MUTED, "start", step - 24.);
            }
        }
        let axes = match Axes::new(&self.data, self.shape == Shape::Stacked) {
            Ok(axes) => axes,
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
        let rows = &axes.spans;
        let y = |v| top + axes.y(v) * (bottom - top);
        let end = (width - 24) as f64;
        let step = (end - 92.) / count as f64;
        let x = |i: usize| 92. + step * (i as f64 + 0.5);
        for v in axes.ticks() {
            let pos = y(v);
            let _ = write!(b.body, r##"<path d="M92 {pos}H{end}" stroke="#36363b"/>"##);
            b.text(
                (80., pos + 5.),
                &axis_label(&self.data, v),
                13,
                MUTED,
                "end",
                73.,
            );
        }
        let _ = write!(
            b.body,
            r##"<path d="M92 {}H{end}" stroke="#64646b"/>"##,
            y(0.)
        );
        let label_width = self
            .data
            .groups
            .iter()
            .map(|group| caption(group).chars().take(10).count())
            .max()
            .unwrap_or(0) as f64
            * 9.
            + 10.;
        let stride = (label_width / step).ceil() as usize;
        for (r, key) in self.data.groups.iter().enumerate().step_by(stride) {
            let w = (step * stride as f64)
                .min(2. * (width as f64 - x(r) - 5.))
                .min(2. * x(r) - 10.);
            b.text(
                (x(r), bottom + 31.),
                &caption(key),
                14,
                MUTED,
                "middle",
                w - 4.,
            );
        }
        // Horizontal bars and donuts print as columns: one figure per group.
        let bars = matches!(
            self.shape,
            Shape::Bars | Shape::Stacked | Shape::Horizontal | Shape::Donut
        );
        let lanes = if self.shape == Shape::Stacked { 1 } else { n };
        let bar = (step * 0.7 / lanes as f64).min(84.);
        for (c, tone) in COLORS.iter().enumerate().take(n) {
            let color = format!("#{tone:06x}");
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
                                    r#"<path d="{path} V{} H{start} Z" fill="{color}" fill-opacity=".2"/>"#,
                                    y(0.)
                                );
                            }
                            let _ = write!(
                                b.body,
                                r#"<path d="{path}" stroke="{color}" stroke-width="2.5" fill="none"/>"#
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
                let value = self.data.cells[i][c].as_ref().unwrap().value.unwrap();
                let tip = escape(&format!(
                    "{:.256} · {:.256} · {}",
                    caption(&self.data.groups[i]),
                    self.columns[c],
                    display_value(&self.data, c, value)
                ));
                if bars {
                    let left = px - bar * lanes as f64 / 2. + bar * (c % lanes) as f64;
                    let h = (y(from) - py).abs();
                    let _ = write!(
                        b.body,
                        r#"<rect x="{left:.2}" y="{:.2}" width="{:.2}" height="{h:.2}" rx="{}" fill="{color}"><title>{tip}</title></rect>"#,
                        py.min(y(from)),
                        bar * 0.96,
                        if self.shape == Shape::Stacked { 0 } else { 3 }
                    );
                    if n == 1 && step >= 85. {
                        b.text(
                            (px, py + if value < 0. { 18. } else { -9. }),
                            &display_value(&self.data, c, value),
                            15,
                            INK,
                            "middle",
                            step,
                        );
                    }
                } else {
                    let _ = write!(
                        b.body,
                        r#"<circle cx="{px:.2}" cy="{py:.2}" r="{}" fill="{color}"><title>{tip}</title></circle>"#,
                        if count < 50 { 4 } else { 2 }
                    );
                }
            }
        }
        b
    }
}
