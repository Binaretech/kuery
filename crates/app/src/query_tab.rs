//! Query tab: SQL editor and streaming results. Read-only unless write mode
//! is on (see [`crate::write_mode`]): then the tab has a connection of its
//! own, and changes stay in a transaction until Commit or Roll Back. A tab can
//! be bound to a saved query file in the project; its first line,
//! `-- connection: <name>`, is kept in the file but not shown in the editor.
//!
//! The editor and the bottom panel are split by a draggable divider. The
//! panel has a Results tab (the grid) and an Output tab (a log of runs), and
//! can be collapsed down to its tab strip.

mod agent;
pub(crate) use agent::AgentDraft;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::input::{
    Copy, Cut, Editor, EditorState, Enter, InputEvent, Paste, SelectAll, ShowCompletions,
};
use gpui_kit::component::native_menu::NativeMenu;
use gpui_kit::component::table::TableState;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, CursorStyle, DragMoveEvent, Empty, Entity, EventEmitter,
    FocusHandle, Focusable, FontWeight, InteractiveElement as _, IntoElement, KeyBinding,
    ParentElement as _, Pixels, PromptLevel, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Task, Window, actions, div, px,
};
use kuery_core::analysis::{self, StatementKind};
use kuery_core::export::{self, Format};
use kuery_core::result_set::ResultSet;
use kuery_core::session::{Access, Event, QueryError, RunOptions, StatementImpact};
use kuery_core::{format, plan, script};

use kuery_core::session::Session;

use crate::assets::AppIcon;
use crate::audit::{self, AuditAction, AuditRecord};
use crate::chrome::{self, Pane as _, Pressable as _};
use crate::completion::{SharedCatalog, SqlCompletions};
use crate::connection::{Db, ReconnectConnection, WriteKind};
use crate::history::HistoryEntry;
use crate::plan_view::{PlanEvent, PlanPanel};
use crate::profile_view::ProfilePanel;
use crate::project::with_connection_header;
use crate::results::ResultsDelegate;
use crate::results_pane::ResultsPane;
use crate::theme::{self, color};
use crate::ui::{format_duration, thousands};
use crate::write_mode::{self, Review};

actions!(
    kuery,
    [
        AgentExplain,
        AgentOptimize,
        AgentFix,
        AgentRefactor,
        RunQuery,
        RunAll,
        FormatSql,
        CancelQuery,
        SaveQuery,
        SaveQueryAs,
        ToggleResults,
        UseReadOnly,
        UseWrite,
        UseFullWrite,
        ExportResults,
        QueryResultsInFileSql,
        PreviewImpact,
        CommitTransaction,
        RollbackTransaction,
        ExplainQuery,
        ExplainAnalyze,
    ]
);

/// An open transaction with no runs for this long is rolled back.
const IDLE_ROLLBACK: Duration = Duration::from_secs(10 * 60);
/// The transaction bar counts down over the last stretch.
const IDLE_WARNING: Duration = Duration::from_secs(2 * 60);
/// How often a running query's elapsed time is redrawn: it shows tenths of a
/// second, and a redraw per frame keeps a slow processor busy.
const ELAPSED_REFRESH: Duration = Duration::from_millis(100);

/// Write mode of a tab.
enum WriteState {
    Off,
    Connecting,
    On(WriteSession),
    Failed(String),
}

/// The tab's own read-write connection and its open transaction, if any.
struct WriteSession {
    session: Session,
    kind: WriteKind,
    /// Statements and rows changed since the transaction opened.
    statements: usize,
    affected: u64,
    opened: Option<Instant>,
    last_run: Instant,
    /// A commit or rollback is on its way.
    ending: bool,
}

impl WriteSession {
    fn new(session: Session, kind: WriteKind) -> Self {
        Self {
            session,
            kind,
            statements: 0,
            affected: 0,
            opened: None,
            last_run: Instant::now(),
            ending: false,
        }
    }

    fn reset(&mut self) {
        self.statements = 0;
        self.affected = 0;
        self.opened = None;
        self.ending = false;
    }
}

/// Editor keys that are not commands: `secondary-enter` runs the query (it is
/// the `query.run` shortcut), so a new line moves to `secondary-shift-enter`.
/// `ctrl-space` asks for completions where typing alone would not.
pub fn bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new(
            crate::keymap::secondary!("shift-enter"),
            Enter {
                secondary: false,
                shift: true,
            },
            Some("(QueryTab || FileQueryTab) > Input"),
        ),
        KeyBinding::new(
            "ctrl-space",
            ShowCompletions,
            Some("(QueryTab || FileQueryTab) > Input"),
        ),
    ]
}

const DEFAULT_EDITOR_HEIGHT: Pixels = px(240.);
const MIN_EDITOR_HEIGHT: Pixels = px(60.);
/// Room kept for the bottom panel when the divider is dragged down.
const MIN_PANEL_HEIGHT: Pixels = px(110.);

#[derive(Clone, Copy, PartialEq, Eq)]
enum PanelTab {
    Results,
    Plan,
    Output,
}

/// One run, as the Output tab lists it.
struct OutputEntry {
    run: usize,
    connection: SharedString,
    sql: String,
    outcome: String,
    failed: bool,
}

/// Dragged value for the divider between the editor and the panel.
struct SplitDrag;

impl Render for SplitDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

pub const EXAMPLE_SQL: &str = "-- Read-only: runs inside BEGIN TRANSACTION READ ONLY.\n\
-- ⌘↵ runs the statement under the cursor (or the selection), ⌥⌘↵ runs it all.\n\
-- ⌘⇧↵ inserts a new line, ⌘⇧F formats, ⌘S saves it in the project.\n\
select current_database(), current_user, version();\n";

enum RunState {
    Idle,
    Running {
        started: Instant,
        /// Refreshes the elapsed time; dropped, and so stopped, with the state.
        _tick: Task<()>,
    },
    Done {
        rows: usize,
        elapsed: Duration,
        first_batch_after: Option<Duration>,
        /// Rows changed, for runs that write.
        changed: Option<u64>,
        /// Whether those changes are already kept (full write).
        applied: bool,
    },
    Failed(String),
}

/// Emitted after every run, for the sidebar's History.
pub struct QueryRan(pub HistoryEntry);

/// Emitted after the query is written to a file.
pub struct QuerySaved(pub PathBuf);

/// Asks for the results to be queried in File SQL, next to data files and
/// other results: a copy of the rows as they are now.
pub struct ResultsToFileSql {
    /// What the table is named after: the tab's title.
    pub name: String,
    /// Where the rows came from, for the table's tooltip.
    pub origin: String,
    pub results: ResultSet,
}

pub struct QueryTab {
    db: Db,
    /// SQL of the run in progress or the last one.
    last_sql: String,
    plan_sql: String,
    row_anchor: Option<(u64, usize)>,
    title: SharedString,
    /// The saved query this tab edits, if any.
    file: Option<PathBuf>,
    /// Where "Save As" proposes to put the file.
    queries_dir: PathBuf,
    /// Editor text as last saved (or as opened), to tell unsaved changes.
    saved_text: String,
    dirty: bool,
    save_error: Option<String>,
    editor: Entity<EditorState>,
    table: Entity<TableState<ResultsDelegate>>,
    /// The grid with its totals and cell inspector.
    results: Entity<ResultsPane>,
    run: RunState,
    /// Whether the last run failed because the connection was lost.
    connection_lost: bool,
    run_task: Option<Task<()>>,
    editor_height: Pixels,
    panel_collapsed: bool,
    panel_tab: PanelTab,
    output: Vec<OutputEntry>,
    write: WriteState,
    pub(crate) profile: Entity<ProfilePanel>,
    plan: Entity<PlanPanel>,
    plan_task: Option<Task<()>>,
    /// Whether the run in progress goes into the write transaction.
    run_writes: bool,
    /// Checks the open transaction for idleness while write mode is on.
    idle_watch: Option<Task<()>>,
    /// Tables and columns the editor completes, reloaded after schema changes.
    completion_catalog: SharedCatalog,
    catalog_task: Option<Task<()>>,
    focus_handle: FocusHandle,
}

