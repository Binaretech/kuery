//! SQL over a named set of local files, using the shared SQL editor and grid.
use crate::{
    assets::AppIcon,
    chrome,
    completion::{SharedCatalog, SqlCompletions},
    file_jobs,
    profile_view::{ProfileEvent, ProfilePanel},
    query_tab::{CancelQuery, FormatSql, RunQuery},
    results::ResultsDelegate,
    results_pane::ResultsPane,
    theme::{self, color},
    ui::{format_duration, thousands},
};
use gpui_kit::component::{
    Icon, IconName, h_flex,
    input::{Editor, EditorState},
    table::TableState,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, Window, div, px,
};
use kuery_core::{
    catalog::{TableKind, TableRef},
    completion::{Catalog, Column, Table},
    format,
    result_set::ResultSet,
    script,
};
use kuery_files::{ColumnSchema, PreviewRequest, PreviewScope, SqlFile, SqlSource, SqlTable};
use std::{collections::HashSet, rc::Rc, time::Instant};

/// A table a File SQL tab reads: a data file, or a result added from a
/// query tab.
#[derive(Clone)]
pub struct Source {
    pub sql: SqlSource,
    pub columns: Vec<ColumnSchema>,
    /// What its chip says on hover: the file, or where the result came from.
    pub origin: SharedString,
}

impl Source {
    pub fn name(&self) -> &str {
        self.sql.name()
    }

    /// `results` as a table named after `hint`, renamed if `taken` already
    /// has one by that name.
    pub fn result(hint: &str, origin: &str, results: ResultSet, taken: &[Source]) -> Self {
        let mut used = taken.iter().map(|s| s.name().to_string()).collect();
        let name = table_name(hint, "result", &mut used);
        let rows = thousands(results.rows() as u64);
        Source {
            columns: kuery_files::result_columns(&results),
            origin: format!("{origin} · {rows} rows, as they were when added").into(),
            sql: SqlSource::Table(SqlTable { name, results }),
        }
    }
}

/// What Query files queries: every file with a preview, the one at `active`
/// first.
pub fn query_sources<'a>(
    files: impl IntoIterator<Item = &'a crate::file_tab::FileTab>,
    active: Option<&std::path::Path>,
) -> Vec<Source> {
    let mut sources = files
        .into_iter()
        .filter_map(|file| file.sql_source())
        .collect::<Vec<_>>();
    if let Some(index) = active.and_then(|active| {
        sources
            .iter()
            .position(|(source, _, _)| source.path == active)
    }) {
        sources.rotate_left(index);
    }
    name_sources(sources)
}

/// Names are independent of SQL syntax/filenames, and collisions are explicit.
pub fn name_sources(
    sources: Vec<(
        kuery_files::FileSource,
        kuery_files::FileFingerprint,
        Vec<ColumnSchema>,
    )>,
) -> Vec<Source> {
    let mut used = HashSet::new();
    sources
        .into_iter()
        .map(|(source, fingerprint, columns)| {
            let stem = source
                .path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy();
            let name = table_name(&stem, "file", &mut used);
            // The path and options are fixed when the tab opens.
            let origin = format!("{} · fixed when this tab opened", source.path.display()).into();
            Source {
                sql: SqlSource::File(SqlFile {
                    name,
                    source,
                    fingerprint,
                }),
                columns,
                origin,
            }
        })
        .collect()
}

/// `text` as a table name SQL reads unquoted: lowercase letters, digits
/// and `_`, starting with `fallback` when empty or a digit, with a suffix
/// when `used` has it already.
fn table_name(text: &str, fallback: &str, used: &mut HashSet<String>) -> String {
    let mut base: String = text
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    if base.is_empty() {
        base = fallback.into();
    }
    if base.as_bytes()[0].is_ascii_digit() {
        base = format!("{fallback}_{base}");
    }
    let mut name = base.clone();
    let mut suffix = 2;
    while !used.insert(name.clone()) {
        name = format!("{base}_{suffix}");
        suffix += 1;
    }
    name
}

/// What completion knows of `sources`: each table and its columns.
fn catalog_tables(sources: &[Source]) -> Vec<Table> {
    sources
        .iter()
        .map(|s| Table {
            table: TableRef {
                schema: String::new(),
                name: s.name().to_string(),
            },
            kind: TableKind::Table,
            columns: s
                .columns
                .iter()
                .map(|c| Column {
                    name: c.name.clone(),
                    data_type: c.native_type.clone(),
                })
                .collect(),
        })
        .collect()
}

