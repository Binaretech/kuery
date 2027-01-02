//! Export an immutable snapshot of the displayed aggregates. No query,
//! source handles or underlying rows cross the rendering boundary.
use super::*;
use gpui_kit::WeakEntity;
use gpui_kit::component::menu::PopupMenu;
use std::fmt::Write as _;
use std::path::PathBuf;

mod graphics;
mod render;

#[derive(Clone, Copy)]
enum Format {
    Html,
    Png,
    Svg,
    Pdf,
    Csv,
}

impl Format {
    fn extension(self) -> &'static str {
        match self {
            Self::Html => "html",
            Self::Png => "png",
            Self::Svg => "svg",
            Self::Pdf => "pdf",
            Self::Csv => "csv",
        }
    }

    fn target(self, mut path: PathBuf) -> Result<PathBuf, String> {
        let ext = self.extension();
        match path.extension() {
            None => {
                path.set_extension(ext);
                if path.exists() {
                    return Err(format!(
                        "{} exists. Select it explicitly to replace it.",
                        path.display()
                    ));
                }
            }
            Some(s) if !s.eq_ignore_ascii_case(ext) => {
                return Err(format!("Choose a file ending in .{ext}."));
            }
            _ => {}
        }
        Ok(path)
    }
}

struct Tile {
    shape: Shape,
    wide: bool,
    title: String,
    group: String,
    split: String,
    columns: Vec<String>,
    data: Pivot,
    notes: Notes,
}

struct Report {
    /// The dashboard's title, or what the single chart shows.
    heading: String,
    scope: String,
    filters: String,
    tiles: Vec<Tile>,
}