impl QueryTab {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        workspace: gpui_kit::WeakEntity<crate::workspace::WorkspaceView>,
        db: Db,
        title: impl Into<SharedString>,
        sql: &str,
        file: Option<PathBuf>,
        queries_dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let sql = sql.to_string();
        let saved_text = sql.clone();
        let completion_catalog = SharedCatalog::default();
        let editor = cx.new(|cx| {
            let mut editor = EditorState::new(window, cx)
                .language("sql")
                .line_number(true)
                .default_value(sql);
            let target = crate::completion::InlineTarget {
                workspace,
                editor: cx.weak_entity(),
            };
            editor.lsp_mut().completion_provider = Some(Rc::new(SqlCompletions::for_query(
                completion_catalog.clone(),
                target,
            )));
            editor
        });
        cx.subscribe(&editor, |this, editor, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let dirty = *editor.read(cx).text() != this.saved_text;
                if dirty != this.dirty {
                    this.dirty = dirty;
                    cx.notify();
                }
            }
        })
        .detach();
        let table = cx.new(|cx| {
            TableState::new(ResultsDelegate::default(), window, cx).cell_selectable(true)
        });
        let row_menu = Self::agent_row_menu(cx);
        table.update(cx, |table, _| {
            table.delegate_mut().set_row_menu(Some(row_menu))
        });
        let results = cx.new(|cx| ResultsPane::new(table.clone(), cx));
        // The results' columns and charts, shown in the Visualize tab.
        let profile = cx.new(|_| ProfilePanel::default());
        let plan = cx.new(|_| PlanPanel::default());
        cx.subscribe_in(
            &plan,
            window,
            |this, _, event: &PlanEvent, window, cx| match event {
                PlanEvent::Explain { analyze } => this.explain(*analyze, window, cx),
                // Its plan tab is not made cancellable.
                PlanEvent::Cancel => {}
            },
        )
        .detach();
        let title = match &file {
            Some(path) => file_title(path),
            None => title.into(),
        };
        let mut tab = Self {
            db,
            last_sql: String::new(),
            plan_sql: String::new(),
            row_anchor: None,
            title,
            file,
            queries_dir,
            saved_text,
            dirty: false,
            save_error: None,
            editor,
            table,
            results,
            run: RunState::Idle,
            connection_lost: false,
            run_task: None,
            editor_height: DEFAULT_EDITOR_HEIGHT,
            panel_collapsed: false,
            panel_tab: PanelTab::Results,
            output: Vec::new(),
            write: WriteState::Off,
            profile,
            plan,
            plan_task: None,
            run_writes: false,
            idle_watch: None,
            completion_catalog,
            catalog_task: None,
            focus_handle: cx.focus_handle(),
        };
        tab.load_completion_catalog(cx);
        tab
    }

    /// Loads what the editor completes. On failure the previous catalog
    /// stays, and completion offers keywords only until a later load works.
    fn load_completion_catalog(&mut self, cx: &mut Context<Self>) {
        let load = self.db.session.completion_catalog();
        let shared = self.completion_catalog.clone();
        self.catalog_task = Some(cx.spawn(async move |_, _| {
            if let Ok(loaded) = load.await {
                *shared.borrow_mut() = loaded;
            }
        }));
    }

    pub fn title(&self) -> SharedString {
        self.title.clone()
    }

    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// The editor's text.
    pub fn text(&self, cx: &App) -> String {
        self.editor.read(cx).text().to_string()
    }

    /// The text as last saved (or as opened).
    pub fn saved_text(&self) -> &str {
        &self.saved_text
    }

    /// Takes `saved` as the text last saved, for a tab reopened after a
    /// restart with the edits it had: they show as unsaved again.
    pub fn restore_saved_text(&mut self, saved: String, cx: &mut Context<Self>) {
        self.dirty = *self.editor.read(cx).text() != saved;
        self.saved_text = saved;
        cx.notify();
    }

    /// Saves to the tab's file, or asks where if it has none.
    pub fn request_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save(&SaveQuery, window, cx);
    }

    fn save(&mut self, _: &SaveQuery, window: &mut Window, cx: &mut Context<Self>) {
        match self.file.clone() {
            Some(path) => self.write(path, cx),
            None => self.save_as(&SaveQueryAs, window, cx),
        }
    }

    fn save_as(&mut self, _: &SaveQueryAs, _: &mut Window, cx: &mut Context<Self>) {
        let _ = std::fs::create_dir_all(&self.queries_dir);
        let directory = self
            .file
            .as_ref()
            .and_then(|f| f.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| self.queries_dir.clone());
        let suggested = format!("{}.sql", self.title.to_lowercase().replace(' ', "_"));
        let chosen = cx.prompt_for_new_path(&directory, Some(&suggested));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(mut path))) = chosen.await {
                if path.extension().is_none() {
                    path.set_extension("sql");
                }
                this.update(cx, |this, cx| this.write(path, cx)).ok();
            }
        })
        .detach();
    }

    /// Writes the editor text, with the connection line on top, to `path`.
    fn write(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).text().to_string();
        let contents = with_connection_header(&text, &self.db.name);
        let written = path
            .parent()
            .map(std::fs::create_dir_all)
            .transpose()
            .and_then(|_| std::fs::write(&path, contents));
        match written {
            Ok(()) => {
                self.title = file_title(&path);
                self.file = Some(path.clone());
                self.saved_text = text;
                self.dirty = false;
                self.save_error = None;
                cx.emit(QuerySaved(path));
            }
            Err(error) => {
                self.save_error = Some(format!("Could not save {}: {error}", path.display()))
            }
        }
        cx.notify();
    }

    /// Runs the selection, or else the statement under the cursor.
    fn run_query(&mut self, _: &RunQuery, window: &mut Window, cx: &mut Context<Self>) {
        let sql = self.sql_to_run(cx);
        self.run_sql(sql, window, cx);
    }

    /// Runs everything in the editor.
    fn run_all(&mut self, _: &RunAll, window: &mut Window, cx: &mut Context<Self>) {
        let sql = self.editor.read(cx).text().to_string();
        self.run_sql(sql, window, cx);
    }

    /// The selection if there is one; otherwise the statement under the
    /// cursor, or the whole text when it holds a single statement (or cannot
    /// be split).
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
        let dialect = self.db.session.dialect();
        if script::statements_in(dialect, text).is_some_and(|ranges| ranges.len() > 1) {
            return script::statement_at_in(dialect, text, editor.cursor())
                .unwrap_or(0..text.len());
        }
        0..text.len()
    }

    pub(crate) fn agent_plan<'a>(&self, cx: &'a App) -> Option<&'a str> {
        self.plan.read(cx).agent_text()
    }

    /// Formats the selection, or the whole text; undo brings it back.
    fn format_sql(&mut self, _: &FormatSql, window: &mut Window, cx: &mut Context<Self>) {
        let dialect = self.db.session.dialect();
        self.editor.update(cx, |editor, cx| {
            let selected = editor.selected_text().to_string();
            if !selected.trim().is_empty() {
                let formatted = format::format_sql_in(dialect, &selected);
                if formatted != selected {
                    editor.replace(formatted, window, cx);
                }
            } else {
                let text = editor.text().to_string();
                let formatted = format::format_sql_in(dialect, &text);
                if formatted != text {
                    editor.replace_all(formatted, window, cx);
                }
            }
        });
    }

    fn run_sql(&mut self, sql: String, window: &mut Window, cx: &mut Context<Self>) {
        match &self.write {
            WriteState::Off | WriteState::Failed(_) => self.execute(sql, false, cx),
            WriteState::Connecting => {}
            WriteState::On(write) if !self.db.allows(write.kind) => {
                let reason = format!(
                    "{} on this connection is no longer allowed: switch to Read-only, or \
                     allow it again",
                    write.kind.label()
                );
                self.refuse(sql, reason, cx);
            }
            WriteState::On(write) => {
                let kind = write.kind;
                match write_mode::review(self.db.session.dialect(), &sql, self.db.environment, kind)
                {
                    Review::Run { writes } => self.execute(sql, writes, cx),
                    Review::Refuse(reason) => self.refuse(sql, reason, cx),
                    Review::Confirm(confirmation) => {
                        let (preview_tab, run_tab) = (cx.weak_entity(), cx.weak_entity());
                        let (preview_sql, run_sql) = (sql.clone(), sql);
                        write_mode::open_review(
                            confirmation,
                            &self.db,
                            kind,
                            window,
                            cx,
                            move |dialog, _, cx| {
                                let sql = preview_sql.clone();
                                preview_tab
                                    .update(cx, |tab, cx| tab.preview_into(sql, dialog, cx))
                                    .ok();
                            },
                            move |_, cx| {
                                let sql = run_sql.clone();
                                run_tab
                                    .update(cx, |tab, cx| tab.execute(sql, true, cx))
                                    .ok();
                            },
                        );
                    }
                }
            }
        }
    }

    /// Previews the selection or the statement under the cursor, without
    /// asking: the result goes to the Output tab.
    fn preview_impact(&mut self, _: &PreviewImpact, _: &mut Window, cx: &mut Context<Self>) {
        let sql = self.sql_to_run(cx);
        let WriteState::On(write) = &self.write else {
            self.refuse(
                sql,
                "Turn on Write or Full write to preview what a script changes".into(),
                cx,
            );
            return;
        };
        match write_mode::review(
            self.db.session.dialect(),
            &sql,
            self.db.environment,
            write.kind,
        ) {
            Review::Refuse(reason) => self.refuse(sql, reason, cx),
            Review::Run { .. } | Review::Confirm(_) => {
                if let Some(preview) = self.run_preview(sql, cx) {
                    cx.spawn(async move |this, cx| {
                        preview.await.ok();
                        this.update(cx, |this, cx| {
                            this.panel_collapsed = false;
                            this.panel_tab = PanelTab::Output;
                            cx.notify();
                        })
                        .ok();
                    })
                    .detach();
                }
            }
        }
    }

    /// Previews for the review dialog and hands it the result.
    fn preview_into(
        &mut self,
        sql: String,
        dialog: gpui_kit::WeakEntity<write_mode::ReviewDialog>,
        cx: &mut Context<Self>,
    ) {
        let Some(preview) = self.run_preview(sql, cx) else {
            return;
        };
        cx.spawn(async move |_, cx| {
            let result = preview.await;
            dialog
                .update(cx, |dialog, cx| dialog.set_preview(result, cx))
                .ok();
        })
        .detach();
    }

    /// Runs `sql` and undoes it, to see what it would change; logs it in
    /// Output and the audit log. `None` outside write mode.
    fn run_preview(
        &mut self,
        sql: String,
        cx: &mut Context<Self>,
    ) -> Option<Task<Result<Vec<StatementImpact>, String>>> {
        let WriteState::On(write) = &self.write else {
            return None;
        };
        let dialect = write.session.dialect();
        let preview = write.session.preview(
            sql.clone(),
            RunOptions {
                statement_timeout: Duration::from_secs(60),
                ..RunOptions::default()
            },
        );
        Some(cx.spawn(async move |this, cx| {
            let result = preview.await.map_err(describe_error);
            this.update(cx, |this, cx| {
                let (outcome, failed) = match &result {
                    Ok(impacts) => (
                        format!(
                            "Preview (undone): {}",
                            write_mode::describe_impact(dialect, &sql, impacts).join(" · ")
                        ),
                        false,
                    ),
                    Err(error) => (format!("Preview failed: {error}"), true),
                };
                this.audit(AuditAction::Preview, &sql, &outcome, None, failed, cx);
                this.log(&sql, outcome, failed, cx);
            })
            .ok();
            result
        }))
    }

    /// Logs a script that write mode will not run.
    fn refuse(&mut self, sql: String, reason: String, cx: &mut Context<Self>) {
        self.last_sql = sql;
        self.record(reason.clone(), true, cx);
        self.run = RunState::Failed(reason);
        self.panel_collapsed = false;
        cx.notify();
    }

    /// Runs `sql`. If `writes`, in the write transaction or applied right
    /// away, depending on the write mode; otherwise read-only (on the write
    /// connection when write mode is on, so it sees uncommitted changes).
    fn execute(&mut self, sql: String, writes: bool, cx: &mut Context<Self>) {
        self.execute_reporting(sql, writes, None, cx);
    }

    pub(crate) fn agent_grid<'a>(&'a self, cx: &'a App) -> Option<(&'a ResultsDelegate, &'a str)> {
        let grid = self.table.read(cx).delegate();
        (matches!(self.run, RunState::Done { .. }) && !grid.shown().columns().is_empty())
            .then_some((grid, &self.last_sql))
    }

    /// Only for a fresh tab after explicit confirmation in the project window.
    /// The query tab owns the write, its audit entry, and its uncommitted state
    /// even when the agent disconnects before it finishes.
    pub(crate) fn run_approved_write(
        &mut self,
        session: Session,
        cx: &mut Context<Self>,
    ) -> futures::channel::oneshot::Receiver<Result<u64, QueryError>> {
        let (tx, rx) = futures::channel::oneshot::channel();
        self.write = WriteState::On(WriteSession::new(session, WriteKind::Transactional));
        self.watch_idle(cx);
        self.execute_reporting(self.text(cx), true, Some(tx), cx);
        rx
    }

    /// Replaces the SQL of a tab the agent opened, which counts as opened with
    /// it. Undo brings the previous text back.
    pub(crate) fn write_agent_sql(
        &mut self,
        sql: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.saved_text = sql.clone();
        self.editor
            .update(cx, |editor, cx| editor.replace_all(sql, window, cx));
        self.dirty = self.text(cx) != self.saved_text;
        cx.notify();
    }

    /// Shows a read that already ran as if it ran here: `events` are all it
    /// sent. Not while the tab runs something or is in write mode.
    pub(crate) fn show_finished_read(
        &mut self,
        sql: String,
        events: Vec<Event>,
        cx: &mut Context<Self>,
    ) {
        self.profile.update(cx, |profile, cx| profile.clear(cx));
        self.table.update(cx, |table, cx| {
            table.delegate_mut().start();
            table.refresh(cx);
        });
        self.connection_lost = false;
        self.panel_collapsed = false;
        self.panel_tab = PanelTab::Results;
        self.last_sql = sql;
        for event in events {
            self.on_event(event, cx);
        }
    }

    fn execute_reporting(
        &mut self,
        sql: String,
        writes: bool,
        mut report: Option<futures::channel::oneshot::Sender<Result<u64, QueryError>>>,
        cx: &mut Context<Self>,
    ) {
        // A write goes on when its receiver is dropped (it sends no rows to
        // notice), and its outcome and audit record would be lost with it.
        if self.is_running() && self.run_writes {
            self.log(
                "RUN",
                "A write is still running: wait for it to finish, or cancel it first".into(),
                true,
                cx,
            );
            cx.notify();
            return;
        }
        let (session, kind) = match &self.write {
            WriteState::On(write) => (write.session.clone(), Some(write.kind)),
            _ => (self.db.session.clone(), None),
        };
        // Dropping the previous task drops its receiver and cancels that query.
        self.run_task = None;
        self.profile.update(cx, |profile, cx| profile.clear(cx));
        self.table.update(cx, |table, cx| {
            table.delegate_mut().start();
            table.refresh(cx);
        });
        self.run = RunState::Running {
            started: Instant::now(),
            _tick: Self::tick(cx),
        };
        self.connection_lost = false;
        self.run_writes = writes;
        // A run brings its results into view.
        self.panel_collapsed = false;
        self.panel_tab = PanelTab::Results;
        cx.notify();

        self.last_sql = sql.clone();
        let write_options = RunOptions {
            statement_timeout: Duration::from_secs(60),
            ..RunOptions::default()
        };
        let rx = match (writes, kind) {
            (true, Some(WriteKind::Full)) => session.run_autocommit(sql, write_options),
            (true, _) => session.run_in_transaction(sql, write_options),
            (false, _) => session.run_read_only(sql, RunOptions::default()),
        };
        self.run_task = Some(cx.spawn(async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                if this
                    .update(cx, |this, cx| {
                        if report.is_some() {
                            let outcome = match &event {
                                Event::Finished(summary) => Some(Ok(summary.affected)),
                                Event::Failed(error) => Some(Err(error.clone())),
                                _ => None,
                            };
                            if let Some(outcome) = outcome
                                && let Some(tx) = report.take()
                            {
                                let _ = tx.send(outcome);
                            }
                        }
                        this.on_event(event, cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Columns(names) => self.table.update(cx, |table, cx| {
                table.delegate_mut().set_columns(names);
                table.refresh(cx);
            }),
            Event::Types(kinds) => self.table.update(cx, |table, cx| {
                table.delegate_mut().set_kinds(kinds);
                cx.notify();
            }),
            Event::Batch(batch) => self.table.update(cx, |table, cx| {
                table.delegate_mut().push(batch);
                cx.notify();
            }),
            Event::Finished(summary) => {
                self.finish_table(cx);
                let changed = self.run_writes.then_some(summary.affected);
                let mut applied = false;
                if let (true, WriteState::On(write)) = (self.run_writes, &mut self.write) {
                    write.last_run = Instant::now();
                    match write.kind {
                        WriteKind::Transactional => {
                            write.statements += summary.statements;
                            write.affected += summary.affected;
                            write.opened.get_or_insert_with(Instant::now);
                        }
                        WriteKind::Full => applied = true,
                    }
                }
                let outcome = match changed {
                    Some(changed) => format!(
                        "{} · {} changed · {} · {}",
                        plural(summary.statements, "statement"),
                        plural_rows(changed),
                        format_duration(summary.elapsed),
                        if applied { "applied" } else { "not committed" }
                    ),
                    None => format!(
                        "{} rows · {}",
                        thousands(summary.rows as u64),
                        format_duration(summary.elapsed)
                    ),
                };
                if self.run_writes {
                    let sql = self.last_sql.clone();
                    let changed = Some((summary.statements, summary.affected));
                    self.audit(AuditAction::Run, &sql, &outcome, changed, false, cx);
                }
                self.record(outcome, false, cx);
                if changes_schema(self.db.session.dialect(), &self.last_sql) {
                    self.load_completion_catalog(cx);
                }
                self.run = RunState::Done {
                    rows: summary.rows,
                    elapsed: summary.elapsed,
                    first_batch_after: summary.first_batch_after,
                    changed,
                    applied,
                };
                if self.profile.read(cx).studio().is_some() {
                    self.compute_profile(cx);
                }
                self.show_typed_plan(cx);
            }
            Event::Failed(error) => {
                self.finish_table(cx);
                self.connection_lost = matches!(error, QueryError::Connection(_));
                let mut message = describe_error(error);
                if let WriteState::On(write) = &mut self.write {
                    write.last_run = Instant::now();
                    if self.run_writes && write.kind == WriteKind::Full {
                        message.push_str(" · nothing was applied");
                    } else if self.run_writes {
                        if write.session.in_transaction() {
                            message.push_str(" · this script was undone, earlier changes are kept");
                        } else {
                            write.reset();
                            message.push_str(" · the transaction ended");
                        }
                    }
                }
                if self.run_writes {
                    let sql = self.last_sql.clone();
                    self.audit(AuditAction::Run, &sql, &message, None, true, cx);
                }
                self.record(message.clone(), true, cx);
                self.run = RunState::Failed(message);
            }
        }
        cx.notify();
    }

    fn explain_query(&mut self, _: &ExplainQuery, window: &mut Window, cx: &mut Context<Self>) {
        self.explain(false, window, cx);
    }

    fn explain_analyze(&mut self, _: &ExplainAnalyze, window: &mut Window, cx: &mut Context<Self>) {
        self.explain(true, window, cx);
    }

    /// Shows the plan of the statement under the cursor (or the selection)
    /// in the Plan tab: estimated, or with `analyze` measured by running it.
    /// Measuring a statement that writes needs write mode, and a yes: it
    /// runs for real and is rolled back.
    fn explain(&mut self, analyze: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.plan_task.is_some() || self.is_running() {
            return;
        }
        let statement = self.sql_to_run(cx);
        self.select_panel_tab(PanelTab::Plan, cx);
        if !self.db.session.has_plans() {
            let message = format!(
                "Kuery draws no plans for {}: run its own EXPLAIN as a query to see one.",
                self.db.session.server_label()
            );
            self.plan.update(cx, |plan, cx| plan.fail(message, cx));
            return;
        }
        if let Err(error) = plan::explain_sql(&statement, analyze) {
            self.plan.update(cx, |plan, cx| plan.fail(error, cx));
            return;
        }
        let writes = analyze
            && analysis::analyze_in(self.db.session.dialect(), &statement)
                .map_or(true, |a| a.writes());
        let options = RunOptions {
            statement_timeout: Duration::from_secs(60),
            ..RunOptions::default()
        };
        if !writes {
            self.plan_sql = statement.clone();
            let explain = self.db.session.explain(statement, analyze, options);
            self.run_explain(analyze, explain, cx);
            return;
        }
        let WriteState::On(write) = &self.write else {
            self.plan.update(cx, |plan, cx| {
                plan.fail(
                    "Explain Analyze runs the statement, and this one changes data. Switch \
                     to Write to measure it: Kuery rolls it back afterwards."
                        .into(),
                    cx,
                )
            });
            return;
        };
        let session = write.session.clone();
        let answer = window.prompt(
            PromptLevel::Warning,
            "Run this statement to measure it?",
            Some(
                "Explain Analyze runs it for real, then rolls it back: the data stays as it \
                 was, but triggers fire and sequences advance.",
            ),
            &["Run and Roll Back", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if !matches!(answer.await, Ok(0)) {
                return;
            }
            this.update(cx, |this, cx| {
                let sql = statement.clone();
                this.plan_sql = sql.clone();
                let explain = session.explain_and_undo(statement, options);
                this.audit(
                    AuditAction::Preview,
                    &format!("EXPLAIN ANALYZE {sql}"),
                    "measured and rolled back",
                    None,
                    false,
                    cx,
                );
                this.run_explain(true, explain, cx);
            })
            .ok();
        })
        .detach();
    }

    fn run_explain(
        &mut self,
        analyze: bool,
        explain: impl Future<Output = Result<String, QueryError>> + 'static,
        cx: &mut Context<Self>,
    ) {
        self.plan.update(cx, |plan, cx| plan.loading(analyze, cx));
        self.plan_task = Some(cx.spawn(async move |this, cx| {
            let result = explain.await;
            this.update(cx, |this, cx| {
                this.plan_task = None;
                this.plan.update(cx, |plan, cx| match result {
                    Ok(output) => plan.show(output, cx),
                    Err(error) => plan.fail(describe_error(error), cx),
                });
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// After an EXPLAIN typed in the editor runs, shows its plan in the
    /// Plan tab too (as a tree when it was in JSON).
    fn show_typed_plan(&mut self, cx: &mut Context<Self>) {
        if !plan::is_explain(&self.last_sql) {
            return;
        }
        let set = self.table.read(cx).delegate().results();
        if set.columns().len() != 1 || !set.columns()[0].eq_ignore_ascii_case("query plan") {
            return;
        }
        let lines: Vec<String> = set
            .column_values(0)
            .map(|value| value.unwrap_or_default().to_string())
            .collect();
        self.plan_sql = self.last_sql.clone();
        let output = lines.join("\n");
        self.plan.update(cx, |plan, cx| plan.show(output, cx));
        self.panel_tab = PanelTab::Plan;
    }

    /// Appends a write-mode event to the audit log, off the UI thread.
    fn audit(
        &self,
        action: AuditAction,
        sql: &str,
        outcome: &str,
        changed: Option<(usize, u64)>,
        failed: bool,
        cx: &mut Context<Self>,
    ) {
        let mode = match &self.write {
            WriteState::On(write) => write.kind.label(),
            _ => WriteKind::Transactional.label(),
        };
        // `<project>/.kuery/queries` → `<project>`.
        let project = self
            .queries_dir
            .ancestors()
            .nth(2)
            .unwrap_or(&self.queries_dir);
        let record = AuditRecord::new(
            project,
            self.db.name.as_ref(),
            self.db.environment,
            mode,
            action,
            sql,
        )
        .finished(outcome, changed, failed);
        audit::append_in_background(record, cx);
    }

    /// Adds a line to the Output tab for something that is not a script run.
    fn log(&mut self, sql: &str, outcome: String, failed: bool, cx: &mut Context<Self>) {
        let previous = std::mem::replace(&mut self.last_sql, sql.to_string());
        self.record(outcome, failed, cx);
        self.last_sql = previous;
    }

    fn record(&mut self, outcome: String, failed: bool, cx: &mut Context<Self>) {
        self.output.push(OutputEntry {
            run: self.output.len() + 1,
            connection: self.db.name.clone(),
            sql: self.last_sql.clone(),
            outcome: outcome.clone(),
            failed,
        });
        cx.emit(QueryRan(HistoryEntry::now(
            &self.db.name,
            &self.last_sql,
            outcome,
            failed,
        )));
    }

    pub(crate) fn uses_editor(&self, editor: &gpui_kit::WeakEntity<EditorState>) -> bool {
        self.editor.downgrade() == *editor
    }

    pub fn db(&self) -> &Db {
        &self.db
    }

    /// Replaces the tab's connection after a reconnect, resetting write mode
    /// (the previous session and any open transaction belonged to the old
    /// connection) and reloading completions.
    pub fn set_db(&mut self, db: Db, cx: &mut Context<Self>) {
        self.db = db;
        *self.completion_catalog.borrow_mut() = Default::default();
        self.write = WriteState::Off;
        self.idle_watch = None;
        self.connection_lost = false;
        self.load_completion_catalog(cx);
        cx.notify();
    }

    pub fn focus_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |editor, cx| editor.focus(window, cx));
    }

    fn finish_table(&mut self, cx: &mut Context<Self>) {
        self.table.update(cx, |table, cx| {
            table.delegate_mut().finish();
            cx.notify();
        });
    }

    fn cancel_query(&mut self, _: &CancelQuery, _: &mut Window, cx: &mut Context<Self>) {
        self.cancel_running(cx);
    }

    pub(crate) fn cancel_running(&mut self, cx: &mut Context<Self>) {
        if let RunState::Running { .. } = self.run {
            match &self.write {
                WriteState::On(write) => write.session.cancel(),
                _ => self.db.session.cancel(),
            }
            cx.notify();
        }
    }

    /// Whether a transaction is waiting for Commit or Roll Back.
    pub fn in_transaction(&self) -> bool {
        matches!(&self.write, WriteState::On(write) if write.session.in_transaction())
    }

    fn use_read_only(&mut self, _: &UseReadOnly, window: &mut Window, cx: &mut Context<Self>) {
        self.set_mode(None, window, cx);
    }

    fn use_write(&mut self, _: &UseWrite, window: &mut Window, cx: &mut Context<Self>) {
        self.set_mode(Some(WriteKind::Transactional), window, cx);
    }

    fn use_full_write(&mut self, _: &UseFullWrite, window: &mut Window, cx: &mut Context<Self>) {
        self.set_mode(Some(WriteKind::Full), window, cx);
    }

    /// Switches between read-only (`None`) and the write modes. On
    /// production, asks to allow what is missing first (full write needs
    /// writes allowed, then full writes allowed).
    fn set_mode(&mut self, target: Option<WriteKind>, window: &mut Window, cx: &mut Context<Self>) {
        let current = match &self.write {
            WriteState::Connecting => return,
            WriteState::On(write) => Some(write.kind),
            WriteState::Off | WriteState::Failed(_) => None,
        };
        if target == current {
            return;
        }
        let Some(kind) = target else {
            self.leave_write_mode(window, cx);
            return;
        };
        if !self.db.allows(kind) {
            let missing = if self.db.allows(WriteKind::Transactional) {
                WriteKind::Full
            } else {
                WriteKind::Transactional
            };
            let this = cx.weak_entity();
            write_mode::allow_writes(self.db.clone(), missing, window, cx, move |window, cx| {
                // Once the dialog is gone: this may open the next one.
                let this = this.clone();
                window.defer(cx, move |window, cx| {
                    this.update(cx, |this, cx| this.set_mode(Some(kind), window, cx))
                        .ok();
                });
            });
            return;
        }
        match &mut self.write {
            WriteState::On(write) if kind == WriteKind::Full && write.session.in_transaction() => {
                self.settle_transaction_then(
                    "Full write keeps no transaction open. The changes are only kept if you \
                     commit them.",
                    window,
                    cx,
                    |this, cx| {
                        if let WriteState::On(write) = &mut this.write {
                            write.kind = WriteKind::Full;
                        }
                        cx.notify();
                    },
                );
            }
            WriteState::On(write) => {
                write.kind = kind;
                cx.notify();
            }
            WriteState::Off | WriteState::Failed(_) | WriteState::Connecting => {
                self.enter_write_mode(kind, cx)
            }
        }
    }

    /// Opens the tab's own read-write connection.
    fn enter_write_mode(&mut self, kind: WriteKind, cx: &mut Context<Self>) {
        self.write = WriteState::Connecting;
        cx.notify();
        let connecting = self.db.session.reopen(Access::ReadWrite);
        cx.spawn(async move |this, cx| {
            let result = connecting.await;
            this.update(cx, |this, cx| {
                if !matches!(this.write, WriteState::Connecting) {
                    return;
                }
                this.write = match result {
                    Ok(session) => {
                        this.watch_idle(cx);
                        WriteState::On(WriteSession::new(session, kind))
                    }
                    Err(error) => WriteState::Failed(error.to_string()),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Back to read-only; asks first if a transaction is open.
    fn leave_write_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.in_transaction() {
            self.drop_write_session(cx);
            return;
        }
        self.settle_transaction_then(
            "Write mode is turning off. The changes are only kept if you commit them.",
            window,
            cx,
            |this, cx| this.drop_write_session(cx),
        );
    }

    /// Asks to commit or roll back the open transaction, then runs `then`
    /// (unless the user cancels or the commit fails).
    fn settle_transaction_then(
        &mut self,
        detail: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        let answer = window.prompt(
            PromptLevel::Warning,
            "Commit the open transaction?",
            Some(detail),
            &["Commit", "Roll Back", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            let commit = match answer.await {
                Ok(0) => true,
                Ok(1) => false,
                _ => return,
            };
            let Ok(ended) = this.update(cx, |this, cx| this.end_transaction(commit, cx)) else {
                return;
            };
            if ended.await.is_ok() {
                this.update(cx, then).ok();
            }
        })
        .detach();
    }

    fn drop_write_session(&mut self, cx: &mut Context<Self>) {
        // Dropping the session closes its connection.
        self.write = WriteState::Off;
        self.idle_watch = None;
        cx.notify();
    }

    /// Production: stops allowing writes on this connection session.
    pub fn stop_allowing_writes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.db.revoke_writes();
        self.leave_write_mode(window, cx);
    }

    fn commit(&mut self, _: &CommitTransaction, _: &mut Window, cx: &mut Context<Self>) {
        self.end_transaction(true, cx).detach();
    }

    fn rollback(&mut self, _: &RollbackTransaction, _: &mut Window, cx: &mut Context<Self>) {
        self.end_transaction(false, cx).detach();
    }

    /// Commits or rolls back the open transaction, and logs it. Resolves to
    /// an error if the commit failed (the transaction is over either way).
    pub fn end_transaction(
        &mut self,
        commit: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), ()>> {
        self.finish_transaction(commit, None, cx)
    }

    fn finish_transaction(
        &mut self,
        commit: bool,
        note: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), ()>> {
        if self.is_running() {
            self.log(
                if commit { "COMMIT" } else { "ROLLBACK" },
                format!(
                    "Not {}: a run is still going on in this transaction; wait for it \
                     to finish, or cancel it first",
                    if commit { "committed" } else { "rolled back" }
                ),
                true,
                cx,
            );
            cx.notify();
            return Task::ready(Err(()));
        }
        let WriteState::On(write) = &mut self.write else {
            return Task::ready(Ok(()));
        };
        if !write.session.in_transaction() {
            return Task::ready(Ok(()));
        }
        if write.ending {
            return Task::ready(Err(()));
        }
        write.ending = true;
        let session = write.session.clone();
        let (statements, affected) = (write.statements, write.affected);
        cx.spawn(async move |this, cx| {
            let result = if commit {
                session.commit().await
            } else {
                session.rollback().await
            };
            this.update(cx, |this, cx| {
                if let WriteState::On(write) = &mut this.write {
                    write.reset();
                }
                let what = format!(
                    "{} · {} changed",
                    plural(statements, "statement"),
                    plural_rows(affected)
                );
                let (outcome, failed) = match (&result, commit) {
                    (Ok(()), true) => (format!("Committed · {what}"), false),
                    (Ok(()), false) => (
                        format!("Rolled back{} · {what} undone", note.unwrap_or_default()),
                        false,
                    ),
                    (Err(error), _) => (
                        format!(
                            "{} failed: {} · nothing was committed",
                            if commit { "Commit" } else { "Rollback" },
                            describe_error(error.clone())
                        ),
                        true,
                    ),
                };
                let action = if commit {
                    AuditAction::Commit
                } else {
                    AuditAction::Rollback
                };
                this.audit(
                    action,
                    "",
                    &outcome,
                    Some((statements, affected)),
                    failed,
                    cx,
                );
                this.log(
                    if commit { "COMMIT" } else { "ROLLBACK" },
                    outcome,
                    failed,
                    cx,
                );
                // Committed DDL becomes visible to the catalog connection.
                if commit && result.is_ok() {
                    this.load_completion_catalog(cx);
                }
                cx.notify();
            })
            .ok();
            result.map_err(|_| ())
        })
    }

    /// Rolls back a transaction left open with no runs for [`IDLE_ROLLBACK`],
    /// so it does not hold locks forever; refreshes the countdown meanwhile.
    fn watch_idle(&mut self, cx: &mut Context<Self>) {
        self.idle_watch = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let alive = this.update(cx, |this, cx| {
                    let WriteState::On(write) = &this.write else {
                        return;
                    };
                    if !write.session.in_transaction() || write.ending || this.is_running() {
                        return;
                    }
                    let idle = write.last_run.elapsed();
                    if idle >= IDLE_ROLLBACK {
                        this.finish_transaction(false, Some(" after 10 minutes idle"), cx)
                            .detach();
                    } else if idle + IDLE_WARNING >= IDLE_ROLLBACK {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        }));
    }

    /// Sends the results to File SQL as a table (see [`ResultsToFileSql`]).
    fn query_in_file_sql(
        &mut self,
        _: &QueryResultsInFileSql,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_running() {
            return;
        }
        let results = self.table.read(cx).delegate().results().clone();
        if results.columns().is_empty() {
            self.log("FILE SQL", "There are no results to query".into(), true, cx);
            cx.notify();
            return;
        }
        cx.emit(ResultsToFileSql {
            name: self.title.to_string(),
            origin: format!("{} on {}", self.title, self.db.name),
            results,
        });
    }

    /// Asks where to save the results (the extension picks CSV, TSV or JSON)
    /// and writes them off the UI thread.
    fn export_results(&mut self, _: &ExportResults, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_running() {
            return;
        }
        let set = self.table.read(cx).delegate().results().clone();
        if set.columns().is_empty() {
            self.log("EXPORT", "There are no results to export".into(), true, cx);
            cx.notify();
            return;
        }
        // `<project>/.kuery/queries` → `<project>`.
        let directory = self
            .queries_dir
            .ancestors()
            .nth(2)
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.queries_dir.clone());
        let suggested = format!("{}.csv", self.title.to_lowercase().replace(' ', "_"));
        let chosen = cx.prompt_for_new_path(&directory, Some(&suggested));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(mut path))) = chosen.await else {
                return;
            };
            if path.extension().is_none() {
                path.set_extension(Format::Csv.extension());
            }
            let format = Format::from_path(&path);
            let rows = set.rows();
            let started = Instant::now();
            let target = path.clone();
            let written = cx
                .background_spawn(async move {
                    let file = std::fs::File::create(&target)?;
                    let mut out = std::io::BufWriter::new(file);
                    export::write(&set, format, &mut out)?;
                    out.flush()
                })
                .await;
            this.update(cx, |this, cx| {
                let (outcome, failed) = match written {
                    Ok(()) => (
                        format!(
                            "Exported {} as {} to {} · {}",
                            plural_rows(rows as u64),
                            format.extension().to_uppercase(),
                            path.display(),
                            format_duration(started.elapsed())
                        ),
                        false,
                    ),
                    Err(error) => (
                        format!("Could not export to {}: {error}", path.display()),
                        true,
                    ),
                };
                this.log("EXPORT", outcome, failed, cx);
                this.panel_collapsed = false;
                this.panel_tab = PanelTab::Output;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn toggle_results(&mut self, _: &ToggleResults, _: &mut Window, cx: &mut Context<Self>) {
        self.panel_collapsed = !self.panel_collapsed;
        cx.notify();
    }

    /// Clicking a panel tab selects it, and expands a collapsed panel.
    fn select_panel_tab(&mut self, tab: PanelTab, cx: &mut Context<Self>) {
        self.panel_tab = tab;
        self.panel_collapsed = false;
        cx.notify();
    }

    fn on_split_drag(&mut self, event: &DragMoveEvent<SplitDrag>, cx: &mut Context<Self>) {
        let bounds = event.bounds;
        let max = (bounds.size.height - MIN_PANEL_HEIGHT).max(MIN_EDITOR_HEIGHT);
        let height = (event.event.position.y - bounds.top()).clamp(MIN_EDITOR_HEIGHT, max);
        if height != self.editor_height {
            self.editor_height = height;
            cx.notify();
        }
    }

    pub(crate) fn is_running(&self) -> bool {
        matches!(self.run, RunState::Running { .. })
    }

    /// Redraws the tab every [`ELAPSED_REFRESH`] while a query runs.
    fn tick(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(ELAPSED_REFRESH).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.is_running();
        let mac = cfg!(target_os = "macos");
        let mode = match &self.write {
            WriteState::On(write) => Some(write.kind),
            _ => None,
        };
        let writing = mode.is_some();
        let segment = |id: &'static str,
                       icon: AppIcon,
                       label: &'static str,
                       target: Option<WriteKind>,
                       cx: &mut Context<Self>| {
            let tooltip = match target {
                None => "Read-only: statements that write are refused before they reach the server",
                Some(WriteKind::Transactional) => {
                    "Write: changes stay in a transaction until you Commit or Roll Back"
                }
                Some(WriteKind::Full) => {
                    "Full write: each script is kept as soon as it finishes, all of it or \
                     nothing. There is no Roll Back"
                }
            };
            chrome::segment(id, icon, label, mode == target)
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tooltip).build(window, cx)
                })
                .on_click(cx.listener(move |this, _, window, cx| this.set_mode(target, window, cx)))
        };

        h_flex()
            .h(px(46.))
            .px_3()
            .gap(px(6.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(color(theme::HAIRLINE))
            .child(
                chrome::primary_button(
                    "run",
                    IconName::Play,
                    if running { "Running" } else { "Run" },
                    Some(if mac { "⌘↵" } else { "Ctrl+↵" }),
                )
                .on_click(cx.listener(|this, _, window, cx| this.run_query(&RunQuery, window, cx))),
            )
            .child(
                chrome::icon_button(
                    "run-all",
                    AppIcon::RunAll,
                    if mac {
                        "Run All  ⌥⌘↵"
                    } else {
                        "Run All  Ctrl+Alt+↵"
                    },
                    true,
                )
                .on_click(cx.listener(|this, _, window, cx| this.run_all(&RunAll, window, cx))),
            )
            .child(
                chrome::icon_button(
                    "cancel-query",
                    IconName::Square,
                    if mac {
                        "Cancel  ⌘."
                    } else {
                        "Cancel  Ctrl+."
                    },
                    running,
                )
                .when(running, |b| {
                    b.on_click(cx.listener(|this, _, window, cx| {
                        this.cancel_query(&CancelQuery, window, cx)
                    }))
                }),
            )
            .child(chrome::toolbar_divider())
            .child(
                chrome::icon_button(
                    "preview-impact",
                    IconName::Eye,
                    if writing {
                        "Preview Impact"
                    } else {
                        "Preview Impact (needs Write or Full)"
                    },
                    writing && !running,
                )
                .when(writing && !running, |b| {
                    b.on_click(cx.listener(|this, _, window, cx| {
                        this.preview_impact(&PreviewImpact, window, cx)
                    }))
                }),
            )
            .child(
                chrome::icon_button(
                    "explain-plan",
                    AppIcon::Plan,
                    if mac {
                        "Explain Plan  ⌘E · Explain Analyze  ⌥⌘E"
                    } else {
                        "Explain Plan  Ctrl+E · Explain Analyze  Ctrl+Alt+E"
                    },
                    !running,
                )
                .when(!running, |b| {
                    b.on_click(
                        cx.listener(|this, event: &gpui_kit::ClickEvent, window, cx| {
                            // Alt-click measures it.
                            this.explain(event.modifiers().alt, window, cx)
                        }),
                    )
                }),
            )
            .child(
                chrome::icon_button(
                    "format-sql",
                    AppIcon::Format,
                    if mac {
                        "Format SQL  ⌘⇧F"
                    } else {
                        "Format SQL  Ctrl+Shift+F"
                    },
                    true,
                )
                .on_click(
                    cx.listener(|this, _, window, cx| this.format_sql(&FormatSql, window, cx)),
                ),
            )
            .child(
                chrome::icon_button(
                    "save-query",
                    AppIcon::Save,
                    if mac { "Save  ⌘S" } else { "Save  Ctrl+S" },
                    true,
                )
                .on_click(cx.listener(|this, _, window, cx| this.save(&SaveQuery, window, cx))),
            )
            .children(self.save_error.clone().map(|error| {
                div()
                    .min_w_0()
                    .text_size(px(12.))
                    .text_color(color(theme::RED))
                    .truncate()
                    .child(error)
            }))
            .child(div().flex_1())
            .children(self.render_transaction_pill(cx))
            .child(
                h_flex()
                    .id("query-connection")
                    .h(px(30.))
                    .flex_shrink_0()
                    .gap(px(7.))
                    .px(px(9.))
                    .rounded(px(7.))
                    .border_1()
                    .border_color(color(theme::CONTROL_BORDER))
                    .text_size(px(12.5))
                    .child(chrome::dot(self.db.environment.color()))
                    .child(self.db.name.clone())
                    .tooltip({
                        let text: SharedString = format!(
                            "{} · {}",
                            self.db.target,
                            self.db.environment.label().to_lowercase()
                        )
                        .into();
                        move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(text.clone())
                                .build(window, cx)
                        }
                    }),
            )
            .child(
                chrome::segmented()
                    .child(segment("mode-read", AppIcon::Lock, "Read", None, cx))
                    .child(segment(
                        "mode-write",
                        AppIcon::Pencil,
                        "Write",
                        Some(WriteKind::Transactional),
                        cx,
                    ))
                    .child(segment(
                        "mode-full",
                        AppIcon::FullWrite,
                        "Full",
                        Some(WriteKind::Full),
                        cx,
                    )),
            )
    }

    /// The open transaction, in the toolbar: what it holds, Roll Back and Commit.
    fn render_transaction_pill(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let WriteState::On(write) = &self.write else {
            return None;
        };
        if !write.session.in_transaction() {
            return None;
        }
        let busy = self.is_running();
        Some(
            chrome::pill()
                .child(chrome::dot(theme::AMBER))
                .child(div().text_color(color(0xc7c7cc)).child(format!(
                    "{} · {}",
                    plural(write.statements, "statement"),
                    plural_rows(write.affected)
                )))
                .child(
                    chrome::pill_button("rollback", "Roll Back", false).when(!busy, |b| {
                        b.on_click(cx.listener(|this, _, window, cx| {
                            this.rollback(&RollbackTransaction, window, cx)
                        }))
                    }),
                )
                .child(
                    chrome::pill_button("commit", "Commit", true).when(!busy, |b| {
                        b.on_click(cx.listener(|this, _, window, cx| {
                            this.commit(&CommitTransaction, window, cx)
                        }))
                    }),
                ),
        )
    }

    /// Whether the tab is in one of the write modes.
    pub fn is_writing(&self) -> bool {
        matches!(self.write, WriteState::On(_) | WriteState::Connecting)
    }

    /// What the status bar says about this tab's mode: what the mode does
    /// with changes, then what the environment asks before them.
    pub fn mode_status(&self) -> String {
        let hint = write_mode::policy_hint(self.db.environment.write_policy());
        match &self.write {
            WriteState::Off => "Read-only · statements that write are refused".into(),
            WriteState::Connecting => "Opening a write connection…".into(),
            WriteState::Failed(error) => format!("Write mode failed: {error}"),
            WriteState::On(write) => match write.kind {
                WriteKind::Full => {
                    format!(
                        "Full write · each script is kept when it finishes, no Roll Back · {hint}"
                    )
                }
                WriteKind::Transactional => match write.opened {
                    Some(opened) if write.session.in_transaction() => {
                        let open = opened.elapsed().as_secs();
                        format!(
                            "Write · transaction open {}:{:02}, Commit or Roll Back · {hint}",
                            open / 60,
                            open % 60
                        )
                    }
                    _ => format!("Write · changes wait in a transaction for Commit · {hint}"),
                },
            },
        }
    }

    /// The last run's outcome for the status bar, and its tone.
    pub fn run_status(&self, cx: &App) -> (String, u32) {
        self.status(cx)
    }

    /// `Ln 9, Col 16`, 1-based.
    pub fn cursor_status(&self, cx: &App) -> String {
        let position = self.editor.read(cx).cursor_position();
        format!("Ln {}, Col {}", position.line + 1, position.character + 1)
    }

    pub fn toggle_panel(&mut self, cx: &mut Context<Self>) {
        self.panel_collapsed = !self.panel_collapsed;
        cx.notify();
    }

    /// The SQL editor's right-click menu: run, edit, save and mode.
    fn editor_menu(
        &self,
        cx: &mut Context<Self>,
    ) -> impl Fn(NativeMenu, &mut Window, &mut App) -> NativeMenu + 'static {
        let this = cx.weak_entity();
        let editor = self.editor.clone();
        move |menu, _, cx| {
            let Some(tab) = this.upgrade() else {
                return menu;
            };
            let tab = tab.read(cx);
            let running = tab.is_running();
            let mode = match &tab.write {
                WriteState::On(write) => Some(write.kind),
                _ => None,
            };
            let selection = !editor
                .read(cx)
                .selected_text()
                .to_string()
                .trim()
                .is_empty();
            menu.menu(
                if selection {
                    "Run Selection"
                } else {
                    "Run Statement"
                },
                Box::new(RunQuery),
            )
            .menu("Run All", Box::new(RunAll))
            .menu_with_disabled(
                "Preview Impact",
                mode.is_none() || running,
                Box::new(PreviewImpact),
            )
            .menu_with_disabled("Cancel Query", !running, Box::new(CancelQuery))
            .separator()
            .menu("Cut", Box::new(Cut))
            .menu("Copy", Box::new(Copy))
            .menu("Paste", Box::new(Paste))
            .menu("Select All", Box::new(SelectAll))
            .separator()
            .submenu(
                "Ask Agent",
                NativeMenu::new()
                    .menu("Explain", Box::new(AgentExplain))
                    .menu("Optimize", Box::new(AgentOptimize))
                    .menu("Fix", Box::new(AgentFix))
                    .menu("Refactor", Box::new(AgentRefactor)),
            )
            .menu("Format SQL", Box::new(FormatSql))
            .menu("Save Query", Box::new(SaveQuery))
            .menu("Save Query As…", Box::new(SaveQueryAs))
            .menu_with_disabled("Export Results…", running, Box::new(ExportResults))
            .menu_with_disabled(
                "Query Results in File SQL",
                running,
                Box::new(QueryResultsInFileSql),
            )
            .separator()
            .submenu(
                "Mode",
                NativeMenu::new()
                    .menu_with_check("Read-only", mode.is_none(), Box::new(UseReadOnly))
                    .menu_with_check(
                        "Write",
                        mode == Some(WriteKind::Transactional),
                        Box::new(UseWrite),
                    )
                    .menu_with_check(
                        "Full Write",
                        mode == Some(WriteKind::Full),
                        Box::new(UseFullWrite),
                    ),
            )
        }
    }

    /// The run's status, shown next to the panel tabs.
    fn status(&self, cx: &App) -> (String, u32) {
        let loaded = self.table.read(cx).delegate().rows();
        let memory = self.table.read(cx).delegate().memory_size() as f64 / 1_048_576.0;
        match &self.run {
            RunState::Idle => ("Ready".to_string(), theme::TEXT_TERTIARY),
            RunState::Running { started, .. } => (
                format!(
                    "{} rows · {:.1} s · streaming…",
                    thousands(loaded as u64),
                    started.elapsed().as_secs_f32()
                ),
                theme::TEXT_SECONDARY,
            ),
            RunState::Done {
                changed: Some(changed),
                elapsed,
                applied,
                ..
            } => (
                format!(
                    "{} changed · {} · {}",
                    plural_rows(*changed),
                    format_duration(*elapsed),
                    if *applied { "applied" } else { "not committed" }
                ),
                if *applied { theme::GREEN } else { theme::AMBER },
            ),
            RunState::Done {
                rows,
                elapsed,
                first_batch_after,
                changed: None,
                ..
            } => (
                format!(
                    "{} rows · {} · first rows in {} · {:.0} MB",
                    thousands(*rows as u64),
                    format_duration(*elapsed),
                    first_batch_after
                        .map(format_duration)
                        .unwrap_or_else(|| "—".into()),
                    memory
                ),
                theme::TEXT_SECONDARY,
            ),
            RunState::Failed(message) => (message.clone(), theme::RED),
        }
    }

    fn render_panel_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let results = self.table.read(cx).delegate().results();
        let has_results = !results.columns().is_empty();
        let rows = results.rows();
        let mac = cfg!(target_os = "macos");
        let tab = |id: &'static str,
                   icon: AppIcon,
                   label: &'static str,
                   count: Option<String>,
                   tab: PanelTab,
                   cx: &mut Context<Self>| {
            let active = self.panel_tab == tab && !self.panel_collapsed;
            h_flex()
                .id(id)
                .pressable(label)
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
                .on_click(cx.listener(move |this, _, _, cx| this.select_panel_tab(tab, cx)))
        };
        let failure = match &self.run {
            RunState::Failed(message) => Some(message.clone()),
            _ => None,
        };

        h_flex()
            .id("panel-header")
            .h(px(36.))
            .px_2()
            .gap(px(2.))
            .flex_shrink_0()
            .border_t_1()
            .border_b_1()
            .border_color(color(theme::HAIRLINE))
            .text_size(px(12.5))
            .child(tab(
                "panel-results",
                AppIcon::Table,
                "Results",
                has_results.then(|| thousands(rows as u64)),
                PanelTab::Results,
                cx,
            ))
            .when(has_results && !self.is_running(), |row| {
                row.child(crate::profile_view::visualize_button())
            })
            .child(tab(
                "panel-plan",
                AppIcon::Plan,
                "Plan",
                None,
                PanelTab::Plan,
                cx,
            ))
            .child(tab(
                "panel-output",
                AppIcon::History,
                "Output",
                (!self.output.is_empty()).then(|| self.output.len().to_string()),
                PanelTab::Output,
                cx,
            ))
            .child(
                // Failures stay in sight here; everything else is in the status bar.
                div()
                    .flex_1()
                    .min_w_0()
                    .pl_2()
                    .text_size(px(12.))
                    .text_color(color(theme::RED))
                    .truncate()
                    .children(failure),
            )
            .when(matches!(self.run, RunState::Failed(_)), |row| {
                row.child(
                    chrome::pill_button("ask-error", "Ask about error", true)
                        .on_click(cx.listener(|this, _, _, cx| this.ask_error(cx))),
                )
            })
            .when(
                self.panel_tab == PanelTab::Plan && self.agent_plan(cx).is_some(),
                |row| {
                    row.child(
                        chrome::pill_button("ask-plan", "Analyze plan", true)
                            .on_click(cx.listener(|this, _, _, cx| this.ask_plan(cx))),
                    )
                },
            )
            .when(self.connection_lost, |row| {
                row.child(
                    chrome::pill_button("reconnect-query", "Reconnect", true).on_click(
                        cx.listener(|this, _, _, cx| {
                            cx.emit(ReconnectConnection(this.db.name.clone()));
                        }),
                    ),
                )
            })
            .child(
                chrome::icon_button(
                    "copy-results",
                    IconName::Copy,
                    "Copy Results",
                    has_results && !self.is_running(),
                )
                .when(has_results && !self.is_running(), |b| {
                    b.on_click(cx.listener(|this, _, _, cx| this.copy_results(cx)))
                }),
            )
            .child(
                chrome::icon_button(
                    "export-results",
                    AppIcon::Download,
                    if mac {
                        "Export Results…  ⌘⇧E"
                    } else {
                        "Export Results…  Ctrl+Shift+E"
                    },
                    has_results && !self.is_running(),
                )
                .when(has_results && !self.is_running(), |b| {
                    b.on_click(cx.listener(|this, _, window, cx| {
                        this.export_results(&ExportResults, window, cx)
                    }))
                }),
            )
            .child(
                chrome::icon_button(
                    "results-file-sql",
                    AppIcon::Code,
                    "Query Results in File SQL",
                    has_results && !self.is_running(),
                )
                .when(has_results && !self.is_running(), |b| {
                    b.on_click(cx.listener(|this, _, window, cx| {
                        this.query_in_file_sql(&QueryResultsInFileSql, window, cx)
                    }))
                }),
            )
            .child(
                chrome::icon_button(
                    "toggle-results",
                    if self.panel_collapsed {
                        IconName::ChevronUp
                    } else {
                        IconName::ChevronDown
                    },
                    format!(
                        "{} Panel  {}",
                        if self.panel_collapsed { "Show" } else { "Hide" },
                        if mac { "⌘J" } else { "Ctrl+J" }
                    ),
                    true,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_results(&ToggleResults, window, cx)
                })),
            )
            // Double-clicking the strip collapses or expands the panel.
            .on_click(
                cx.listener(|this, event: &gpui_kit::ClickEvent, window, cx| {
                    if event.click_count() == 2 {
                        this.toggle_results(&ToggleResults, window, cx);
                    }
                }),
            )
    }

    /// Profiles the results, unless already done or a query is still
    /// running.
    pub(crate) fn compute_profile(&mut self, cx: &mut Context<Self>) {
        if !self.profile.read(cx).is_stale() || self.is_running() {
            return;
        }
        let set = self.table.read(cx).delegate().results().clone();
        if set.columns().is_empty() {
            return;
        }
        self.profile.update(cx, |profile, cx| profile.load(set, cx));
    }

    /// Copies all the results to the clipboard as tab-separated text.
    fn copy_results(&mut self, cx: &mut Context<Self>) {
        let set = self.table.read(cx).delegate().results().clone();
        let mut out = Vec::new();
        if export::write(&set, Format::Tsv, &mut out).is_ok() {
            let text = String::from_utf8_lossy(&out).into_owned();
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
            self.log(
                "COPY",
                format!("Copied {} to the clipboard", plural_rows(set.rows() as u64)),
                false,
                cx,
            );
        }
    }

    fn render_output(&self, mono: SharedString) -> impl IntoElement {
        let mut list = v_flex();
        for entry in self.output.iter().rev() {
            list = list.child(
                v_flex()
                    .px_4()
                    .py_2()
                    .gap_1()
                    .border_b_1()
                    .border_color(color(theme::HAIRLINE))
                    .child(
                        h_flex()
                            .gap_2()
                            .text_size(px(11.5))
                            .child(
                                div()
                                    .text_color(color(theme::TEXT_TERTIARY))
                                    .child(format!("#{} · {}", entry.run, entry.connection)),
                            )
                            .child(
                                div()
                                    .text_color(color(if entry.failed {
                                        theme::RED
                                    } else {
                                        theme::GREEN
                                    }))
                                    .child(entry.outcome.clone()),
                            ),
                    )
                    .child(
                        div()
                            .font_family(mono.clone())
                            .text_size(px(11.5))
                            .text_color(color(theme::TEXT_SECONDARY))
                            .line_clamp(4)
                            .child(entry.sql.trim().to_string()),
                    ),
            );
        }
        if self.output.is_empty() {
            list = list.child(
                div()
                    .p_4()
                    .text_color(color(theme::TEXT_TERTIARY))
                    .child("Each run is logged here: its SQL, rows and time, or the error."),
            );
        }
        div()
            .id("query-output")
            .size_full()
            .overflow_y_scroll()
            .child(list)
    }
}

pub fn describe_error(error: QueryError) -> String {
    match error {
        QueryError::Database { code, message } if code.is_empty() => message,
        QueryError::Database { code, message } => format!("{message} [{code}]"),
        other => other.to_string(),
    }
}

impl EventEmitter<QueryRan> for QueryTab {}
impl EventEmitter<QuerySaved> for QueryTab {}
impl EventEmitter<ReconnectConnection> for QueryTab {}
impl EventEmitter<ResultsToFileSql> for QueryTab {}

impl Focusable for QueryTab {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for QueryTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let collapsed = self.panel_collapsed;
        let mono = cx.theme().mono_font_family.clone();

        v_flex()
            .size_full()
            .key_context("QueryTab")
            .pane(&self.focus_handle)
            .on_action(cx.listener(Self::agent_explain))
            .on_action(cx.listener(Self::agent_optimize))
            .on_action(cx.listener(Self::agent_fix))
            .on_action(cx.listener(Self::agent_refactor))
            .on_action(cx.listener(Self::run_query))
            .on_action(cx.listener(Self::cancel_query))
            .on_action(cx.listener(Self::save))
            .on_action(cx.listener(Self::save_as))
            .on_action(cx.listener(Self::toggle_results))
            .on_action(cx.listener(Self::use_read_only))
            .on_action(cx.listener(Self::use_write))
            .on_action(cx.listener(Self::use_full_write))
            .on_action(cx.listener(Self::export_results))
            .on_action(cx.listener(Self::query_in_file_sql))
            .on_action(cx.listener(Self::preview_impact))
            .on_action(cx.listener(Self::run_all))
            .on_action(cx.listener(Self::format_sql))
            .on_action(cx.listener(Self::commit))
            .on_action(cx.listener(Self::explain_query))
            .on_action(cx.listener(Self::explain_analyze))
            .on_action(cx.listener(Self::rollback))
            .child(self.render_toolbar(cx))
            .child(
                v_flex()
                    .id("query-split")
                    .flex_1()
                    .min_h_0()
                    .on_drag_move(cx.listener(|this, event, _, cx| this.on_split_drag(event, cx)))
                    .child(
                        div()
                            .when(collapsed, |editor| editor.flex_1().min_h_0())
                            .when(!collapsed, |editor| {
                                editor.h(self.editor_height).flex_shrink_0()
                            })
                            .child(
                                Editor::new(&self.editor)
                                    .h_full()
                                    .bordered(false)
                                    .context_menu(self.editor_menu(cx)),
                            ),
                    )
                    .when(!collapsed, |split| {
                        split.child(
                            // A thin band above the panel, easy to grab.
                            div()
                                .id("query-divider")
                                .h(px(5.))
                                .w_full()
                                .flex_shrink_0()
                                .cursor(CursorStyle::ResizeRow)
                                .hover(|s| s.bg(color(theme::ACCENT).opacity(0.45)))
                                .on_drag(SplitDrag, |_, _, _, cx| cx.new(|_| SplitDrag))
                                .on_click(cx.listener(
                                    |this, event: &gpui_kit::ClickEvent, _, cx| {
                                        // Double-click puts the divider back where it started.
                                        if event.click_count() == 2 {
                                            this.editor_height = DEFAULT_EDITOR_HEIGHT;
                                            cx.notify();
                                        }
                                    },
                                )),
                        )
                    })
                    .child(self.render_panel_header(cx))
                    .when(!collapsed, |split| {
                        split.child(div().flex_1().min_h_0().child(match self.panel_tab {
                            PanelTab::Results => self.results.clone().into_any_element(),
                            PanelTab::Output => self.render_output(mono).into_any_element(),
                            PanelTab::Plan => self.plan.clone().into_any_element(),
                        }))
                    }),
            )
    }
}

/// Whether `sql` creates, alters or drops something completion lists.
fn changes_schema(dialect: &kuery_core::sql::Dialect, sql: &str) -> bool {
    analysis::analyze_in(dialect, sql).is_ok_and(|analysis| {
        analysis
            .statements
            .iter()
            .any(|statement| statement.kind == StatementKind::Schema)
    })
}

fn plural(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{} {noun}s", thousands(count as u64))
    }
}

fn plural_rows(count: u64) -> String {
    if count == 1 {
        "1 row".into()
    } else {
        format!("{} rows", thousands(count))
    }
}

/// `reports/monthly_sales.sql` → `monthly_sales`.
fn file_title(path: &Path) -> SharedString {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Query".into())
        .into()
}