pub struct FileQueryTab {
    sources: Vec<Source>,
    /// What completion offers: `sources`' tables, kept in step with them.
    catalog: SharedCatalog,
    editor: Entity<EditorState>,
    table: Entity<TableState<ResultsDelegate>>,
    results: Entity<ResultsPane>,
    profile: Entity<ProfilePanel>,
    show_profile: bool,
    status: String,
    error: Option<String>,
    running: bool,
    generation: u64,
    task: Option<Task<()>>,
    focus: FocusHandle,
}
impl FileQueryTab {
    pub fn new(sources: Vec<Source>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sql = format!(
            "-- Queries read entire files; the grid shows up to 10,000 result rows.\nSELECT * FROM \"{}\" LIMIT 100;\n",
            sources[0].name()
        );
        let catalog: SharedCatalog = Rc::new(std::cell::RefCell::new(Catalog {
            search_path: vec![String::new()],
            tables: catalog_tables(&sources),
            ..Default::default()
        }));
        let editor = cx.new(|cx| {
            let mut editor = EditorState::new(window, cx)
                .language("sql")
                .line_number(true)
                .default_value(sql);
            editor.lsp_mut().completion_provider =
                Some(Rc::new(SqlCompletions::new(catalog.clone())));
            editor
        });
        let table = cx.new(|cx| {
            TableState::new(ResultsDelegate::default(), window, cx).cell_selectable(true)
        });
        let profile = cx.new(|_| ProfilePanel::default());
        // A mark picked in the Profile view shows its rows in the grid.
        cx.subscribe(&profile, |this, _, event: &ProfileEvent, cx| {
            let ProfileEvent::ShowRows(rows) = event;
            this.results
                .update(cx, |results, cx| results.filter(rows.clone(), cx));
            this.show_profile = false;
            cx.notify();
        })
        .detach();
        Self {
            sources,
            catalog,
            editor,
            results: cx.new(|cx| ResultsPane::new(table.clone(), cx)),
            table,
            profile,
            show_profile: false,
            status: "Ready · full file inputs · read only".into(),
            error: None,
            running: false,
            generation: 0,
            task: None,
            focus: cx.focus_handle(),
        }
    }
    pub fn title(&self) -> SharedString {
        "File SQL".into()
    }

    /// Adds `results` as a table named after `hint`, for the queries run
    /// from now on. Returns the name it got.
    pub fn add_result(
        &mut self,
        hint: &str,
        origin: &str,
        results: ResultSet,
        cx: &mut Context<Self>,
    ) -> String {
        let source = Source::result(hint, origin, results, &self.sources);
        let name = source.name().to_string();
        self.sources.push(source);
        self.catalog.borrow_mut().tables = catalog_tables(&self.sources);
        self.status = format!("Added the table {name}");
        cx.notify();
        name
    }
    pub fn status(&self) -> &str {
        &self.status
    }
    pub(crate) fn agent_results(&self, cx: &App) -> Option<ResultSet> {
        (!self.running
            && self.error.is_none()
            && !self.table.read(cx).delegate().shown().columns().is_empty())
        .then(|| self.table.read(cx).delegate().shown().clone())
    }
    pub(crate) fn sql_to_run(&self, cx: &App) -> String {
        let text = self.editor.read(cx).text().to_string();
        let range = self.sql_range(&text, cx);
        if range.len() == text.len() {
            text
        } else {
            text[range].to_owned()
        }
    }

    pub(crate) fn agent_target(&self, cx: &App) -> crate::agent_panel::Target {
        let text = self.editor.read(cx).text().to_string();
        crate::agent_panel::Target {
            editor: self.editor.downgrade(),
            range: self.sql_range(&text, cx),
            text,
            title: self.title().to_string(),
        }
    }

    fn sql_range(&self, text: &str, cx: &App) -> std::ops::Range<usize> {
        let editor = self.editor.read(cx);
        let range = editor.selected_range();
        if !text[range.clone()].trim().is_empty() {
            return range;
        }
        script::statement_at(text, editor.cursor()).unwrap_or(0..text.len())
    }