impl Studio {
    fn snapshot(&self) -> Result<Report, String> {
        let board = self.dashboard.showing();
        let mut tiles = Vec::new();
        let waiting = "Wait for the charts to finish grouping rows.";
        let mut add =
            |chart: &Chart, result: Option<&Result<Pivot, &'static str>>| -> Result<(), String> {
                if chart.shape == Shape::Text {
                    tiles.push(Tile {
                        shape: chart.shape,
                        wide: chart.wide || !board,
                        title: chart.title.clone(),
                        group: String::new(),
                        split: String::new(),
                        columns: Vec::new(),
                        data: Pivot {
                            groups: Vec::new(),
                            rows: 0,
                            measures: Vec::new(),
                            calculations: Vec::new(),
                            series: Vec::new(),
                            cells: Vec::new(),
                        },
                        notes: chart.notes.clone(),
                    });
                    return Ok(());
                }
                if let Some(reason) = self.blocked(chart) {
                    return Err(reason);
                }
                let pivot = result
                    .ok_or(waiting)?
                    .as_ref()
                    .map_err(|e| (*e).to_string())?;
                if pivot.groups.is_empty() {
                    return Err("No rows match these filters.".into());
                }
                let spec = chart.drawn();
                let (group, split, title, columns) = if chart.shape == Shape::Kpi {
                    (
                        String::new(),
                        String::new(),
                        "Key figures".into(),
                        pivot.measures.clone(),
                    )
                } else {
                    let mut group = self.set_of(chart.query).columns()[spec.dimension].clone();
                    if let Some(period) = spec.period {
                        let _ = write!(group, " ({})", period.label());
                    }
                    let split = spec
                        .series
                        .map(|i| self.set_of(chart.query).columns()[i].clone())
                        .unwrap_or_default();
                    let (mut title, columns) = self.labels(chart, pivot, &group);
                    if !split.is_empty() {
                        let _ = write!(title, " × {split}");
                    }
                    (group, split, title, columns)
                };
                let title = match chart.title.as_str() {
                    "" => title,
                    own => own.to_owned(),
                };
                tiles.push(Tile {
                    shape: chart.shape,
                    wide: chart.wide || !board,
                    title,
                    group,
                    split,
                    columns,
                    data: pivot.clone(),
                    notes: chart.notes.clone(),
                });
                Ok(())
            };
        if board {
            for (i, chart) in self.dashboard.charts.iter().enumerate() {
                add(chart, self.dashboard.results.get(i))?;
            }
        } else {
            if self.spec.is_none() {
                return Err(self.unavailable(self.current));
            }
            add(&self.chart(), self.output.as_ref())?;
        }
        if tiles.is_empty() {
            return Err("Add a chart to export the dashboard.".into());
        }
        let several = board && self.queries.len() > 1;
        let drawn = tiles.iter().find(|tile| tile.shape != Shape::Text);
        let mut scope = match drawn {
            _ if several => format!("{} queries", self.queries.len()),
            Some(tile) => format!(
                "{} of {} rows",
                thousands(tile.data.rows as u64),
                thousands(self.set().rows() as u64)
            ),
            None => String::new(),
        };
        if self
            .queries
            .iter()
            .filter_map(|query| query.scope.as_deref())
            .any(|s| s.contains("limit reached") || s.starts_with("First "))
        {
            scope.push_str(" · preview only");
        }
        let filters = self
            .filters
            .iter()
            .map(|filter| self.filter_label(filter))
            .collect::<Vec<_>>()
            .join("   /   ");
        let heading = if !board && !self.chart_title.is_empty() {
            self.chart_title.clone()
        } else if !self.title_text.is_empty() {
            self.title_text.clone()
        } else if board {
            "Dashboard".to_string()
        } else {
            tiles[0].title.clone()
        };
        Ok(Report {
            heading,
            scope,
            filters,
            tiles,
        })
    }

    pub(super) fn export_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        picker(
            "studio-export",
            Some((AppIcon::Download.into(), theme::TEXT_SECONDARY)),
            "Export".into(),
            true,
        )
        .dropdown_menu(move |menu, _, _| Self::export_items(menu, &weak))
    }

    /// What else a dashboard of the project does.
    pub(super) fn board_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let full = self.dashboard.charts.len() >= dashboard::MAX_CHARTS;
        Button::new("board-menu")
            .ghost()
            .compact()
            .h(px(30.))
            .icon(IconName::Ellipsis)
            .accessibility_label("Dashboard options")
            .tooltip("Dashboard options")
            .dropdown_menu(move |menu, _, _| {
                let menu = menu
                    .item(
                        item("Import charts…", &weak, |this, _, cx| {
                            this.import_charts(cx)
                        })
                        .disabled(full),
                    )
                    .separator()
                    .label("Export");
                Self::export_items(menu, &weak)
            })
    }

    fn export_items(mut menu: PopupMenu, weak: &WeakEntity<Self>) -> PopupMenu {
        for (name, format) in [
            ("Offline report (.html)", Format::Html),
            ("PNG image", Format::Png),
            ("SVG image", Format::Svg),
            ("PDF document", Format::Pdf),
            ("Aggregated data (.csv)", Format::Csv),
        ] {
            menu = menu.item(item(name, weak, move |this, _, cx| this.export(format, cx)));
        }
        menu
    }

    fn export(&mut self, format: Format, cx: &mut Context<Self>) {
        let report = match self.snapshot() {
            Ok(report) => report,
            Err(error) => {
                self.view_notice = Some(error);
                cx.notify();
                return;
            }
        };
        let name = format!("{}.{}", file_stem(&report.heading), format.extension());
        let chosen = cx.prompt_for_new_path(&self.view_directory(), Some(&name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = chosen.await else {
                return;
            };
            this.update(cx, |this, cx| {
                this.view_notice = Some("Exporting…".into());
                cx.notify();
            })
            .ok();
            let permit = crate::file_jobs::limiter().acquire().await;
            let result = cx
                .background_spawn(async move {
                    let _permit = permit;
                    let path = format.target(path)?;
                    let bytes = report.encode(format)?;
                    crate::paths::write_atomic(&path, bytes).map_err(|e| e.to_string())?;
                    Ok::<_, String>(path)
                })
                .await;
            this.update(cx, |this, cx| {
                this.view_notice = Some(match result {
                    Ok(path) => format!("Exported {}", path.display()),
                    Err(e) => format!("Export failed. {e}"),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// A file name for `title`: lowercase words joined by dashes.
pub(super) fn file_stem(title: &str) -> String {
    let stem = title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join("-");
    let stem: String = stem.chars().take(80).collect();
    if stem.is_empty() {
        "chart".into()
    } else {
        stem
    }
}

fn escape(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '\n' | '\t' | '\r' => out.push(c),
            '\u{fffe}' | '\u{ffff}' => out.push('�'),
            c if c.is_control() => out.push('�'),
            _ => out.push(c),
        }
    }
    out
}

fn csv_text(text: &str) -> String {
    // Neutralize spreadsheet formulas in user-provided labels, never numbers.
    let prefix = if text.trim_start().starts_with(['=', '+', '-', '@'])
        || text.starts_with(['\t', '\r', '\n'])
    {
        "'"
    } else {
        ""
    };
    format!("\"{prefix}{}\"", text.replace('"', "\"\""))
}

impl Report {
    fn encode(&self, format: Format) -> Result<Vec<u8>, String> {
        if matches!(format, Format::Csv) {
            return self.csv();
        }
        let scene = self.scene();
        match format {
            Format::Svg => Ok(scene.svg().into_bytes()),
            Format::Html => Ok(self.html(&scene.svg()).into_bytes()),
            Format::Png => render::png(&scene),
            Format::Pdf => render::pdf(&scene),
            Format::Csv => unreachable!(),
        }
    }

    fn csv(&self) -> Result<Vec<u8>, String> {
        let mut csv =
            String::from("chart,group_field,group,split_field,split,measure,value,rows,state\r\n");
        for (i, tile) in self.tiles.iter().enumerate() {
            let p = &tile.data;
            let fields = (csv_text(&tile.group), csv_text(&tile.split));
            for (r, row) in p.cells.iter().enumerate() {
                let group = if tile.shape == Shape::Kpi {
                    String::new()
                } else {
                    csv_text(&caption(&p.groups[r]))
                };
                for (c, cell) in row.iter().enumerate() {
                    let split = p
                        .series
                        .get(c / p.measures.len())
                        .map(|k| csv_text(&caption(k)))
                        .unwrap_or_default();
                    let measure = csv_text(&p.measures[c % p.measures.len()]);
                    let rows = cell.as_ref().map_or(0, |v| v.rows);
                    let (value, state) = match cell {
                        None => (String::new(), "missing"),
                        Some(v) => v
                            .value
                            .map_or((String::new(), "null"), |v| (v.to_string(), "value")),
                    };
                    let _ = write!(
                        csv,
                        "{},{},{group},{},{split},{measure},{value},{rows},{state}\r\n",
                        i + 1,
                        fields.0,
                        fields.1
                    );
                    if csv.len() > 64 * 1024 * 1024 {
                        return Err(
                            "CSV exceeds 64 MiB. Filter the dashboard or export a single view."
                                .into(),
                        );
                    }
                }
            }
        }
        Ok(csv.into_bytes())
    }

    fn html(&self, svg: &str) -> String {
        let mut out = format!(
            r#"<!doctype html><html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'">
<title>{}</title>
<style>
body{{color:#ececef;background:#161618;font:15px system-ui;margin:auto;max-width:1320px}}
svg{{width:100%;height:auto;display:block}}main{{padding:0 2.5% 36px}}
summary{{cursor:pointer;font-weight:600;padding:14px 0}}details{{overflow:auto;border-top:1px solid #39393e}}
table{{width:100%;border-collapse:collapse;font-variant-numeric:tabular-nums}}
th,td{{padding:9px;text-align:right;border-top:1px solid #34343a}}tr>:first-child{{text-align:left}}
p{{color:#b8b8c0;overflow-wrap:anywhere}}footer{{color:#77777f;font-size:12px;text-align:right;padding:0 2.5% 28px}}
@media print{{body{{print-color-adjust:exact}}}}
</style><body>{svg}<main><h2>Aggregated data</h2>"#,
            escape(&self.heading)
        );
        if !self.filters.is_empty() {
            let _ = write!(out, "<p>Filters · {}</p>", escape(&self.filters));
        }
        for tile in self.tiles.iter().filter(|t| t.shape != Shape::Text) {
            let _ = write!(
                out,
                "<details><summary>{}</summary><table><thead><tr><th>{}</th>",
                escape(&tile.title),
                escape(&tile.group)
            );
            for name in &tile.columns {
                let _ = write!(out, "<th>{}</th>", escape(name));
            }
            out.push_str("</tr></thead><tbody>");
            for (r, row) in tile.data.cells.iter().enumerate() {
                let group = if tile.shape == Shape::Kpi {
                    "Total".into()
                } else {
                    caption(&tile.data.groups[r])
                };
                let _ = write!(out, "<tr><th>{}</th>", escape(&group));
                for (c, cell) in row.iter().enumerate() {
                    let percent = tile.data.calculations[c % tile.data.measures.len()].is_percent();
                    let value = match cell {
                        None => "—".into(),
                        Some(v) => v.value.map_or_else(
                            || "NULL".into(),
                            |v| {
                                if percent {
                                    format!("{v}%")
                                } else {
                                    v.to_string()
                                }
                            },
                        ),
                    };
                    let _ = write!(out, "<td>{value}</td>");
                }
                out.push_str("</tr>");
            }
            out.push_str("</tbody></table></details>");
        }
        out.push_str(
            "<p>— No matching rows · NULL No value</p></main><footer>Made with Kuery</footer></body></html>",
        );
        out
    }
}

#[cfg(test)]
mod tests;