    fn run(&mut self, _: &RunQuery, _: &mut Window, cx: &mut Context<Self>) {
        if self.running {
            return;
        }
        let sql = self.sql_to_run(cx);
        if sql.trim().is_empty() {
            return;
        }
        self.generation += 1;
        let generation = self.generation;
        self.running = true;
        self.error = None;
        self.status = "Running · full file inputs…".into();
        self.table.update(cx, |table, cx| {
            table.delegate_mut().start();
            table.clear_selection(cx);
            table.refresh(cx);
        });
        self.profile.update(cx, |p, cx| p.clear(cx));
        let sources = self
            .sources
            .iter()
            .map(|s| s.sql.clone())
            .collect::<Vec<_>>();
        self.task = Some(cx.spawn(async move |this, cx| {
            let permit = file_jobs::limiter().acquire().await;
            if !this
                .update(cx, |this, _| this.generation == generation && this.running)
                .unwrap_or(false)
            {
                return;
            }
            let started = Instant::now();
            let result = cx
                .background_spawn(async move {
                    let _permit = permit;
                    kuery_files::query_sources(&sources, &sql, PreviewRequest::default())
                })
                .await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.running = false;
                this.task = None;
                match result {
                    Ok(result) => {
                        let prefix = !matches!(result.scope, PreviewScope::Complete);
                        this.status = format!(
                            "{}{} result rows · {} · full file inputs",
                            if prefix { "First " } else { "" },
                            thousands(result.results.rows() as u64),
                            format_duration(started.elapsed())
                        );
                        this.profile.update(cx, |p, cx| {
                            p.load_scoped(result.results.clone(), this.status.clone(), vec![], cx)
                        });
                        this.table.update(cx, |table, cx| {
                            let has_columns = !result.results.columns().is_empty();
                            table.delegate_mut().load(result.results);
                            table.refresh(cx);
                            if table.delegate().rows() > 0 {
                                table.scroll_to_row(0, cx);
                            }
                            if has_columns {
                                table.scroll_to_col(0, cx);
                            }
                        });
                    }
                    Err(error) => {
                        this.table.update(cx, |t, cx| {
                            t.delegate_mut().finish();
                            cx.notify();
                        });
                        this.status = "Query failed".into();
                        this.error = Some(error.to_string());
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }
    fn cancel(&mut self, _: &CancelQuery, _: &mut Window, cx: &mut Context<Self>) {
        if !self.running {
            return;
        }
        self.table.update(cx, |t, cx| {
            t.delegate_mut().finish();
            cx.notify();
        });
        self.generation += 1;
        // Keep the task alive until its worker ends. Its permit remains held.
        self.running = false;
        self.status = "Cancelled · a running Polars worker may finish in the background".into();
        cx.notify();
    }
    fn format(&mut self, _: &FormatSql, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| {
            let selected = editor.selected_text().to_string();
            if selected.trim().is_empty() {
                editor.replace_all(format::format_sql(&editor.text().to_string()), window, cx);
            } else {
                editor.replace(format::format_sql(&selected), window, cx);
            }
        });
    }
}
impl FileQueryTab {
    /// Run, Cancel and Format as in a database query tab, then the tables
    /// this tab can read. The status bar says it is Polars SQL and read only.
    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mac = cfg!(target_os = "macos");
        h_flex()
            .h(px(46.))
            .px_3()
            .gap(px(6.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(color(theme::HAIRLINE))
            .child(
                chrome::primary_button(
                    "file-sql-run",
                    IconName::Play,
                    if self.running { "Running" } else { "Run" },
                    Some(if mac { "⌘↵" } else { "Ctrl+↵" }),
                )
                .on_click(cx.listener(|this, _, window, cx| this.run(&RunQuery, window, cx))),
            )
            .child(
                chrome::icon_button(
                    "file-sql-cancel",
                    IconName::Square,
                    if mac {
                        "Cancel  ⌘."
                    } else {
                        "Cancel  Ctrl+."
                    },
                    self.running,
                )
                .when(self.running, |b| {
                    b.on_click(
                        cx.listener(|this, _, window, cx| this.cancel(&CancelQuery, window, cx)),
                    )
                }),
            )
            .child(
                chrome::icon_button(
                    "file-sql-format",
                    AppIcon::Format,
                    if mac {
                        "Format SQL  ⌘⇧F"
                    } else {
                        "Format SQL  Ctrl+Shift+F"
                    },
                    true,
                )
                .on_click(cx.listener(|this, _, window, cx| this.format(&FormatSql, window, cx))),
            )
            .child(chrome::toolbar_divider())
            .child(h_flex().min_w_0().gap(px(6.)).overflow_hidden().children(
                self.sources.iter().enumerate().map(|(i, source)| {
                    let origin = source.origin.clone();
                    let icon = match source.sql {
                        SqlSource::File(_) => AppIcon::Table,
                        SqlSource::Table(_) => AppIcon::Database,
                    };
                    h_flex()
                        .id(("file-sql-source", i))
                        .h(px(24.))
                        .flex_shrink_0()
                        .gap(px(5.))
                        .px(px(8.))
                        .rounded(px(6.))
                        .bg(color(theme::CONTROL))
                        .text_size(px(12.))
                        .text_color(color(theme::TEXT_SECONDARY))
                        .child(Icon::new(icon).size(px(12.)))
                        .child(SharedString::from(source.name().to_string()))
                        .tooltip(move |window, cx| Tooltip::new(origin.clone()).build(window, cx))
                }),
            ))
    }

    /// Results and Profile, as tabs; the run's figures are in the status bar.
    fn render_panel_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let results = self.table.read(cx).delegate().results();
        let count = (!results.columns().is_empty()).then(|| thousands(results.rows() as u64));
        let tab = |id: &'static str,
                   icon: AppIcon,
                   label: &'static str,
                   count: Option<String>,
                   profile: bool,
                   cx: &mut Context<Self>| {
            let active = self.show_profile == profile;
            h_flex()
                .id(id)
                .h(px(26.))
                .gap(px(6.))
                .px(px(10.))
                .rounded(px(6.))
                .font_weight(FontWeight::MEDIUM)
                .when(active, |t| {
                    t.bg(color(theme::ACTIVE)).text_color(color(theme::TEXT))
                })
                .when(!active, |t| {
                    t.text_color(color(theme::TEXT_TERTIARY))
                        .hover(|s| s.text_color(color(theme::TEXT)))
                })
                .child(Icon::new(icon).size(px(13.)))
                .child(label)
                .children(count.map(|count| {
                    div()
                        .text_size(px(11.))
                        .text_color(color(theme::TEXT_TERTIARY))
                        .child(count)
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.show_profile = profile;
                    cx.notify();
                }))
        };
        h_flex()
            .h(px(36.))
            .px_2()
            .gap(px(2.))
            .flex_shrink_0()
            .border_t_1()
            .border_b_1()
            .border_color(color(theme::HAIRLINE))
            .text_size(px(12.5))
            .child(tab(
                "file-sql-results",
                AppIcon::Table,
                "Results",
                count,
                false,
                cx,
            ))
            .child(tab(
                "file-sql-profile",
                AppIcon::Chart,
                "Profile",
                None,
                true,
                cx,
            ))
    }
}
impl Focusable for FileQueryTab {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Render for FileQueryTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .key_context("FileQueryTab")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::run))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::format))
            .child(self.render_toolbar(cx))
            .child(
                div()
                    .h(px(240.))
                    .flex_shrink_0()
                    .child(Editor::new(&self.editor).h_full().bordered(false)),
            )
            .child(self.render_panel_header(cx))
            .children(
                self.error
                    .clone()
                    .map(|e| div().p_3().text_color(color(theme::AMBER)).child(e)),
            )
            .child(div().flex_1().min_h_0().child(if self.show_profile {
                self.profile.clone().into_any_element()
            } else {
                self.results.clone().into_any_element()
            }))
    }
}

#[cfg(test)]
mod tests {
    use kuery_core::result_set::{BatchBuilder, ColumnKind};

    use super::*;

    fn results() -> ResultSet {
        let mut set = ResultSet::new(vec!["id".into(), "id".into()]);
        set.set_kinds(vec![ColumnKind::Integer, ColumnKind::Integer]);
        let mut builder = BatchBuilder::new(2, 1);
        builder.push_row(|_| Some("1"));
        set.push(builder.finish());
        set
    }

    #[test]
    fn a_result_is_named_after_its_tab() {
        let source = Source::result("Query 1", "Query 1 on local-dev", results(), &[]);
        assert_eq!(source.name(), "query_1");
        assert_eq!(
            source.origin.as_ref(),
            "Query 1 on local-dev · 1 rows, as they were when added"
        );
        let names: Vec<_> = source.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["id", "id_2"]);
    }

    #[test]
    fn a_result_takes_a_name_no_other_table_has() {
        let first = Source::result("monthly_sales", "", results(), &[]);
        let second = Source::result("monthly_sales", "", results(), std::slice::from_ref(&first));
        assert_eq!(second.name(), "monthly_sales_2");
        let numbered = Source::result("2026 report", "", results(), &[]);
        assert_eq!(numbered.name(), "result_2026_report");
    }
}
