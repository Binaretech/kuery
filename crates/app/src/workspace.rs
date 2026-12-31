//! Project window: custom title bar, the sidebar on the left, and query
//! and table tabs. Query and table tabs belong to the connection
//! they were opened on.

mod agent;

pub(crate) use agent::AgentSessions;

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::{HandleEdge, resize_handle};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::resizable::resize_handle_appearance;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, TitleBar, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Axis, Context, DragMoveEvent, Empty, Entity, EntityId,
    FocusHandle, Focusable, FontWeight, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, ParentElement as _, Pixels, PromptLevel, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, Window, div, px,
};
use kuery_core::catalog::{TableInfo, TableRef};
use kuery_core::document::catalog::ContainerKind;
use kuery_core::document::value::CollectionRef;

use crate::activity_tab::{ActivityEvent, ActivitySource, ActivityTab};
use crate::agent_panel::AgentPanel;
use crate::agent_queries::AgentQueries;
use crate::agent_queries_tab::{AgentQueriesEvent, AgentQueriesTab};
use crate::assets::AppIcon;
use crate::audit::OpenAuditLog;
use crate::chrome::{self, Pane as _, Pressable as _};
use crate::collection_tab::CollectionTab;
use crate::commands::{
    ClearRecentProjects, CloseTab, FindInSidebar, NewConnection, NewDashboard, NewQuery,
    OpenCommandPalette, OpenDataFile, OpenKeymapFile, OpenProject, OpenSchemaDiagram,
    ShowAgentQueries, ShowServerActivity, ToggleAgentChat, ToggleSidebar,
};
use crate::connection::{
    ConnMeta, Db, DocDb, Environment, ReconnectConnection, RedisDb, WriteKind, status_tone,
};
use crate::connection_editor::ConnectionEditor;
use crate::context_menus::{copy, item, reveal};
use crate::data_file_tabs::DataFileTabs;
use crate::diagram_tab::{DiagramEvent, DiagramTab};
use crate::document_console::{DocumentConsole, OpenNative};
use crate::explorer::{Explorer, ExplorerEvent, Mode as ExplorerMode};
use crate::file_query_tab::{self, FileQueryTab, Source};
use crate::file_tab::FileTab;
use crate::menus::CloseWindow;
use crate::palette::{CommandPalette, PaletteEvent};
use crate::profile_view::{Board, OpenQuery, ProfilePanel, ProjectQueries, Studio};
use crate::project::{ProjectModel, query_connection};
use crate::query_tab::{self, QueryRan, QuerySaved, QueryTab, ResultsToFileSql};
use crate::recent::{self, RecentProject};
use crate::redis_console::ConsoleTab;
use crate::redis_key_tab::KeyTab;
use crate::session::{self, TabState, WorkspaceState};
use crate::settings;
use crate::table_tab::{TableTab, TableView};
use crate::theme::{self, color};

pub(crate) enum Tab {
    Query(Entity<QueryTab>),
    Table(Entity<TableTab>),
    RedisKey(Entity<KeyTab>),
    RedisConsole(Entity<ConsoleTab>),
    Collection(Entity<CollectionTab>),
    DocumentConsole(Entity<DocumentConsole>),
    Diagram(Entity<DiagramTab>),
    Activity(Entity<ActivityTab>),
    AgentQueries(Entity<AgentQueriesTab>),
    File(Entity<FileTab>),
    Studio(Entity<Studio>),
    FileQuery(Entity<FileQueryTab>),
}

impl Tab {
    fn id(&self) -> EntityId {
        match self {
            Tab::Query(query) => query.entity_id(),
            Tab::Table(table) => table.entity_id(),
            Tab::RedisKey(key) => key.entity_id(),
            Tab::RedisConsole(console) => console.entity_id(),
            Tab::Collection(collection) => collection.entity_id(),
            Tab::DocumentConsole(console) => console.entity_id(),
            Tab::Diagram(diagram) => diagram.entity_id(),
            Tab::Activity(activity) => activity.entity_id(),
            Tab::AgentQueries(queries) => queries.entity_id(),
            Tab::File(file) => file.entity_id(),
            Tab::FileQuery(query) => query.entity_id(),
            Tab::Studio(studio) => studio.entity_id(),
        }
    }

    fn title(&self, cx: &App) -> SharedString {
        match self {
            Tab::Query(query) => query.read(cx).title(),
            Tab::Table(table) => table.read(cx).info().table.name.clone().into(),
            Tab::RedisKey(key) => key.read(cx).key().to_string().into(),
            Tab::RedisConsole(console) => console.read(cx).title(),
            Tab::DocumentConsole(console) => console.read(cx).title(),
            Tab::Collection(collection) => collection.read(cx).title(),
            Tab::Diagram(diagram) => diagram.read(cx).title(),
            Tab::Activity(activity) => activity.read(cx).title(),
            Tab::AgentQueries(_) => "Agent Queries".into(),
            Tab::File(file) => file.read(cx).title(),
            Tab::Studio(studio) => studio.read(cx).title(),
            Tab::FileQuery(query) => query.read(cx).title(),
        }
    }

    /// What the chrome shows about the tab's connection, whichever its
    /// family. File tabs have none.
    fn connection(&self, cx: &App) -> Option<ConnMeta> {
        match self {
            Tab::Query(query) => Some(query.read(cx).db().meta()),
            Tab::Table(table) => Some(table.read(cx).db().meta()),
            Tab::Diagram(diagram) => Some(diagram.read(cx).db().meta()),
            Tab::Activity(activity) => Some(activity.read(cx).source().meta()),
            Tab::RedisKey(key) => Some(key.read(cx).db().meta()),
            Tab::RedisConsole(console) => Some(console.read(cx).db().meta()),
            Tab::Collection(collection) => Some(collection.read(cx).db().meta()),
            Tab::DocumentConsole(console) => Some(console.read(cx).db().meta()),
            Tab::AgentQueries(_) | Tab::File(_) | Tab::FileQuery(_) | Tab::Studio(_) => None,
        }
    }

    /// Whether closing it needs a question first (unsaved SQL, an open
    /// transaction, pending row changes).
    fn needs_attention(&self, cx: &App) -> bool {
        match self {
            Tab::Query(query) => query.read(cx).is_dirty() || query.read(cx).in_transaction(),
            Tab::Table(table) => table.read(cx).has_pending(),
            Tab::RedisKey(key) => key.read(cx).has_pending(),
            Tab::Collection(collection) => collection.read(cx).has_pending(),
            Tab::RedisConsole(_)
            | Tab::DocumentConsole(_)
            | Tab::Diagram(_)
            | Tab::Activity(_)
            | Tab::AgentQueries(_)
            | Tab::File(_)
            | Tab::FileQuery(_) => false,
            Tab::Studio(studio) => studio.read(cx).is_dirty(),
        }
    }

    /// Whether restarting to update loses work: the SQL comes back, but
    /// open transactions and staged row changes do not.
    fn loses_work_on_restart(&self, cx: &App) -> bool {
        match self {
            Tab::Query(query) => query.read(cx).in_transaction(),
            Tab::Table(table) => table.read(cx).has_pending(),
            Tab::RedisKey(key) => key.read(cx).has_pending(),
            Tab::Collection(collection) => collection.read(cx).has_pending(),
            Tab::RedisConsole(_)
            | Tab::DocumentConsole(_)
            | Tab::Diagram(_)
            | Tab::Activity(_)
            | Tab::AgentQueries(_)
            | Tab::File(_)
            | Tab::FileQuery(_)
            | Tab::Studio(_) => false,
        }
    }

    /// What reopens the tab after a restart. Query files is not kept: it
    /// needs its files' previews first.
    fn session(&self, cx: &App) -> Option<TabState> {
        Some(match self {
            Tab::Query(query) => {
                let query = query.read(cx);
                TabState::Query {
                    connection: query.db().name.to_string(),
                    title: query.title().to_string(),
                    file: query.file().map(PathBuf::from),
                    text: query.text(cx),
                    saved: query.saved_text().to_string(),
                }
            }
            Tab::Table(table) => {
                let table = table.read(cx);
                let info = table.info();
                TabState::Table {
                    connection: table.db().name.to_string(),
                    schema: info.table.schema.clone(),
                    name: info.table.name.clone(),
                    table_kind: info.kind.into(),
                    view: table.view().into(),
                }
            }
            Tab::Diagram(diagram) => {
                let diagram = diagram.read(cx);
                TabState::Diagram {
                    connection: diagram.db().name.to_string(),
                    schema: diagram.schema().to_string(),
                }
            }
            Tab::Activity(activity) => TabState::Activity {
                connection: activity.read(cx).source().name().to_string(),
            },
            Tab::RedisKey(key) => {
                let key = key.read(cx);
                TabState::RedisKey {
                    connection: key.db().name.to_string(),
                    database: key.database(),
                    key: key.key().to_string(),
                }
            }
            Tab::RedisConsole(console) => {
                let console = console.read(cx);
                TabState::RedisConsole {
                    connection: console.db().name.to_string(),
                    database: console.database(),
                    text: console.text(cx),
                }
            }
            Tab::File(file) => TabState::File {
                path: file.read(cx).path().to_path_buf(),
            },
            Tab::Collection(collection) => {
                let collection = collection.read(cx);
                let (filter, projection, sort) = collection.bar(cx);
                TabState::Collection {
                    connection: collection.db().name.to_string(),
                    path: collection.collection().path.clone(),
                    kind: collection.kind().into(),
                    filter,
                    projection,
                    sort,
                }
            }
            Tab::DocumentConsole(console) => {
                let console = console.read(cx);
                TabState::DocumentConsole {
                    connection: console.db().name.to_string(),
                    path: console.path().to_vec(),
                    text: console.text(cx),
                    language: console.frontend_name().unwrap_or_default().to_string(),
                    view: console.chosen_view(),
                }
            }
            Tab::Studio(studio) => {
                let (path, text, saved) = studio.read(cx).board_state()?;
                TabState::Dashboard { path, text, saved }
            }
            Tab::AgentQueries(_) | Tab::FileQuery(_) => return None,
        })
    }

    /// The SQL connection of a SQL tab.
    fn db(&self, cx: &App) -> Option<Db> {
        match self {
            Tab::Query(query) => Some(query.read(cx).db().clone()),
            Tab::Table(table) => Some(table.read(cx).db().clone()),
            Tab::Diagram(diagram) => Some(diagram.read(cx).db().clone()),
            Tab::Activity(activity) => match activity.read(cx).source() {
                ActivitySource::Sql(db) => Some(db.clone()),
                ActivitySource::Document(_) => None,
            },
            Tab::RedisKey(_)
            | Tab::RedisConsole(_)
            | Tab::Collection(_)
            | Tab::DocumentConsole(_)
            | Tab::AgentQueries(_)
            | Tab::File(_)
            | Tab::FileQuery(_)
            | Tab::Studio(_) => None,
        }
    }

    /// Gives the tab keyboard focus, so its own shortcuts (run query, reload
    /// table…) apply right away.
    fn focus(&self, window: &mut Window, cx: &mut App) {
        match self {
            Tab::Query(query) => query.update(cx, |query, cx| query.focus_editor(window, cx)),
            Tab::Table(table) => {
                let handle = table.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
            Tab::RedisKey(key) => {
                let handle = key.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
            Tab::RedisConsole(console) => {
                console.update(cx, |console, cx| console.focus_editor(window, cx))
            }
            Tab::Collection(collection) => {
                let handle = collection.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
            Tab::DocumentConsole(console) => {
                console.update(cx, |console, cx| console.focus_editor(window, cx))
            }
            Tab::Diagram(diagram) => {
                let handle = diagram.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
            Tab::Activity(activity) => {
                let handle = activity.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
            Tab::AgentQueries(queries) => window.focus(&queries.read(cx).focus_handle(cx), cx),
            Tab::File(file) => window.focus(&file.read(cx).focus_handle(cx), cx),
            Tab::Studio(studio) => window.focus(&studio.read(cx).focus_handle(cx), cx),
            Tab::FileQuery(query) => window.focus(&query.read(cx).focus_handle(cx), cx),
        }
    }
}

/// How long the sidebar's width has to stay put before it is saved.
const SIDEBAR_SAVE_DELAY: Duration = Duration::from_millis(400);

/// What the sidebar's right edge carries while it is dragged.
#[derive(Clone)]
struct SidebarResize;

impl Render for SidebarResize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

pub struct WorkspaceView {
    model: Entity<ProjectModel>,
    explorer: Entity<Explorer>,
    /// Saved queries waiting for their connection to open: (connection, file).
    waiting_for_connection: Vec<(String, PathBuf)>,
    /// Tabs from before a restart waiting for their connection to open,
    /// with their place among the saved tabs.
    restoring: Vec<(usize, TabState)>,
    /// The saved place of each tab restored so far, so the ones still coming
    /// back go where they were.
    restored_places: HashMap<EntityId, usize>,
    /// The saved place of the tab that was active, until it is back.
    restore_active: Option<usize>,
    /// The window reopened tabs from before a restart, so connecting does
    /// not add a starter tab.
    restored_session: bool,
    tabs: Vec<Tab>,
    active: usize,
    queries_opened: usize,
    sidebar_visible: bool,
    agent: Option<Entity<AgentPanel>>,
    agent_visible: bool,
    agent_queries: Entity<AgentQueries>,
    /// The tabs the agent opened. Query tabs come with the SQL it left there:
    /// once the text is another, the user has changed it.
    agent_tabs: HashMap<EntityId, Option<String>>,
    /// The tab the agent last used in the answer it is working on.
    agent_tab: Option<EntityId>,
    /// Kept while the sidebar is hidden, so showing it again restores it.
    sidebar_width: Pixels,
    /// The pending save of the width; a new width replaces it, so a drag is
    /// written once it pauses rather than on every pixel.
    sidebar_width_save: Option<Task<()>>,
    palette: Option<Entity<CommandPalette>>,
    /// What had focus before the palette opened, so commands run there.
    focus_before_palette: Option<FocusHandle>,
    focus_handle: FocusHandle,
}

impl WorkspaceView {
    pub fn new(model: Entity<ProjectModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe_in(&model, window, |_, model, window, cx| {
            window.set_window_title(&model.read(cx).project.name);
            cx.notify();
        })
        .detach();
        let explorer = cx.new(|cx| Explorer::new(model.clone(), window, cx));
        let agent_queries = cx.new(|_| AgentQueries::default());
        // For the status bar's counter.
        cx.observe(&agent_queries, |_, _, cx| cx.notify()).detach();
        cx.observe(&explorer, |this, _, cx| {
            if let Some(panel) = &this.agent {
                panel
                    .read(cx)
                    .connections_changed(&this.agent_databases(cx));
            }
        })
        .detach();
        cx.subscribe_in(
            &explorer,
            window,
            |this, _, event: &ExplorerEvent, window, cx| match event {
                ExplorerEvent::Connected(db) => {
                    this.replace_sql_db(db, cx);
                    this.restore_sql_tabs(db, window, cx);
                    let waiting: Vec<PathBuf> = this
                        .waiting_for_connection
                        .iter()
                        .filter(|(name, _)| *name == db.name.as_ref())
                        .map(|(_, path)| path.clone())
                        .collect();
                    this.waiting_for_connection
                        .retain(|(name, _)| *name != db.name.as_ref());
                    for path in waiting {
                        this.open_saved_query(path, window, cx);
                    }
                    // The first connection to open gets a query tab to start with.
                    if this.tabs.is_empty() && !this.restored_session {
                        this.open_query(
                            db.clone(),
                            None,
                            Some(query_tab::EXAMPLE_SQL.to_string()),
                            None,
                            window,
                            cx,
                        );
                    }
                    cx.notify();
                }
                ExplorerEvent::OpenSavedQuery(path) => {
                    this.open_saved_query(path.clone(), window, cx)
                }
                ExplorerEvent::OpenDashboard(path) => this.open_dashboard(path.clone(), window, cx),
                ExplorerEvent::NewDashboard => this.new_dashboard(&NewDashboard, window, cx),
                ExplorerEvent::NewQuery(db) => {
                    this.open_query(db.clone(), None, None, None, window, cx)
                }
                ExplorerEvent::NewConnection => this.open_connection_editor(None, window, cx),
                ExplorerEvent::EditConnection(id) => {
                    this.open_connection_editor(Some(id.clone()), window, cx)
                }
                ExplorerEvent::AgentTable { db, table } => {
                    let panel = this.show_agent(window, cx);
                    panel.update(cx, |panel, cx| panel.table_draft(db, table, window, cx));
                }
                ExplorerEvent::OpenTable { db, info, view } => {
                    this.open_table(db.clone(), info.clone(), *view, window, cx)
                }
                ExplorerEvent::OpenQuery { db, title, sql } => this.open_query(
                    db.clone(),
                    Some(title.clone()),
                    Some(sql.clone()),
                    None,
                    window,
                    cx,
                ),
                ExplorerEvent::OpenActivity(db) => this.open_activity(db.clone(), window, cx),
                ExplorerEvent::OpenDiagram { db, schema } => {
                    this.open_diagram(db.clone(), schema.clone(), window, cx)
                }
                ExplorerEvent::RedisConnected(db) => {
                    this.replace_redis_db(db, cx);
                    this.restore_redis_tabs(db, window, cx);
                    // The first connection to open gets a console to start with.
                    if this.tabs.is_empty() && !this.restored_session {
                        this.open_redis_console(db.clone(), db.session.default_db(), window, cx);
                    }
                    cx.notify();
                }
                ExplorerEvent::OpenRedisKey { db, database, key } => {
                    this.open_redis_key(db.clone(), *database, key.clone(), window, cx)
                }
                ExplorerEvent::OpenRedisConsole { db, database } => {
                    this.open_redis_console(db.clone(), *database, window, cx)
                }
                ExplorerEvent::DocumentConnected(db) => {
                    this.replace_doc_db(db, cx);
                    this.restore_document_tabs(db, window, cx);
                    // The first connection to open gets a console to start with.
                    if this.tabs.is_empty() && !this.restored_session {
                        this.open_document_console(db.clone(), db.home.clone(), window, cx);
                    }
                    cx.notify();
                }
                ExplorerEvent::OpenDocumentConsole { db, path } => {
                    this.open_document_console(db.clone(), path.clone(), window, cx);
                }
                ExplorerEvent::OpenDocumentHistory {
                    db,
                    language,
                    path,
                    text,
                } => {
                    // Where its run started, else the connection's own.
                    let path = path.clone().unwrap_or_else(|| db.home.clone());
                    let console = this.open_document_console(db.clone(), path, window, cx);
                    console.update(cx, |console, cx| {
                        console.set_language_named(language.as_deref().unwrap_or(""), window, cx);
                        console.set_text(text.clone(), window, cx);
                    });
                }
                ExplorerEvent::OpenCollection {
                    db,
                    collection,
                    kind,
                } => this.open_collection(db.clone(), collection.clone(), *kind, window, cx),
            },
        )
        .detach();

        // The window's close button goes through the same check as Close Window.
        let this = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let Some(view) = this.upgrade() else {
                return true;
            };
            if !view.read(cx).has_unsaved_changes(cx) {
                view.update(cx, |view, _| view.flush_sidebar_width());
                return true;
            }
            window.defer(cx, move |window, cx| {
                view.update(cx, |view, cx| view.request_close_window(window, cx));
            });
            false
        });

        // Quitting drops the windows with any save still pending.
        cx.on_app_quit(|this, cx| {
            this.flush_sidebar_width();
            let stopping = this
                .agent
                .as_ref()
                .is_some_and(|panel| panel.read(cx).quit());
            let timer = cx.background_executor().timer(Duration::from_millis(80));
            async move {
                // The time to tell the server to stop the agent's query.
                if stopping {
                    timer.await;
                }
            }
        })
        .detach();

        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        Self {
            model,
            explorer,
            waiting_for_connection: Vec::new(),
            restoring: Vec::new(),
            restored_places: HashMap::new(),
            restore_active: None,
            restored_session: false,
            tabs: Vec::new(),
            active: 0,
            queries_opened: 0,
            sidebar_visible: true,
            agent: None,
            agent_visible: false,
            agent_queries,
            agent_tabs: HashMap::new(),
            agent_tab: None,
            sidebar_width: px(settings::sidebar_width()),
            sidebar_width_save: None,
            palette: None,
            focus_before_palette: None,
            focus_handle,
        }
    }

    /// Whether closing the window now would lose work: a query with unsaved
    /// edits or an open transaction, or a table or collection with staged
    /// changes.
    pub fn has_unsaved_changes(&self, cx: &App) -> bool {
        self.tabs.iter().any(|tab| tab.needs_attention(cx))
    }

    /// Whether restarting to update now would lose work: an open
    /// transaction or staged row changes. Unsaved SQL comes back.
    pub fn loses_work_on_restart(&self, cx: &App) -> bool {
        self.tabs.iter().any(|tab| tab.loses_work_on_restart(cx))
    }

    /// What reopens this window's tabs after a restart.
    pub fn session(&self, cx: &App) -> WorkspaceState {
        let open = self
            .tabs
            .iter()
            .map(|tab| {
                (
                    self.restored_places.get(&tab.id()).copied(),
                    tab.session(cx),
                )
            })
            .collect();
        let (tabs, active) = session::tabs_to_save(
            open,
            self.active,
            self.restoring.clone(),
            self.restore_active,
        );
        let explorer = self.explorer.read(cx);
        WorkspaceState {
            connections: explorer.open_connections(),
            active,
            tabs,
            queries_opened: self.queries_opened,
            sidebar_visible: self.sidebar_visible,
            sidebar: explorer.mode().into(),
            expanded: explorer.expanded(),
        }
    }

    /// Reopens what [`Self::session`] saved before a restart. Data files
    /// open right away; the other tabs once their connection, opened again
    /// here, is ready. A tab whose connection fails or is gone stays closed.
    pub fn restore(&mut self, state: WorkspaceState, window: &mut Window, cx: &mut Context<Self>) {
        self.restored_session = true;
        self.sidebar_visible = state.sidebar_visible;
        self.queries_opened = state.queries_opened;
        self.restore_active = Some(state.active);
        self.explorer.update(cx, |explorer, cx| {
            explorer.set_mode(state.sidebar.into(), cx);
            explorer.set_expanded(state.expanded, cx);
        });
        let mut connections = state.connections;
        for (place, tab) in state.tabs.into_iter().enumerate() {
            match tab {
                TabState::File { path } => self.restore_data_file(place, path, window, cx),
                TabState::Dashboard { path, text, saved } => {
                    match Board::restored(path, &text, saved) {
                        Ok(board) => {
                            let tab = self.new_dashboard_tab(board, false, window, cx);
                            self.insert_restored(place, tab, window, cx);
                        }
                        Err(error) => eprintln!("kuery: could not reopen a dashboard: {error}"),
                    }
                }
                tab => {
                    if let Some(name) = tab.connection()
                        && !connections.iter().any(|open| open == name)
                    {
                        connections.push(name.to_string());
                    }
                    self.restoring.push((place, tab));
                }
            }
        }
        for name in connections {
            let exists = self
                .explorer
                .update(cx, |explorer, cx| explorer.ensure_connected(&name, cx));
            if !exists {
                self.restoring
                    .retain(|(_, tab)| tab.connection() != Some(name.as_str()));
            }
        }
        cx.notify();
    }

    fn restore_data_file(
        &mut self,
        place: usize,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let shown = path.clone();
            let source = cx
                .background_spawn(async move { crate::file_tab::load_source(path) })
                .await;
            this.update_in(cx, |this, window, cx| match source {
                Ok(source) => {
                    let tab = this.new_file_tab(source, window, cx);
                    this.insert_restored(place, tab, window, cx);
                }
                // Moved or deleted since: nothing to reopen.
                Err(error) => eprintln!("kuery: could not reopen {}: {error}", shown.display()),
            })
            .ok();
        })
        .detach();
    }

    /// Reopens the waiting tabs of a SQL connection that just opened.
    fn restore_sql_tabs(&mut self, db: &Db, window: &mut Window, cx: &mut Context<Self>) {
        for (place, state) in self.take_restoring(&db.name) {
            let tab = match state {
                TabState::Query {
                    title,
                    file,
                    text,
                    saved,
                    ..
                } => {
                    let tab = self.new_query_tab(
                        db.clone(),
                        Some(title.into()),
                        Some(text),
                        file,
                        window,
                        cx,
                    );
                    if let Tab::Query(query) = &tab {
                        query.update(cx, |query, cx| query.restore_saved_text(saved, cx));
                    }
                    tab
                }
                TabState::Table {
                    schema,
                    name,
                    table_kind,
                    view,
                    ..
                } => {
                    let info = TableInfo {
                        table: TableRef::new(schema, name),
                        kind: table_kind.into(),
                        estimated_rows: None,
                        comment: None,
                    };
                    self.new_table_tab(db.clone(), info, view.into(), window, cx)
                }
                TabState::Diagram { schema, .. } => {
                    self.new_diagram_tab(db.clone(), schema, window, cx)
                }
                TabState::Activity { .. } => {
                    self.new_activity_tab(ActivitySource::Sql(db.clone()), window, cx)
                }
                TabState::RedisKey { .. }
                | TabState::RedisConsole { .. }
                | TabState::Collection { .. }
                | TabState::DocumentConsole { .. }
                | TabState::File { .. }
                | TabState::Dashboard { .. } => {
                    continue;
                }
            };
            self.insert_restored(place, tab, window, cx);
        }
    }

    /// Reopens the waiting tabs of a Redis connection that just opened.
    fn restore_redis_tabs(&mut self, db: &RedisDb, window: &mut Window, cx: &mut Context<Self>) {
        for (place, state) in self.take_restoring(&db.name) {
            let tab = match state {
                TabState::RedisKey { database, key, .. } => {
                    self.new_redis_key_tab(db.clone(), database, key, window, cx)
                }
                TabState::RedisConsole { database, text, .. } => {
                    let console = self.new_redis_console_tab(db.clone(), database, window, cx);
                    console.update(cx, |console, cx| console.set_text(text, window, cx));
                    Tab::RedisConsole(console)
                }
                TabState::Query { .. }
                | TabState::Table { .. }
                | TabState::Diagram { .. }
                | TabState::Activity { .. }
                | TabState::Collection { .. }
                | TabState::DocumentConsole { .. }
                | TabState::File { .. }
                | TabState::Dashboard { .. } => continue,
            };
            self.insert_restored(place, tab, window, cx);
        }
    }

    /// Reopens the waiting tabs of a document connection that just opened,
    /// each with the filter bar it had.
    fn restore_document_tabs(&mut self, db: &DocDb, window: &mut Window, cx: &mut Context<Self>) {
        for (place, state) in self.take_restoring(&db.name) {
            let tab = match state {
                TabState::Collection {
                    path,
                    kind,
                    filter,
                    projection,
                    sort,
                    ..
                } => {
                    let tab = self.new_collection_tab(
                        db.clone(),
                        CollectionRef { path },
                        kind.into(),
                        window,
                        cx,
                    );
                    if let Tab::Collection(collection) = &tab {
                        collection.update(cx, |collection, cx| {
                            collection.set_bar(filter, projection, sort, window, cx)
                        });
                    }
                    tab
                }
                TabState::DocumentConsole {
                    path,
                    text,
                    language,
                    view,
                    ..
                } => {
                    let console = self.new_document_console_tab(db.clone(), path, window, cx);
                    console.update(cx, |console, cx| {
                        console.set_language_named(&language, window, cx);
                        console.set_view(view, cx);
                        console.set_text(text, window, cx);
                    });
                    Tab::DocumentConsole(console)
                }
                TabState::Activity { .. } if db.catalog.capabilities().activity => {
                    self.new_activity_tab(ActivitySource::Document(db.clone()), window, cx)
                }
                TabState::Query { .. }
                | TabState::Table { .. }
                | TabState::Diagram { .. }
                | TabState::Activity { .. }
                | TabState::RedisKey { .. }
                | TabState::RedisConsole { .. }
                | TabState::File { .. }
                | TabState::Dashboard { .. } => continue,
            };
            self.insert_restored(place, tab, window, cx);
        }
    }

    fn take_restoring(&mut self, connection: &str) -> Vec<(usize, TabState)> {
        let (taken, waiting) = std::mem::take(&mut self.restoring)
            .into_iter()
            .partition(|(_, tab)| tab.connection() == Some(connection));
        self.restoring = waiting;
        taken
    }

    /// Puts a restored tab back in its place, and shows it if it was the
    /// active one (or the first to come back).
    fn insert_restored(
        &mut self,
        place: usize,
        tab: Tab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let places: Vec<Option<usize>> = self
            .tabs
            .iter()
            .map(|tab| self.restored_places.get(&tab.id()).copied())
            .collect();
        let index = session::restored_position(&places, place);
        let first = self.tabs.is_empty();
        self.restored_places.insert(tab.id(), place);
        self.tabs.insert(index, tab);
        if self.restore_active == Some(place) {
            self.restore_active = None;
            self.activate(index, window, cx);
        } else if first {
            self.activate(index, window, cx);
        } else {
            if index <= self.active {
                self.active += 1;
            }
            cx.notify();
        }
    }

    fn open_query(
        &mut self,
        db: Db,
        title: Option<SharedString>,
        sql: Option<String>,
        file: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = self.new_query_tab(db, title, sql, file, window, cx);
        self.tabs.push(tab);
        self.activate(self.tabs.len() - 1, window, cx);
    }

    fn new_query_tab(
        &mut self,
        db: Db,
        title: Option<SharedString>,
        sql: Option<String>,
        file: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Tab {
        let title = title.unwrap_or_else(|| {
            self.queries_opened += 1;
            format!("Query {}", self.queries_opened).into()
        });
        let sql = sql.unwrap_or_else(|| "select 1;\n".into());
        let queries_dir = self.model.read(cx).project.queries_dir();
        let workspace = cx.weak_entity();
        let tab =
            cx.new(|cx| QueryTab::new(workspace, db, title, &sql, file, queries_dir, window, cx));
        cx.subscribe_in(
            &tab,
            window,
            |this, _, draft: &crate::query_tab::AgentDraft, window, cx| {
                this.show_agent(window, cx)
                    .update(cx, |panel, cx| panel.add_draft(draft.0.clone(), window, cx));
            },
        )
        .detach();
        let explorer = self.explorer.clone();
        cx.subscribe(&tab, move |_, _, QueryRan(entry), cx| {
            explorer.update(cx, |explorer, cx| explorer.record(entry.clone(), cx));
        })
        .detach();
        let explorer = self.explorer.clone();
        cx.subscribe(&tab, move |_, _, ReconnectConnection(name), cx| {
            explorer.update(cx, |explorer, cx| explorer.reconnect_by_name(name, cx));
        })
        .detach();
        cx.subscribe(&tab, |this, _, QuerySaved(path), cx| {
            let relative = this.relative_query(path, cx);
            this.explorer.update(cx, |explorer, cx| {
                explorer.refresh_queries(cx);
                explorer.reveal_query(relative, cx);
            });
            cx.notify();
        })
        .detach();
        cx.subscribe_in(
            &tab,
            window,
            |this, _, sent: &ResultsToFileSql, window, cx| {
                this.query_results_in_file_sql(sent, window, cx)
            },
        )
        .detach();
        Tab::Query(tab)
    }

    /// The connection a new query opens on: the active tab's, or the sidebar's.
    fn new_query_db(&self, cx: &App) -> Option<Db> {
        self.tabs
            .get(self.active)
            .and_then(|tab| tab.db(cx))
            .or_else(|| self.explorer.read(cx).current_db())
    }

    fn open_new_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(db) = self.new_query_db(cx) {
            self.open_query(db, None, None, None, window, cx);
        }
    }

    /// `queries/reports/monthly.sql` → `reports/monthly.sql`.
    fn relative_query(&self, path: &std::path::Path, cx: &App) -> Option<PathBuf> {
        let root = self.model.read(cx).project.queries_dir();
        path.strip_prefix(root).ok().map(PathBuf::from)
    }

    /// Opens a saved query on the connection named in its first line (opening
    /// that connection first if needed), or on the current one.
    fn open_saved_query(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let existing = self.tabs.iter().position(|tab| match tab {
            Tab::Query(query) => query.read(cx).file() == Some(path.as_path()),
            _ => false,
        });
        if let Some(index) = existing {
            self.activate(index, window, cx);
            return;
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => {
                eprintln!("kuery: could not read {}: {error}", path.display());
                return;
            }
        };
        let connection = query_connection(&text).map(str::to_owned);
        let body = match &connection {
            Some(_) => text
                .split_once('\n')
                .map(|(_, rest)| rest.to_string())
                .unwrap_or_default(),
            None => text,
        };
        let db = match &connection {
            Some(name) => match self.explorer.read(cx).db_by_name(name) {
                Some(db) => Some(db),
                None => {
                    let exists = self
                        .explorer
                        .update(cx, |explorer, cx| explorer.ensure_connected(name, cx));
                    if exists {
                        self.waiting_for_connection.push((name.to_string(), path));
                        return;
                    }
                    self.explorer.read(cx).current_db()
                }
            },
            None => self.explorer.read(cx).current_db(),
        };
        if let Some(db) = db {
            self.open_query(db, None, Some(body), Some(path), window, cx);
        }
    }

    fn open_connection_editor(
        &mut self,
        id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        ConnectionEditor::open(self.model.clone(), id, window, cx);
    }

    fn new_connection(&mut self, _: &NewConnection, window: &mut Window, cx: &mut Context<Self>) {
        self.open_connection_editor(None, window, cx);
    }

    fn open_table(
        &mut self,
        db: Db,
        info: TableInfo,
        view: TableView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (name, table) = (db.name.clone(), info.table.clone());
        let index = self.focus_or_open(
            |tab, cx| match tab {
                Tab::Table(tab) => {
                    let tab = tab.read(cx);
                    tab.db().name == name && tab.info().table == table
                }
                _ => false,
            },
            |this, window, cx| this.new_table_tab(db, info, view, window, cx),
            window,
            cx,
        );
        // An open table switches to the view asked for.
        if let Some(Tab::Table(table)) = self.tabs.get(index) {
            table.update(cx, |table, cx| table.set_view(view, cx));
        }
    }

    fn new_table_tab(
        &self,
        db: Db,
        info: TableInfo,
        view: TableView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Tab {
        let project = self.model.read(cx).project.root.clone();
        let tab = cx.new(|cx| TableTab::new(db, project, info, view, window, cx));
        let explorer = self.explorer.clone();
        cx.subscribe(&tab, move |_, _, ReconnectConnection(name), cx| {
            explorer.update(cx, |explorer, cx| explorer.reconnect_by_name(name, cx));
        })
        .detach();
        Tab::Table(tab)
    }

    /// Hands a freshly connected SQL `Db` to every open tab on that connection
    /// so reconnecting from the sidebar (or a tab) revives open tabs too.
    fn replace_sql_db(&self, db: &Db, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            match tab {
                Tab::Query(query) if query.read(cx).db().name == db.name => {
                    query.update(cx, |query, cx| query.set_db(db.clone(), cx));
                }
                Tab::Table(table) if table.read(cx).db().name == db.name => {
                    table.update(cx, |table, cx| table.set_db(db.clone(), cx));
                }
                Tab::Diagram(diagram) if diagram.read(cx).db().name == db.name => {
                    diagram.update(cx, |diagram, cx| diagram.set_db(db.clone(), cx));
                }
                Tab::Activity(activity) if matches!(activity.read(cx).source(), ActivitySource::Sql(other) if other.name == db.name) =>
                {
                    activity.update(cx, |activity, cx| {
                        activity.set_source(ActivitySource::Sql(db.clone()), cx);
                    });
                }
                _ => {}
            }
        }
    }

    /// Hands a freshly connected Redis `RedisDb` to every open Redis tab on
    /// that connection.
    fn replace_redis_db(&self, db: &RedisDb, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            match tab {
                Tab::RedisKey(key) if key.read(cx).db().name == db.name => {
                    key.update(cx, |key, cx| key.set_db(db.clone(), cx));
                }
                Tab::RedisConsole(console) if console.read(cx).db().name == db.name => {
                    console.update(cx, |console, cx| console.set_db(db.clone(), cx));
                }
                _ => {}
            }
        }
    }

    /// Hands a freshly connected document `DocDb` to every open document tab
    /// on that connection.
    fn replace_doc_db(&self, db: &DocDb, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            match tab {
                Tab::Collection(collection) if collection.read(cx).db().name == db.name => {
                    collection.update(cx, |collection, cx| collection.set_db(db.clone(), cx));
                }
                Tab::DocumentConsole(console) if console.read(cx).db().name == db.name => {
                    console.update(cx, |console, cx| console.set_db(db.clone(), cx));
                }
                Tab::Activity(activity) if matches!(activity.read(cx).source(), ActivitySource::Document(other) if other.name == db.name) =>
                {
                    activity.update(cx, |activity, cx| {
                        activity.set_source(ActivitySource::Document(db.clone()), cx);
                    });
                }
                _ => {}
            }
        }
    }

    /// Opens a schema's diagram, or shows the tab it is already open in.
    fn open_diagram(
        &mut self,
        db: Db,
        schema: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (name, shown) = (db.name.clone(), schema.clone());
        self.focus_or_open(
            |tab, cx| match tab {
                Tab::Diagram(tab) => {
                    let tab = tab.read(cx);
                    tab.db().name == name && tab.schema() == shown
                }
                _ => false,
            },
            |this, window, cx| this.new_diagram_tab(db, schema, window, cx),
            window,
            cx,
        );
    }

    fn new_diagram_tab(
        &self,
        db: Db,
        schema: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Tab {
        let project = self.model.read(cx).project.root.clone();
        let tab = cx.new(|cx| DiagramTab::new(db, schema, project, cx));
        cx.subscribe_in(
            &tab,
            window,
            move |this, diagram, event: &DiagramEvent, window, cx| match event {
                DiagramEvent::OpenTable(info) => {
                    let db = diagram.read(cx).db().clone();
                    this.open_table(db, info.clone(), TableView::Data, window, cx)
                }
            },
        )
        .detach();
        Tab::Diagram(tab)
    }

    /// Adds a query tab's results to the last File SQL tab as a table, or
    /// opens one on them and the data files open here, and shows it.
    fn query_results_in_file_sql(
        &mut self,
        sent: &ResultsToFileSql,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let existing = self
            .tabs
            .iter()
            .rposition(|tab| matches!(tab, Tab::FileQuery(_)));
        if let Some(index) = existing {
            if let Some(Tab::FileQuery(query)) = self.tabs.get(index) {
                query.update(cx, |query, cx| {
                    query.add_result(&sent.name, &sent.origin, sent.results.clone(), cx)
                });
            }
            self.activate(index, window, cx);
            return;
        }
        let files = file_query_tab::query_sources(
            self.tabs
                .iter()
                .filter_map(Self::as_file)
                .map(|file| file.read(cx)),
            None,
        );
        let result = Source::result(&sent.name, &sent.origin, sent.results.clone(), &files);
        let sources = std::iter::once(result).chain(files).collect();
        let query = cx.new(|cx| FileQueryTab::new(sources, window, cx));
        cx.observe(&query, |_, _, cx| cx.notify()).detach();
        self.tabs.push(Tab::FileQuery(query));
        self.activate(self.tabs.len() - 1, window, cx);
    }

    /// Opens a connection's server activity, or shows the tab it is already
    /// open in.
    fn open_activity(
        &mut self,
        source: ActivitySource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = source.name().clone();
        self.focus_or_open(
            |tab, cx| matches!(tab, Tab::Activity(tab) if *tab.read(cx).source().name() == name),
            |this, window, cx| this.new_activity_tab(source, window, cx),
            window,
            cx,
        );
    }

    fn new_activity_tab(
        &self,
        source: ActivitySource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Tab {
        let project = self.model.read(cx).project.root.clone();
        let tab = cx.new(|cx| ActivityTab::new(source.clone(), project, cx));
        cx.subscribe_in(
            &tab,
            window,
            move |this, _, ActivityEvent::OpenQuery(text), window, cx| match &source {
                ActivitySource::Sql(db) => this.open_query(
                    db.clone(),
                    Some("Session query".into()),
                    Some(text.clone()),
                    None,
                    window,
                    cx,
                ),
                ActivitySource::Document(db) => {
                    let console =
                        this.open_document_console(db.clone(), db.home.clone(), window, cx);
                    console.update(cx, |console, cx| console.set_text(text.clone(), window, cx));
                }
            },
        )
        .detach();
        Tab::Activity(tab)
    }

    /// The palette's Show Server Activity, for the active connection.
    fn show_server_activity(
        &mut self,
        _: &ShowServerActivity,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(source) = self.active_activity_source(cx) {
            self.open_activity(source, window, cx);
        }
    }

    fn show_agent_queries(
        &mut self,
        _: &ShowAgentQueries,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_or_open(
            |tab, _| matches!(tab, Tab::AgentQueries(_)),
            |this, window, cx| {
                let queries = this.agent_queries.clone();
                let tab = cx.new(|cx| AgentQueriesTab::new(queries, cx));
                cx.subscribe_in(&tab, window, |this, _, event, window, cx| {
                    this.on_agent_queries_event(event, window, cx)
                })
                .detach();
                Tab::AgentQueries(tab)
            },
            window,
            cx,
        );
    }

    fn on_agent_queries_event(
        &mut self,
        event: &AgentQueriesEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            AgentQueriesEvent::OpenQuery { connection, sql } => {
                match self.explorer.read(cx).db_by_name(connection) {
                    Some(db) => self.open_query(
                        db,
                        Some("Agent query".into()),
                        Some(sql.to_string()),
                        None,
                        window,
                        cx,
                    ),
                    None => window.push_notification(
                        Notification::warning(format!("Connect to {connection} to open its query")),
                        cx,
                    ),
                }
            }
            AgentQueriesEvent::ShowWrite(write) => {
                let index = self.tabs.iter().position(
                    |tab| matches!(tab, Tab::Query(query) if query.entity_id() == write.entity_id()),
                );
                if let Some(index) = index {
                    self.activate(index, window, cx);
                }
            }
        }
    }

    /// The connection of the active tab, or the sidebar's, when its
    /// server's activity can be watched.
    fn active_activity_source(&self, cx: &App) -> Option<ActivitySource> {
        let from_tab = match self.tabs.get(self.active) {
            Some(Tab::File(_) | Tab::FileQuery(_) | Tab::Studio(_)) => return None,
            Some(Tab::Activity(tab)) => Some(tab.read(cx).source().clone()),
            Some(Tab::Collection(tab)) => Some(ActivitySource::Document(tab.read(cx).db().clone())),
            Some(Tab::DocumentConsole(tab)) => {
                Some(ActivitySource::Document(tab.read(cx).db().clone()))
            }
            Some(tab) => tab.db(cx).map(ActivitySource::Sql),
            None => None,
        };
        from_tab
            .or_else(|| self.explorer.read(cx).current_activity_source())
            .filter(ActivitySource::watchable)
    }

    /// The palette's Open Schema Diagram: the schema of the table in view,
    /// else `public`, on the active connection.
    fn open_schema_diagram(
        &mut self,
        _: &OpenSchemaDiagram,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(db) = self.active_db(cx) else {
            return;
        };
        let schema = match self.tabs.get(self.active) {
            Some(Tab::Table(table)) => table.read(cx).info().table.schema.clone(),
            Some(Tab::Diagram(diagram)) => diagram.read(cx).schema().to_string(),
            _ => "public".to_string(),
        };
        self.open_diagram(db, schema, window, cx);
    }

    /// Opens a key in a tab, or shows the tab it is already open in.
    fn open_redis_key(
        &mut self,
        db: RedisDb,
        database: i64,
        key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (name, shown) = (db.name.clone(), key.clone());
        self.focus_or_open(
            |tab, cx| match tab {
                Tab::RedisKey(tab) => {
                    let tab = tab.read(cx);
                    tab.db().name == name && tab.database() == database && tab.key() == shown
                }
                _ => false,
            },
            |this, window, cx| this.new_redis_key_tab(db, database, key, window, cx),
            window,
            cx,
        );
    }

    fn new_redis_key_tab(
        &self,
        db: RedisDb,
        database: i64,
        key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Tab {
        let project = self.model.read(cx).project.root.clone();
        Tab::RedisKey(cx.new(|cx| KeyTab::new(db, database, key, project, window, cx)))
    }

    fn open_redis_console(
        &mut self,
        db: RedisDb,
        database: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let console = self.new_redis_console_tab(db, database, window, cx);
        self.tabs.push(Tab::RedisConsole(console));
        let index = self.tabs.len() - 1;
        self.activate(index, window, cx);
    }

    fn new_redis_console_tab(
        &self,
        db: RedisDb,
        database: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ConsoleTab> {
        let project = self.model.read(cx).project.root.clone();
        cx.new(|cx| ConsoleTab::new(db, database, project, window, cx))
    }

    fn open_document_console(
        &mut self,
        db: DocDb,
        path: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<DocumentConsole> {
        let console = self.new_document_console_tab(db, path, window, cx);
        self.tabs.push(Tab::DocumentConsole(console.clone()));
        let index = self.tabs.len() - 1;
        self.activate(index, window, cx);
        console
    }

    fn new_document_console_tab(
        &self,
        db: DocDb,
        path: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<DocumentConsole> {
        let project = self.model.read(cx).project.root.clone();
        let console = cx.new(|cx| DocumentConsole::new(db, path, project, window, cx));
        // The status bar shows what runs.
        cx.observe(&console, |_, _, cx| cx.notify()).detach();
        let explorer = self.explorer.clone();
        cx.subscribe(&console, move |_, _, QueryRan(entry), cx| {
            explorer.update(cx, |explorer, cx| explorer.record(entry.clone(), cx));
        })
        .detach();
        // Open in mongosh: what a statement ran as, in a console of its own.
        cx.subscribe_in(
            &console,
            window,
            move |this, console, open: &OpenNative, window, cx| {
                let db = console.read(cx).db().clone();
                let OpenNative { text, path } = open;
                let console = this.open_document_console(db, path.clone(), window, cx);
                console.update(cx, |console, cx| console.set_text(text.clone(), window, cx));
            },
        )
        .detach();
        console
    }

    /// Opens a collection in a tab, or shows the tab it is already open in.
    fn open_collection(
        &mut self,
        db: DocDb,
        collection: CollectionRef,
        kind: ContainerKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (name, shown) = (db.name.clone(), collection.clone());
        self.focus_or_open(
            |tab, cx| match tab {
                Tab::Collection(tab) => {
                    let tab = tab.read(cx);
                    tab.db().name == name && *tab.collection() == shown
                }
                _ => false,
            },
            |this, window, cx| this.new_collection_tab(db, collection, kind, window, cx),
            window,
            cx,
        );
    }

    fn new_collection_tab(
        &self,
        db: DocDb,
        collection: CollectionRef,
        kind: ContainerKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Tab {
        let project = self.model.read(cx).project.root.clone();
        let tab = cx.new(|cx| CollectionTab::new(db, collection, kind, project, window, cx));
        // The status bar shows the page as it loads.
        cx.observe(&tab, |_, _, cx| cx.notify()).detach();
        Tab::Collection(tab)
    }

    fn close(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        match self.tabs.get(index) {
            // A table with unsaved changes is not closed by accident.
            Some(Tab::Table(table)) if table.read(cx).has_pending() => {
                self.activate(index, window, cx);
            }
            Some(Tab::RedisKey(key)) if key.read(cx).has_pending() => {
                self.activate(index, window, cx);
            }
            Some(Tab::Collection(collection)) if collection.read(cx).has_pending() => {
                self.activate(index, window, cx);
            }
            Some(Tab::Query(query)) if query.read(cx).in_transaction() => {
                let query = query.clone();
                self.activate(index, window, cx);
                self.confirm_close_transaction(query, window, cx);
            }
            Some(Tab::Query(query)) if query.read(cx).is_dirty() => {
                let query = query.clone();
                self.activate(index, window, cx);
                self.confirm_close_query(query, window, cx);
            }
            Some(Tab::Studio(studio)) if studio.read(cx).is_dirty() => {
                let studio = studio.clone();
                self.activate(index, window, cx);
                self.confirm_close_dashboard(studio, window, cx);
            }
            Some(_) => self.remove_tab(index, window, cx),
            None => {}
        }
    }

    /// Asks whether to commit a query tab's open transaction before closing
    /// it; then closes it as usual (which may ask to save the SQL too).
    fn confirm_close_transaction(
        &mut self,
        query: Entity<QueryTab>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = query.read(cx).title();
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Commit the open transaction in \u{201c}{name}\u{201d}?"),
            Some("Closing the tab ends it. The changes are only kept if you commit them."),
            &["Commit", "Roll Back", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let commit = match answer.await {
                Ok(0) => true,
                Ok(1) => false,
                _ => return,
            };
            let ended = query.update(cx, |query, cx| query.end_transaction(commit, cx));
            // A failed commit keeps the tab open, with the error in its Output.
            if ended.await.is_err() {
                return;
            }
            this.update_in(cx, |this, window, cx| {
                if let Some(index) = this
                    .tabs
                    .iter()
                    .position(|tab| matches!(tab, Tab::Query(q) if *q == query))
                {
                    this.close(index, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Closes the window, asking first if tabs have unsaved SQL, staged row
    /// changes or open transactions: closing loses the first two and drops
    /// the connections, which rolls the transactions back.
    fn request_close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let unsaved = self
            .tabs
            .iter()
            .filter(|tab| tab.needs_attention(cx))
            .count();
        if unsaved == 0 {
            self.flush_sidebar_width();
            window.remove_window();
            return;
        }
        let open = self
            .tabs
            .iter()
            .filter(|tab| matches!(tab, Tab::Query(q) if q.read(cx).in_transaction()))
            .count();
        let tabs = if unsaved == 1 {
            "A tab has".to_string()
        } else {
            format!("{unsaved} tabs have")
        };
        let (title, detail, close) = if open == unsaved {
            (
                "Close the window and roll back?",
                format!(
                    "{} not committed. Closing the window rolls {} back.",
                    if open == 1 {
                        "A tab has a transaction that is".to_string()
                    } else {
                        format!("{open} tabs have transactions that are")
                    },
                    if open == 1 { "it" } else { "them" }
                ),
                "Roll Back and Close",
            )
        } else {
            (
                "Close the window without saving?",
                format!(
                    "{tabs} unsaved SQL or charts, staged changes or an open transaction. \
                     They will be lost, and open transactions rolled back."
                ),
                "Close Without Saving",
            )
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            title,
            Some(&detail),
            &[close, "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(0) = answer.await {
                this.update(cx, |this, _| this.flush_sidebar_width()).ok();
                cx.update(|window, _| window.remove_window()).ok();
            }
        })
        .detach();
    }

    fn close_window(&mut self, _: &CloseWindow, window: &mut Window, cx: &mut Context<Self>) {
        self.request_close_window(window, cx);
    }

    /// Asks whether to save a query with unsaved changes before closing it.
    fn confirm_close_query(
        &mut self,
        query: Entity<QueryTab>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = query.read(cx).title();
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Save changes to \"{name}\"?"),
            Some("Your changes will be lost if you don't save them."),
            &["Save", "Don't Save", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let Ok(answer) = answer.await else { return };
            this.update_in(cx, |this, window, cx| {
                let Some(index) = this
                    .tabs
                    .iter()
                    .position(|tab| matches!(tab, Tab::Query(q) if *q == query))
                else {
                    return;
                };
                match answer {
                    0 => {
                        // Save; a query without a file asks where, and one that
                        // failed to save shows why. Both stay open.
                        query.update(cx, |query, cx| query.request_save(window, cx));
                        if !query.read(cx).is_dirty() {
                            this.remove_tab(index, window, cx);
                        }
                    }
                    1 => this.remove_tab(index, window, cx),
                    _ => {}
                }
            })
            .ok();
        })
        .detach();
    }

    /// Asks whether to save a dashboard of the project before closing it.
    fn confirm_close_dashboard(
        &mut self,
        studio: Entity<Studio>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = studio.read(cx).title();
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Save changes to \"{name}\"?"),
            Some("Your changes will be lost if you don't save them."),
            &["Save", "Don't Save", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let close = match answer.await {
                // One that could not be saved stays open, and says why.
                Ok(0) => cx
                    .update(|window, cx| {
                        studio.update(cx, |studio, cx| studio.save_board(window, cx))
                    })
                    .unwrap_or(false),
                Ok(1) => true,
                _ => false,
            };
            if !close {
                return;
            }
            this.update_in(cx, |this, window, cx| {
                let index = this
                    .tabs
                    .iter()
                    .position(|tab| tab.id() == studio.entity_id());
                if let Some(index) = index {
                    this.remove_tab(index, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Closes the tabs `close` picks. Tabs that need a question are left for
    /// last, and only the first of them asks (one prompt at a time).
    fn close_tabs(
        &mut self,
        close: impl Fn(usize) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let targets: Vec<EntityId> = self
            .tabs
            .iter()
            .enumerate()
            .filter(|(index, _)| close(*index))
            .map(|(_, tab)| tab.id())
            .collect();
        let mut waiting = None;
        for id in targets {
            let Some(index) = self.tabs.iter().position(|tab| tab.id() == id) else {
                continue;
            };
            if self.tabs[index].needs_attention(cx) {
                waiting.get_or_insert(id);
            } else {
                self.remove_tab(index, window, cx);
            }
        }
        if let Some(index) = waiting.and_then(|id| self.tabs.iter().position(|t| t.id() == id)) {
            self.close(index, window, cx);
        }
    }

    // Commands -------------------------------------------------------------

    fn close_tab(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.is_empty() {
            // Nothing left to close in the window: close the window itself.
            window.dispatch_action(Box::new(CloseWindow), cx);
        } else {
            self.close(self.active, window, cx);
        }
    }

    fn new_query(&mut self, _: &NewQuery, window: &mut Window, cx: &mut Context<Self>) {
        self.open_new_query(window, cx);
    }

    fn new_dashboard(&mut self, _: &NewDashboard, window: &mut Window, cx: &mut Context<Self>) {
        let tab = self.new_dashboard_tab(Board::blank(), true, window, cx);
        self.tabs.push(tab);
        self.activate(self.tabs.len() - 1, window, cx);
    }

    fn new_dashboard_tab(
        &mut self,
        board: Board,
        run: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Tab {
        let project = self.queries_for_dashboards(cx);
        let studio = cx.new(|cx| Studio::open_board(board, project, run, window, cx));
        Self::watch_studio(&studio, cx);
        Tab::Studio(studio)
    }

    /// Opens a dashboard of the project and runs its queries, or shows it if
    /// it is open.
    fn open_dashboard(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let existing = self.tabs.iter().position(|tab| match tab {
            Tab::Studio(studio) => studio.read(cx).board_path() == Some(path.as_path()),
            _ => false,
        });
        if let Some(index) = existing {
            self.activate(index, window, cx);
            return;
        }
        match Board::read(&path) {
            Ok(board) => {
                let tab = self.new_dashboard_tab(board, true, window, cx);
                self.tabs.push(tab);
                self.activate(self.tabs.len() - 1, window, cx);
            }
            Err(error) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let answer = window.prompt(
                    PromptLevel::Warning,
                    &format!("Could not open {name}"),
                    Some(&error),
                    &["OK"],
                    cx,
                );
                cx.spawn(async move |_, _| answer.await.ok()).detach();
            }
        }
    }

    /// The connections, saved queries and open query tabs a dashboard can
    /// draw from.
    fn queries_for_dashboards(&self, cx: &Context<Self>) -> ProjectQueries {
        let workspace = cx.weak_entity();
        ProjectQueries {
            explorer: self.explorer.clone(),
            model: self.model.clone(),
            open: Rc::new(move |cx| {
                let Some(workspace) = workspace.upgrade() else {
                    return Vec::new();
                };
                let tabs = &workspace.read(cx).tabs;
                tabs.iter()
                    .filter_map(|tab| {
                        let Tab::Query(query) = tab else { return None };
                        let query = query.read(cx);
                        let (grid, sql) = query.agent_grid(cx)?;
                        Some(OpenQuery {
                            profile: query.profile.entity_id(),
                            title: query.title(),
                            db: query.db().clone(),
                            sql: sql.to_owned(),
                            result: Some(grid.results().clone()),
                        })
                    })
                    .collect()
            }),
        }
    }

    fn toggle_sidebar(&mut self, _: &ToggleSidebar, window: &mut Window, cx: &mut Context<Self>) {
        self.set_sidebar_visible(!self.sidebar_visible, window, cx);
    }

    pub(crate) fn inline_agent(
        &self,
        editor: &gpui_kit::WeakEntity<gpui_kit::component::input::EditorState>,
        cx: &App,
    ) -> Option<(Entity<AgentPanel>, Db)> {
        let panel = self.agent.as_ref()?;
        let Tab::Query(tab) = self.tabs.get(self.active)? else {
            return None;
        };
        let tab = tab.read(cx);
        let db = tab.db();
        if !tab.uses_editor(editor)
            || !panel.read(cx).allows_inline(db)
            || !self
                .explorer
                .read(cx)
                .db_by_name(&db.name)
                .is_some_and(|current| current.same_session(db))
        {
            return None;
        }
        Some((panel.clone(), db.clone()))
    }

    fn show_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<AgentPanel> {
        self.agent_visible = true;
        cx.notify();
        self.agent
            .get_or_insert_with(|| {
                let root = self.model.read(cx).project.root.clone();
                let workspace = cx.weak_entity();
                let queries = self.agent_queries.clone();
                let panel = cx.new(|cx| AgentPanel::new(root, workspace, queries, window, cx));
                cx.observe(&panel, |this, panel, cx| {
                    if !panel.read(cx).is_working() && this.agent_tab.take().is_some() {
                        cx.notify();
                    }
                })
                .detach();
                panel
            })
            .clone()
    }

    fn toggle_agent_chat(
        &mut self,
        _: &ToggleAgentChat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.agent_visible = !self.agent_visible;
        if self.agent_visible {
            let panel = self.show_agent(window, cx);
            panel.update(cx, |panel, cx| panel.focus(window, cx));
        } else if let Some(tab) = self.tabs.get(self.active) {
            tab.focus(window, cx);
        } else {
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    /// Use the same selection for Attach SQL and the read_editor tool.
    pub(crate) fn agent_sql(&self, cx: &App) -> Option<(&'static str, String)> {
        match self.tabs.get(self.active)? {
            Tab::Query(tab) => {
                let query = tab.read(cx);
                Some((query.db().session.dialect().name, query.sql_to_run(cx)))
            }
            Tab::FileQuery(tab) => Some(("Polars SQL", tab.read(cx).sql_to_run(cx))),
            _ => None,
        }
    }

    /// Shows or hides the sidebar. Hiding it takes the focus out of it, or
    /// the window's shortcuts would be left with nowhere to go.
    fn set_sidebar_visible(&mut self, visible: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !visible && self.explorer.focus_handle(cx).contains_focused(window, cx) {
            window.focus(&self.focus_handle, cx);
        }
        self.sidebar_visible = visible;
        cx.notify();
    }

    /// Shows the sidebar's tree and moves the focus to its filter field.
    fn find_in_sidebar(&mut self, _: &FindInSidebar, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_visible = true;
        self.explorer
            .update(cx, |explorer, cx| explorer.focus_filter(window, cx));
        cx.notify();
    }

    /// Writes the sidebar's width now if a save is still waiting, before the
    /// window closes or the app quits and the waiting save is dropped.
    fn flush_sidebar_width(&mut self) {
        if self.sidebar_width_save.take().is_some()
            && let Err(error) = settings::set_sidebar_width(f32::from(self.sidebar_width))
        {
            eprintln!("kuery: could not save the sidebar width: {error}");
        }
    }

    /// Follows the sidebar's right edge while it is dragged.
    fn on_sidebar_drag(&mut self, event: &DragMoveEvent<SidebarResize>, cx: &mut Context<Self>) {
        let width = event.event.position.x - event.bounds.left();
        self.resize_sidebar(f32::from(width), cx);
    }

    /// Sets the sidebar's width, within its limits, and saves it for every
    /// project once it stops changing.
    fn resize_sidebar(&mut self, width: f32, cx: &mut Context<Self>) {
        let width = settings::clamp_sidebar_width(width);
        if px(width) == self.sidebar_width {
            return;
        }
        self.sidebar_width = px(width);
        let executor = cx.background_executor().clone();
        self.sidebar_width_save = Some(cx.background_spawn(async move {
            executor.timer(SIDEBAR_SAVE_DELAY).await;
            if let Err(error) = settings::set_sidebar_width(width) {
                eprintln!("kuery: could not save the sidebar width: {error}");
            }
        }));
        cx.notify();
    }

    fn toggle_palette(
        &mut self,
        _: &OpenCommandPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.palette.is_some() {
            self.close_palette(window, cx);
            return;
        }
        self.focus_before_palette = window.focused(cx);
        let tables = self
            .explorer
            .read(cx)
            .open_tables()
            .map(|(db, table)| (db.clone(), table.clone()))
            .collect();
        let projects = recent_projects_except(&self.model.read(cx).project.root);
        let palette = cx.new(|cx| CommandPalette::new(tables, projects, window, cx));
        cx.subscribe_in(
            &palette,
            window,
            |this, _, event: &PaletteEvent, window, cx| match event {
                PaletteEvent::Dismissed => this.close_palette(window, cx),
                PaletteEvent::Run(command) => {
                    this.close_palette(window, cx);
                    // Run it where the user was, as if its shortcut had been pressed.
                    let action = (command.action)();
                    window.defer(cx, move |window, cx| window.dispatch_action(action, cx));
                }
                PaletteEvent::OpenTable { db, info } => {
                    this.close_palette(window, cx);
                    this.open_table(db.clone(), info.clone(), TableView::Data, window, cx);
                }
                PaletteEvent::OpenProject(path) => {
                    this.close_palette(window, cx);
                    crate::app::request_open(Some(path.clone()), Some(window.window_handle()), cx);
                }
            },
        )
        .detach();
        self.palette = Some(palette);
        cx.notify();
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = None;
        let target = self
            .focus_before_palette
            .take()
            .unwrap_or_else(|| self.focus_handle.clone());
        window.focus(&target, cx);
        cx.notify();
    }

    /// The connection of the active tab, or the sidebar's.
    fn active_db(&self, cx: &App) -> Option<Db> {
        if matches!(
            self.tabs.get(self.active),
            Some(Tab::File(_) | Tab::FileQuery(_) | Tab::Studio(_))
        ) {
            return None;
        }
        self.tabs
            .get(self.active)
            .and_then(|tab| tab.db(cx))
            .or_else(|| self.explorer.read(cx).current_db())
    }

    /// What the chrome shows about the active tab's connection, or about
    /// the sidebar's when the tab has none of its own.
    fn active_connection(&self, cx: &App) -> Option<ConnMeta> {
        if matches!(
            self.tabs.get(self.active),
            Some(Tab::File(_) | Tab::FileQuery(_) | Tab::Studio(_))
        ) {
            return None;
        }
        self.tabs
            .get(self.active)
            .and_then(|tab| tab.connection(cx))
            .or_else(|| self.explorer.read(cx).current_meta())
    }

    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let project = self.model.read(cx).project.clone();
        let project_name: SharedString = project.name.clone().into();
        let workspace_name: Option<SharedString> = project.workspace.clone().map(Into::into);
        let mac = cfg!(target_os = "macos");
        let mono = cx.theme().mono_font_family.clone();
        let root = project.root.clone();
        let initials: String = workspace_name
            .as_ref()
            .unwrap_or(&project_name)
            .split(|c: char| c.is_whitespace() || c == '-' || c == '_')
            .filter_map(|word| word.chars().next())
            .take(2)
            .collect::<String>()
            .to_uppercase();
        let panel_toggle = matches!(self.tabs.get(self.active), Some(Tab::Query(_)));

        TitleBar::new().child(
            h_flex()
                .w_full()
                .h_full()
                .pr_3()
                .text_size(px(12.5))
                .child(
                    h_flex().flex_1().min_w_0().child(
                        Button::new("project-switcher")
                            .ghost()
                            .compact()
                            .small()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .size(px(20.))
                                            .rounded(px(5.))
                                            .bg(color(theme::ACTIVE))
                                            .border_1()
                                            .border_color(color(0x36363b))
                                            .text_color(color(0xc7c7cc))
                                            .text_size(px(9.))
                                            .font_weight(FontWeight::BOLD)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(initials),
                                    )
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(project_name.clone()),
                                    )
                                    .when_some(workspace_name.clone(), |row, workspace| {
                                        row.child(
                                            div()
                                                .text_color(color(theme::TEXT_TERTIARY))
                                                .child("/"),
                                        )
                                        .child(
                                            div()
                                                .text_color(color(theme::TEXT_SECONDARY))
                                                .child(workspace),
                                        )
                                    })
                                    .child(
                                        Icon::new(IconName::ChevronDown)
                                            .size(px(12.))
                                            .text_color(color(theme::TEXT_TERTIARY)),
                                    ),
                            )
                            .dropdown_menu(move |menu, _, _| {
                                // Read when the menu opens, not on every render.
                                let recent_projects = recent_projects_except(&root);
                                let mut menu = menu.label("Recent Projects");
                                if recent_projects.is_empty() {
                                    menu = menu.item(
                                        PopupMenuItem::new("No other projects").disabled(true),
                                    );
                                }
                                for project in recent_projects.iter() {
                                    let path = project.path.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new(project.name.clone()).on_click(
                                            move |_, window, cx| {
                                                crate::app::request_open(
                                                    Some(path.clone()),
                                                    Some(window.window_handle()),
                                                    cx,
                                                )
                                            },
                                        ),
                                    );
                                }
                                menu.separator()
                                    .menu("Open Folder…", Box::new(OpenProject))
                                    .menu("Clear Recent Projects", Box::new(ClearRecentProjects))
                            }),
                    ),
                )
                .child(
                    h_flex()
                        .id("open-palette")
                        .pressable("Search tables, queries and commands")
                        .w(px(420.))
                        .h(px(28.))
                        .flex_shrink_0()
                        .px(px(10.))
                        .gap_2()
                        .rounded(px(7.))
                        .bg(color(theme::CONTROL))
                        .border_1()
                        .border_color(color(theme::CONTROL_BORDER))
                        .text_color(color(theme::TEXT_TERTIARY))
                        .hover(|s| s.border_color(color(0x3a3a40)))
                        .child(Icon::new(IconName::Search).size(px(13.)))
                        .child(div().flex_1().child("Search tables, queries and commands"))
                        .child(chrome::kbd(if mac { "⌘K" } else { "Ctrl+K" }, mono))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_palette(&OpenCommandPalette, window, cx)
                        })),
                )
                .child(
                    h_flex()
                        .flex_1()
                        .justify_end()
                        .gap(px(2.))
                        .child(
                            chrome::icon_button(
                                "title-toggle-sidebar",
                                IconName::PanelLeft,
                                if mac {
                                    "Toggle Sidebar  ⌘B"
                                } else {
                                    "Toggle Sidebar  Ctrl+B"
                                },
                                true,
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.toggle_sidebar(&ToggleSidebar, window, cx)
                                },
                            )),
                        )
                        .child(
                            chrome::icon_button(
                                "title-toggle-panel",
                                IconName::PanelBottom,
                                if mac {
                                    "Toggle Results Panel  ⌘J"
                                } else {
                                    "Toggle Results Panel  Ctrl+J"
                                },
                                panel_toggle,
                            )
                            .when(panel_toggle, |b| {
                                b.on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(Tab::Query(query)) = this.tabs.get(this.active) {
                                        query.update(cx, |query, cx| query.toggle_panel(cx));
                                    }
                                }))
                            }),
                        )
                        .child(div().w(px(1.)).h(px(16.)).mx_1().bg(color(theme::HAIRLINE)))
                        .child(
                            // Labelled, so the agent is easy to find, unlike the plain panel toggles.
                            h_flex()
                                .id("title-toggle-agent")
                                .pressable("Toggle Agent Chat")
                                .h(px(26.))
                                .px_2()
                                .gap(px(6.))
                                .flex_shrink_0()
                                .rounded(px(7.))
                                .border_1()
                                .border_color(color(if self.agent_visible {
                                    theme::ACTIVE_STRONG
                                } else {
                                    theme::HAIRLINE
                                }))
                                .when(self.agent_visible, |b| b.bg(color(theme::ACTIVE)))
                                .text_size(px(12.))
                                .text_color(color(theme::TEXT_SECONDARY))
                                .hover(|s| {
                                    s.bg(color(theme::ACTIVE)).text_color(color(theme::TEXT))
                                })
                                .child(
                                    Icon::new(gpui_kit::assets::IconName::Sparkles)
                                        .size(px(14.))
                                        .text_color(color(theme::ACCENT)),
                                )
                                .child("Agent")
                                .tooltip(move |window, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new(if mac {
                                        "Toggle Agent Chat  ⇧⌘A"
                                    } else {
                                        "Toggle Agent Chat  Ctrl+Shift+A"
                                    })
                                    .build(window, cx)
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.toggle_agent_chat(&ToggleAgentChat, window, cx);
                                })),
                        ),
                ),
        )
    }

    /// The narrow column of view icons left of the sidebar. Clicking the
    /// active one hides the sidebar.
    fn render_activity_rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.explorer.read(cx).mode();
        let visible = self.sidebar_visible;
        let view = |id: &'static str,
                    icon: AppIcon,
                    tooltip: &'static str,
                    mode: ExplorerMode,
                    cx: &mut Context<Self>| {
            let active = visible && current == mode;
            div()
                .id(id)
                .pressable(tooltip)
                .size(px(36.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .when(active, |b| {
                    b.bg(color(theme::ACTIVE)).text_color(color(theme::TEXT))
                })
                .when(!active, |b| {
                    b.text_color(color(theme::TEXT_TERTIARY))
                        .hover(|s| s.text_color(color(theme::TEXT)))
                })
                .child(Icon::new(icon).size(px(18.)))
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tooltip).build(window, cx)
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    let showing = this.sidebar_visible && this.explorer.read(cx).mode() == mode;
                    if showing {
                        this.set_sidebar_visible(false, window, cx);
                    } else {
                        this.sidebar_visible = true;
                        this.explorer
                            .update(cx, |explorer, cx| explorer.set_mode(mode, cx));
                    }
                    cx.notify();
                }))
        };
        let action = |id: &'static str,
                      icon: AppIcon,
                      tooltip: &'static str,
                      action: fn() -> Box<dyn gpui_kit::Action>| {
            div()
                .id(id)
                .pressable(tooltip)
                .size(px(36.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .text_color(color(theme::TEXT_TERTIARY))
                .hover(|s| s.text_color(color(theme::TEXT)))
                .child(Icon::new(icon).size(px(18.)))
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tooltip).build(window, cx)
                })
                .on_click(move |_, window, cx| window.dispatch_action(action(), cx))
        };
        v_flex()
            .w(px(48.))
            .h_full()
            .flex_shrink_0()
            .items_center()
            .gap(px(4.))
            .py_2()
            .bg(color(theme::TOOLBAR))
            .border_r_1()
            .border_color(color(theme::HAIRLINE))
            .child(view(
                "rail-explorer",
                AppIcon::Database,
                "Explorer",
                ExplorerMode::Explorer,
                cx,
            ))
            .child(view(
                "rail-queries",
                AppIcon::Queries,
                "Saved Queries",
                ExplorerMode::Queries,
                cx,
            ))
            .child(view(
                "rail-history",
                AppIcon::History,
                "History",
                ExplorerMode::History,
                cx,
            ))
            .child(div().flex_1())
            .child(action(
                "rail-audit",
                AppIcon::Audit,
                "Open Audit Log",
                || Box::new(OpenAuditLog),
            ))
            .child(action(
                "rail-keymap",
                AppIcon::Keyboard,
                "Keyboard Shortcuts",
                || Box::new(OpenKeymapFile),
            ))
    }

    /// The sidebar at its width. Its right edge is the handle that resizes
    /// it; a double-click on the edge puts the default width back.
    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("sidebar")
            .relative()
            .flex()
            .h_full()
            .w(self.sidebar_width)
            .flex_shrink_0()
            .on_drag_move(cx.listener(|this, event, _, cx| this.on_sidebar_drag(event, cx)))
            .child(self.explorer.clone())
            .child(
                resize_handle::<SidebarResize, SidebarResize>("sidebar-edge", Axis::Horizontal)
                    .inside(HandleEdge::Trailing)
                    .with_appearance(resize_handle_appearance())
                    .on_drag(SidebarResize, |drag, _, _, cx| {
                        cx.stop_propagation();
                        cx.new(|_| drag.clone())
                    }),
            )
            .child(
                // The handle takes the mouse for itself, so the double-click
                // is caught by a band laid over it that does not.
                div()
                    .id("sidebar-edge-reset")
                    .absolute()
                    .top_0()
                    .right_0()
                    .h_full()
                    .w(px(5.))
                    .cursor_col_resize()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _, cx| {
                            if event.click_count == 2 {
                                this.resize_sidebar(settings::SIDEBAR_DEFAULT_WIDTH, cx);
                            }
                        }),
                    ),
            )
    }

    /// The bottom bar: the active connection and mode on the left, the last
    /// run and the cursor on the right.
    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let connection = self.active_connection(cx);
        let mut left = h_flex().gap_4().min_w_0();
        let mut right = h_flex().gap_4().flex_shrink_0();
        match &connection {
            Some(connection) => {
                left = left
                    .child(
                        h_flex()
                            .gap(px(6.))
                            .text_color(color(status_tone(connection.environment)))
                            .child(chrome::dot(connection.environment.color()))
                            .child(format!(
                                "{} · {}",
                                connection.name,
                                connection.environment.label().to_lowercase()
                            )),
                    )
                    .child(div().child(connection.target.clone()));
                right = right
                    .children(notice_item(connection))
                    .child(connection.server.clone());
            }
            None => left = left.child("No open connection"),
        }
        let server = connection
            .as_ref()
            .map(|connection| connection.server.clone());
        match self.tabs.get(self.active) {
            Some(Tab::Studio(studio)) => {
                left = h_flex().gap_4().min_w_0().child("Visualize · read only");
                right = h_flex()
                    .gap_4()
                    .flex_shrink_0()
                    .child(studio.read(cx).status());
            }
            Some(Tab::FileQuery(query)) => {
                left = h_flex().gap_4().min_w_0().child("Polars SQL · read only");
                right = h_flex()
                    .gap_4()
                    .flex_shrink_0()
                    .child(query.read(cx).status().to_owned());
            }
            Some(Tab::File(file)) => {
                let file = file.read(cx);
                left = h_flex().gap_4().min_w_0().child("Local file · read only");
                right = h_flex().gap_4().flex_shrink_0().child(file.status());
            }
            Some(Tab::Diagram(diagram)) => {
                let tab = diagram.read(cx);
                left = left.child(format!("Diagram of {}", tab.schema()));
                right = h_flex()
                    .gap_4()
                    .flex_shrink_0()
                    .children(tab.status())
                    .children(server.clone());
            }
            Some(Tab::Activity(activity)) => {
                let tab = activity.read(cx);
                left = left.child(format!("Server activity of {}", tab.source().name()));
                right = h_flex()
                    .gap_4()
                    .flex_shrink_0()
                    .children(tab.status())
                    .children(server.clone());
            }
            Some(Tab::AgentQueries(queries)) => {
                left = h_flex().gap_4().min_w_0().child("Agent queries");
                right = h_flex()
                    .gap_4()
                    .flex_shrink_0()
                    .child(queries.read(cx).status(cx));
            }
            Some(Tab::RedisKey(key)) => {
                let tab = key.read(cx);
                left = left.child(div().truncate().child(format!(
                    "db{} · {}",
                    tab.database(),
                    tab.key()
                )));
                right = h_flex()
                    .gap_4()
                    .flex_shrink_0()
                    .children(tab.status())
                    .children(server.clone());
            }
            Some(Tab::RedisConsole(console)) => {
                let tab = console.read(cx);
                left = left.child(mode_item(tab.is_writing()));
                if tab.db().environment == Environment::Production && tab.db().allows_writes() {
                    let console = console.clone();
                    left = left.child(
                        div()
                            .id("stop-allowing-redis-writes")
                            .pressable("Stop allowing writes")
                            .text_color(color(0xc7c7cc))
                            .hover(|s| s.text_color(color(theme::TEXT)))
                            .child("Stop allowing writes")
                            .on_click(move |_, _, cx| {
                                console.update(cx, |console, cx| console.stop_allowing_writes(cx))
                            }),
                    );
                }
                right = h_flex()
                    .gap_4()
                    .flex_shrink_0()
                    .child(div().max_w(px(420.)).truncate().child(tab.status()))
                    .children(server.clone());
            }
            Some(Tab::Query(query)) => {
                let tab = query.read(cx);
                let writing = tab.is_writing();
                left = left.child(
                    h_flex()
                        .gap(px(5.))
                        .min_w_0()
                        .child(
                            Icon::new(if writing {
                                AppIcon::Pencil
                            } else {
                                AppIcon::Lock
                            })
                            .size(px(11.)),
                        )
                        .child(div().truncate().child(tab.mode_status())),
                );
                if tab.db().environment == Environment::Production
                    && tab.db().allows(WriteKind::Transactional)
                {
                    let query = query.clone();
                    left = left.child(
                        div()
                            .id("stop-allowing-writes")
                            .pressable("Stop allowing writes")
                            .text_color(color(0xc7c7cc))
                            .hover(|s| s.text_color(color(theme::TEXT)))
                            .child("Stop allowing writes")
                            .on_click(move |_, window, cx| {
                                query.update(cx, |query, cx| query.stop_allowing_writes(window, cx))
                            }),
                    );
                }
                let (run, tone) = tab.run_status(cx);
                right = h_flex()
                    .gap_4()
                    .flex_shrink_0()
                    .when(run != "Ready", |row| {
                        row.child(
                            div()
                                .max_w(px(420.))
                                .truncate()
                                .text_color(color(if tone == theme::RED {
                                    theme::RED
                                } else {
                                    theme::TEXT_TERTIARY
                                }))
                                .child(run),
                        )
                    })
                    .child(tab.cursor_status(cx))
                    .children(server.clone());
            }
            Some(Tab::DocumentConsole(console)) => {
                let tab = console.read(cx);
                left = left.child(mode_item(tab.is_writing()));
                if tab.db().environment == Environment::Production && tab.db().allows_writes() {
                    let console = console.clone();
                    left = left.child(
                        div()
                            .id("stop-allowing-document-writes")
                            .pressable("Stop allowing writes")
                            .text_color(color(0xc7c7cc))
                            .hover(|s| s.text_color(color(theme::TEXT)))
                            .child("Stop allowing writes")
                            .on_click(move |_, _, cx| {
                                console.update(cx, |console, cx| console.stop_allowing_writes(cx))
                            }),
                    );
                }
                right = h_flex()
                    .gap_4()
                    .flex_shrink_0()
                    .children(connection.as_ref().and_then(notice_item))
                    .child(div().max_w(px(420.)).truncate().child(tab.status()))
                    .children(server.clone());
            }
            Some(Tab::Collection(collection)) => {
                let tab = collection.read(cx);
                left = left.child(div().truncate().child(tab.collection().display()));
                // The connection's notice stays: a document tab is where
                // its warnings matter.
                right = h_flex()
                    .gap_4()
                    .flex_shrink_0()
                    .children(connection.as_ref().and_then(notice_item))
                    .children(tab.page_status())
                    .children(server.clone());
            }
            Some(Tab::Table(table)) => {
                let tab = table.read(cx);
                let name = &tab.info().table;
                left = left.child(format!("{}.{}", name.schema, name.name));
                if let Some(status) = tab.page_status() {
                    right = h_flex()
                        .gap_4()
                        .flex_shrink_0()
                        .child(status)
                        .children(server.clone());
                }
            }
            None => {}
        }
        // On production the whole bar turns amber, like the line under the
        // title bar, so the two ends of the window say it.
        let production = connection
            .as_ref()
            .is_some_and(|connection| connection.environment == Environment::Production);
        h_flex()
            .h(px(26.))
            .flex_shrink_0()
            .px_3()
            .gap_4()
            .bg(if production {
                color(theme::AMBER).opacity(0.16)
            } else {
                color(theme::TOOLBAR)
            })
            .border_t_1()
            .border_color(if production {
                color(theme::AMBER).opacity(0.5)
            } else {
                color(theme::HAIRLINE)
            })
            .text_size(px(11.5))
            // Tertiary grey falls under 4.5:1 on the amber tint.
            .text_color(color(if production {
                theme::TEXT_SECONDARY
            } else {
                theme::TEXT_TERTIARY
            }))
            .child(left.flex_1())
            .children(self.agent_queries_item(cx))
            .child(right)
            .child(crate::updates::status_item(cx))
    }

    /// How many queries agents have running, while there are any.
    fn agent_queries_item(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let label = match self.agent_queries.read(cx).running() {
            0 => return None,
            1 => "1 agent query".to_string(),
            running => format!("{running} agent queries"),
        };
        Some(
            h_flex()
                .id("agent-queries-running")
                .pressable(label.clone())
                .flex_shrink_0()
                .gap(px(5.))
                .text_color(color(theme::TEXT))
                .hover(|s| s.text_color(color(0xffffff)))
                .child(
                    Icon::new(gpui_kit::assets::IconName::Sparkles)
                        .size(px(11.))
                        .text_color(color(theme::ACCENT)),
                )
                .child(label)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.show_agent_queries(&ShowAgentQueries, window, cx)
                })),
        )
    }

    fn render_tab_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut strip = h_flex()
            .h(px(36.))
            .flex_shrink_0()
            .items_end()
            .gap(px(2.))
            .px_2()
            .bg(color(theme::TOOLBAR))
            .border_b_1()
            .border_color(color(theme::HAIRLINE));
        for (index, tab) in self.tabs.iter().enumerate() {
            let active = index == self.active;
            let title = tab.title(cx);
            let (icon, pending) = match tab {
                Tab::Query(query) => {
                    let query = query.read(cx);
                    (AppIcon::Code, query.is_dirty() || query.in_transaction())
                }
                Tab::Table(table) => (AppIcon::Table, table.read(cx).has_pending()),
                Tab::RedisKey(key) => (AppIcon::Key, key.read(cx).has_pending()),
                Tab::Collection(collection) => {
                    let collection = collection.read(cx);
                    let icon = match collection.kind() {
                        ContainerKind::View => AppIcon::Code,
                        _ => AppIcon::Table,
                    };
                    (icon, collection.has_pending())
                }
                Tab::RedisConsole(_) | Tab::DocumentConsole(_) | Tab::FileQuery(_) => {
                    (AppIcon::Code, false)
                }
                Tab::Diagram(_) => (AppIcon::Link, false),
                Tab::Activity(_) | Tab::AgentQueries(_) => (AppIcon::Activity, false),
                Tab::File(_) => (AppIcon::Table, false),
                Tab::Studio(studio) => (AppIcon::Chart, studio.read(cx).is_dirty()),
            };
            let agent_here = self.agent_tab == Some(tab.id());
            let tooltip: SharedString = match tab.connection(cx) {
                Some(connection) => format!("{title} · {}", connection.name).into(),
                None => title.clone(),
            };
            let tooltip = match tab {
                Tab::File(file) => file.read(cx).path().display().to_string().into(),
                _ => tooltip,
            };
            let tooltip = match agent_here {
                true => format!("{tooltip} · The agent is working here").into(),
                false => tooltip,
            };
            let group = SharedString::from(format!("tab-{index}"));
            strip = strip.child(
                h_flex()
                    .id(("tab", index))
                    .pressable(title.clone())
                    .group(group.clone())
                    .h(px(30.))
                    .max_w(px(240.))
                    .pl(px(12.))
                    .pr(px(8.))
                    .gap(px(8.))
                    .rounded_t(px(7.))
                    .text_size(px(12.5))
                    .when(active, |t| {
                        t.bg(color(theme::GROUND))
                            .border_1()
                            .border_b_0()
                            .border_color(color(theme::HAIRLINE))
                            .mb(px(-1.))
                            .text_color(color(theme::TEXT))
                    })
                    .when(!active, |t| {
                        t.text_color(color(theme::TEXT_TERTIARY))
                            .hover(|s| s.text_color(color(theme::TEXT)))
                    })
                    .child(Icon::new(icon).size(px(13.)).text_color(color(if active {
                        0x4da3ff
                    } else {
                        theme::TEXT_TERTIARY
                    })))
                    .child(div().truncate().child(title))
                    .when(agent_here, |t| {
                        t.child(
                            Icon::new(gpui_kit::assets::IconName::Sparkles)
                                .size(px(12.))
                                .flex_shrink_0()
                                .text_color(color(theme::ACCENT)),
                        )
                    })
                    .when(pending, |t| t.child(chrome::dot(theme::AMBER)))
                    .child(
                        div()
                            .id(("close-tab", index))
                            .size(px(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.))
                            .text_color(color(theme::TEXT_TERTIARY))
                            .when(!active, |b| {
                                b.invisible().group_hover(group.clone(), |s| s.visible())
                            })
                            .hover(|s| s.bg(color(theme::ACTIVE)).text_color(color(theme::TEXT)))
                            .child(Icon::new(IconName::Close).size(px(11.)))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close(index, window, cx);
                            })),
                    )
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(tooltip.clone())
                            .build(window, cx)
                    })
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.activate(index, window, cx)),
                    )
                    .context_menu({
                        let this = cx.entity().downgrade();
                        let count = self.tabs.len();
                        let file = match tab {
                            Tab::Query(query) => query.read(cx).file().map(PathBuf::from),
                            Tab::File(file) => Some(file.read(cx).path().to_path_buf()),
                            _ => None,
                        };
                        let table = match tab {
                            Tab::Table(table) => {
                                let tab = table.read(cx);
                                let table = &tab.info().table;
                                Some((
                                    "Copy Table Name",
                                    tab.db()
                                        .session
                                        .dialect()
                                        .quote_qualified(&table.schema, &table.name),
                                ))
                            }
                            Tab::Collection(collection) => Some((
                                "Copy Collection Name",
                                collection.read(cx).collection().display(),
                            )),
                            _ => None,
                        };
                        move |menu, _, _| {
                            let mut menu = menu
                                .item(
                                    item("Close", &this, move |this, window, cx| {
                                        this.close(index, window, cx)
                                    })
                                    .icon(IconName::Close),
                                )
                                .item(
                                    item("Close Others", &this, move |this, window, cx| {
                                        this.close_tabs(|i| i != index, window, cx)
                                    })
                                    .disabled(count < 2),
                                )
                                .item(
                                    item(
                                        "Close Tabs to the Right",
                                        &this,
                                        move |this, window, cx| {
                                            this.close_tabs(|i| i > index, window, cx)
                                        },
                                    )
                                    .disabled(index + 1 >= count),
                                )
                                .item(item("Close All", &this, |this, window, cx| {
                                    this.close_tabs(|_| true, window, cx)
                                }));
                            if let Some(file) = &file {
                                menu = menu
                                    .separator()
                                    .item(reveal(file.clone()))
                                    .item(copy("Copy Path", file.display().to_string()));
                            }
                            if let Some((label, name)) = &table {
                                menu = menu.separator().item(copy(*label, name.clone()));
                            }
                            menu
                        }
                    }),
            );
        }
        let workspace = cx.weak_entity();
        strip.child(
            h_flex().h_full().px_1().flex_shrink_0().child(
                Button::new("new-tab")
                    .ghost()
                    .small()
                    .icon(IconName::Plus)
                    .debug_selector(|| "new-tab".into())
                    .tooltip("New tab")
                    .dropdown_menu(move |menu, _, cx| {
                        // Read when the menu opens: a query needs a connection.
                        let connected = workspace
                            .upgrade()
                            .is_some_and(|view| view.read(cx).new_query_db(cx).is_some());
                        let (query, dashboard) = (workspace.clone(), workspace.clone());
                        menu.item(
                            PopupMenuItem::new("New Query")
                                .icon(AppIcon::Code)
                                .action(Box::new(NewQuery))
                                .disabled(!connected)
                                .on_click(move |_, window, cx| {
                                    query
                                        .update(cx, |this, cx| this.open_new_query(window, cx))
                                        .ok();
                                }),
                        )
                        .item(
                            PopupMenuItem::new("New Dashboard")
                                .icon(AppIcon::Chart)
                                .action(Box::new(NewDashboard))
                                .on_click(move |_, window, cx| {
                                    dashboard
                                        .update(cx, |this, cx| {
                                            this.new_dashboard(&NewDashboard, window, cx)
                                        })
                                        .ok();
                                }),
                        )
                    }),
            ),
        )
    }

    fn render_content(&self, cx: &mut Context<Self>) -> AnyElement {
        match self.tabs.get(self.active) {
            Some(Tab::Query(query)) => query.clone().into_any_element(),
            Some(Tab::Table(table)) => table.clone().into_any_element(),
            Some(Tab::RedisKey(key)) => key.clone().into_any_element(),
            Some(Tab::RedisConsole(console)) => console.clone().into_any_element(),
            Some(Tab::Collection(collection)) => collection.clone().into_any_element(),
            Some(Tab::DocumentConsole(console)) => console.clone().into_any_element(),
            Some(Tab::Diagram(diagram)) => diagram.clone().into_any_element(),
            Some(Tab::Activity(activity)) => activity.clone().into_any_element(),
            Some(Tab::AgentQueries(queries)) => queries.clone().into_any_element(),
            Some(Tab::File(file)) => file.clone().into_any_element(),
            Some(Tab::Studio(studio)) => studio.clone().into_any_element(),
            Some(Tab::FileQuery(query)) => query.clone().into_any_element(),
            None => v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_3()
                .child("Explore a data file, or open a table or saved query from the sidebar")
                .child(
                    Button::new("empty-open-file")
                        .label("Open Data File…")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_data_file(&OpenDataFile, window, cx)
                        })),
                )
                .into_any_element(),
        }
    }
}

impl DataFileTabs for WorkspaceView {
    type Tab = Tab;

    fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    fn tabs_mut(&mut self) -> &mut Vec<Tab> {
        &mut self.tabs
    }

    fn active(&self) -> usize {
        self.active
    }

    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.active = index;
        match self.tabs.get(index) {
            Some(tab) => tab.focus(window, cx),
            None => window.focus(&self.focus_handle, cx),
        }
        let selection = match self.tabs.get(index) {
            Some(Tab::Table(table)) => {
                let table = table.read(cx);
                Some((table.db().name.clone(), table.info().table.clone()))
            }
            _ => None,
        };
        let query = match self.tabs.get(index) {
            Some(Tab::Query(query)) => query.read(cx).file().map(PathBuf::from),
            _ => None,
        };
        let query = query.and_then(|path| self.relative_query(&path, cx));
        self.explorer
            .update(cx, |explorer, cx| explorer.reveal_query(query, cx));
        self.explorer.update(cx, |explorer, cx| match &selection {
            Some((connection, table)) => explorer.reveal_table(connection, Some(table), cx),
            None => explorer.reveal_table("", None, cx),
        });
        cx.notify();
    }

    fn studio_source(tab: &Tab, cx: &mut App) -> Option<(Entity<ProfilePanel>, SharedString)> {
        match tab {
            Tab::File(file) => {
                let file = file.read(cx);
                Some((file.profile.clone(), file.title()))
            }
            Tab::FileQuery(query) => {
                let query = query.read(cx);
                Some((query.profile.clone(), query.title()))
            }
            Tab::Query(query) => {
                query.update(cx, |query, cx| query.compute_profile(cx));
                let query = query.read(cx);
                Some((query.profile.clone(), query.title()))
            }
            _ => None,
        }
    }

    fn project_queries(&self, cx: &Context<Self>) -> Option<ProjectQueries> {
        Some(self.queries_for_dashboards(cx))
    }

    fn as_studio(tab: &Tab) -> Option<&Entity<Studio>> {
        if let Tab::Studio(studio) = tab {
            Some(studio)
        } else {
            None
        }
    }

    fn studio_tab(studio: Entity<Studio>) -> Tab {
        Tab::Studio(studio)
    }

    fn as_file(tab: &Tab) -> Option<&Entity<FileTab>> {
        match tab {
            Tab::File(file) => Some(file),
            _ => None,
        }
    }

    fn file_tab(file: Entity<FileTab>) -> Tab {
        Tab::File(file)
    }

    fn query_files_tab(query: Entity<FileQueryTab>) -> Tab {
        Tab::FileQuery(query)
    }
}

/// Recent projects other than the one in `root`, newest first.
/// What the connection's driver said the user should know, in amber, for
/// the status bar.
fn notice_item(connection: &ConnMeta) -> Option<gpui_kit::Div> {
    connection
        .notice
        .clone()
        .map(|notice| div().text_color(color(theme::AMBER)).child(notice))
}

/// A console's mode, for the status bar: whether it writes.
fn mode_item(writing: bool) -> gpui_kit::Div {
    let (icon, label) = mode_label(writing);
    h_flex()
        .gap(px(5.))
        .child(Icon::new(icon).size(px(11.)))
        .child(label)
}

fn mode_label(writing: bool) -> (AppIcon, &'static str) {
    match writing {
        true => (AppIcon::Pencil, "Write"),
        false => (AppIcon::Lock, "Read-only"),
    }
}

fn recent_projects_except(root: &std::path::Path) -> Vec<RecentProject> {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    recent::available()
        .into_iter()
        .filter(|project| project.path != root)
        .collect()
}

impl Focusable for WorkspaceView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for WorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Keep focus inside the workspace (closing a tab drops the focused
        // element), or window-wide shortcuts would have nowhere to go.
        if window.focused(cx).is_none() && self.palette.is_none() {
            let handle = self.focus_handle.clone();
            window.defer(cx, move |window, cx| window.focus(&handle, cx));
        }

        v_flex()
            .relative()
            .size_full()
            .key_context("Workspace")
            .pane(&self.focus_handle)
            .on_action(cx.listener(Self::close_tab))
            .on_action(cx.listener(Self::next_tab))
            .on_action(cx.listener(Self::previous_tab))
            .on_action(cx.listener(Self::new_query))
            .on_action(cx.listener(Self::new_dashboard))
            .on_action(cx.listener(Self::toggle_sidebar))
            .on_action(cx.listener(Self::toggle_agent_chat))
            .on_action(cx.listener(Self::find_in_sidebar))
            .on_action(cx.listener(Self::toggle_palette))
            .on_action(cx.listener(Self::new_connection))
            .on_action(cx.listener(Self::open_schema_diagram))
            .on_action(cx.listener(Self::show_server_activity))
            .on_action(cx.listener(Self::show_agent_queries))
            .on_action(cx.listener(Self::open_data_file))
            .on_action(cx.listener(Self::query_data_files))
            .on_action(cx.listener(Self::open_studio))
            .on_action(cx.listener(Self::close_window))
            .bg(color(theme::GROUND))
            .text_color(color(theme::TEXT))
            .text_size(px(13.))
            .child(self.render_title_bar(cx))
            // Production is marked by a thin line under the title bar.
            .when(
                self.active_connection(cx)
                    .is_some_and(|connection| connection.environment == Environment::Production),
                |root| root.child(div().h(px(2.)).flex_shrink_0().bg(color(theme::AMBER))),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .child(self.render_activity_rail(cx))
                    .when(self.sidebar_visible, |row| {
                        row.child(self.render_sidebar(cx))
                    })
                    .child(
                        v_flex()
                            .flex_1()
                            .h_full()
                            .min_w_0()
                            .child(self.render_tab_strip(cx))
                            .child(div().flex_1().min_h_0().child(self.render_content(cx))),
                    )
                    .when(self.agent_visible, |row| row.children(self.agent.clone())),
            )
            .child(self.render_status_bar(cx))
            .when_some(self.palette.clone(), |root, palette| {
                root.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .flex()
                        .justify_center()
                        .pt(px(72.))
                        .bg(gpui_kit::black().opacity(0.25))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| this.close_palette(window, cx)),
                        )
                        .child(palette),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Instant;

    use futures::executor::block_on;
    use gpui::TestAppContext;
    use gpui_kit::{AnyWindowHandle, Bounds, Point, WindowBounds, WindowOptions, size};
    use kuery_core::session::{Access, Opener, Session};

    use super::*;
    use crate::agent_levels::{Grants, Level};
    use crate::project::Project;

    mod dashboards;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kuery-workspace-{name}-{}",
            crate::project::new_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn db(dir: &Path) -> Db {
        let path = dir.join("test.sqlite");
        std::fs::write(&path, b"").unwrap();
        let opener: Opener = Arc::new(move |access| kuery_sqlite::open(&path, access));
        let session = block_on(Session::open(opener, Access::ReadWrite)).unwrap();
        Db::new(
            "local".into(),
            Environment::Development,
            session,
            "test.sqlite".into(),
            None,
        )
    }

    /// A project window with one query tab saved to `file`, edited since.
    fn open_edited_query(
        cx: &mut TestAppContext,
        dir: &Path,
        file: PathBuf,
    ) -> (AnyWindowHandle, Entity<WorkspaceView>, Entity<QueryTab>) {
        // The SQLite session answers from its own thread.
        cx.executor().allow_parking();
        let db = db(dir);
        let root = dir.to_path_buf();
        let (window, workspace) = crate::test_support::open_test_window(cx, |cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
            let model = cx.new(|_| ProjectModel {
                project: Project {
                    root,
                    name: "shop".into(),
                    workspace: None,
                    connections: Vec::new(),
                },
            });
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(1000.), px(600.)),
                    })),
                    ..Default::default()
                },
                cx,
                |window, cx| cx.new(|cx| WorkspaceView::new(model, window, cx)),
            )
        });
        let query = cx
            .update_window(window, |_, window, cx| {
                workspace.update(cx, |workspace, cx| {
                    let tab = workspace.new_query_tab(
                        db,
                        None,
                        Some("select 2;\n".into()),
                        Some(file),
                        window,
                        cx,
                    );
                    let Tab::Query(query) = &tab else {
                        unreachable!()
                    };
                    let query = query.clone();
                    query.update(cx, |query, cx| {
                        query.restore_saved_text("select 1;\n".into(), cx)
                    });
                    workspace.tabs.push(tab);
                    query
                })
            })
            .unwrap();
        cx.run_until_parked();
        (window, workspace, query)
    }

    fn close_and_save(
        cx: &mut TestAppContext,
        window: AnyWindowHandle,
        workspace: &Entity<WorkspaceView>,
    ) {
        cx.update_window(window, |_, window, cx| {
            workspace.update(cx, |workspace, cx| workspace.close(0, window, cx))
        })
        .unwrap();
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Save");
        cx.run_until_parked();
    }

    #[test]
    fn the_status_bar_says_whether_a_console_writes() {
        assert_eq!(mode_label(true).1, "Write");
        assert_eq!(mode_label(false).1, "Read-only");
    }

    #[gpui::test]
    fn acp_panel_toggles_without_changing_the_active_query(cx: &mut TestAppContext) {
        let dir = temp_dir("acp");
        let (window, workspace, query) = open_edited_query(cx, &dir, dir.join("query.sql"));
        let db = query.read_with(cx, |tab, _| tab.db().clone());
        workspace.update(cx, |view, cx| {
            view.explorer
                .update(cx, |tree, _| tree.add_test_database(db))
        });
        cx.dispatch_action(window, ToggleAgentChat);
        cx.run_until_parked();
        let panel = cx.update(|cx| {
            let workspace = workspace.read(cx);
            assert!(workspace.agent_visible);
            let (dialect, sql) = workspace.agent_sql(cx).unwrap();
            assert_eq!(dialect, "SQLite");
            assert_eq!(sql.trim(), "select 2;");
            workspace.agent.clone().unwrap()
        });
        crate::agent_panel::check_draft(&panel, window, cx);
        cx.dispatch_action(window, ToggleAgentChat);
        cx.update(|cx| assert!(!workspace.read(cx).agent_visible));
        cx.dispatch_action(window, ToggleAgentChat);
        cx.update(|cx| {
            assert_eq!(workspace.read(cx).agent.as_ref(), Some(&panel));
            assert_eq!(query.read(cx).text(cx), "select 2;\n");
        });
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    async fn agent_mentions_mix_tables_consoles_and_inactive_results(cx: &mut TestAppContext) {
        use crate::acp::Command;
        use crate::query_tab::RunQuery;
        use kuery_core::session::{RunOptions, collect};

        let dir = temp_dir("mentions");
        let (window, workspace, query) = open_edited_query(cx, &dir, dir.join("sales.sql"));
        let db = query.read_with(cx, |tab, _| tab.db().clone());
        collect(db.session.run_autocommit(
            "create table items (sku text)".into(),
            RunOptions::default(),
        ))
        .await
        .unwrap();
        let explorer = workspace.read_with(cx, |view, _| view.explorer.clone());
        explorer.update(cx, |tree, cx| {
            tree.add_test_database(db.clone());
            tree.load_test_catalog(cx);
        });
        cx.condition(&explorer, |tree, _| tree.open_tables().next().is_some())
            .await;

        cx.update_window(window, |_, window, cx| {
            query.update(cx, |tab, cx| tab.focus_editor(window, cx));
        })
        .unwrap();
        cx.run_until_parked();
        cx.dispatch_action(window, RunQuery);
        cx.condition(&query, |tab, cx| tab.agent_grid(cx).is_some())
            .await;
        let generation = query.read_with(cx, |tab, cx| tab.agent_grid(cx).unwrap().0.generation());
        let without_sql = workspace
            .read_with(cx, |ws, cx| {
                let allowed = Grants::new([(db.session_key(), Level::Write)]);
                let tab = ws.mention_tabs(&allowed, cx).next().unwrap();
                assert!(tab.snapshot(None, false, cx).is_err());
                tab.snapshot(Some(generation), false, cx).unwrap()
            })
            .await
            .unwrap();
        assert!(without_sql.get("executed_sql").is_none());
        assert_eq!(without_sql["sample"]["rows"][0][0], "2");
        let (prompts, requests) = async_channel::bounded(1);
        let panel = cx
            .update_window(window, |_, window, cx| {
                workspace.update(cx, |ws, cx| {
                    ws.open_query(
                        db.clone(),
                        Some("Other console".into()),
                        Some("select 99;".into()),
                        None,
                        window,
                        cx,
                    );
                    assert_eq!(ws.mention_tabs(&Grants::default(), cx).count(), 0);
                    let panel = ws.show_agent(window, cx);
                    panel.update(cx, |panel, cx| {
                        panel.mock_tools(&db, prompts);
                        panel.focus(window, cx);
                        cx.notify();
                    });
                    panel
                })
            })
            .unwrap();
        cx.run_until_parked();
        for (i, keys) in [
            "@ i t e m s enter",
            "@ s a l e s down enter",
            "@ r e s u l t down enter",
        ]
        .iter()
        .enumerate()
        {
            cx.simulate_keystrokes(window, keys);
            cx.condition(&panel, |panel, _| panel.context_count() == i + 1)
                .await;
            assert!(requests.is_empty());
        }
        workspace.read_with(cx, |ws, cx| {
            assert_eq!(ws.agent_sql(cx).unwrap().1, "select 99;")
        });
        // A rerun invalidates the previous sample even if the row count is unchanged.
        cx.update_window(window, |_, window, cx| {
            workspace.update(cx, |ws, cx| ws.activate(0, window, cx));
            let editor = workspace
                .read(cx)
                .agent_target(cx)
                .unwrap()
                .editor
                .upgrade()
                .unwrap();
            editor.update(cx, |editor, cx| editor.set_value("select 42;", window, cx));
        })
        .unwrap();
        cx.run_until_parked();
        cx.dispatch_action(window, RunQuery);
        cx.condition(&query, |tab, cx| {
            tab.agent_grid(cx)
                .is_some_and(|(grid, _)| grid.generation() != generation)
        })
        .await;
        cx.update_window(window, |_, window, cx| {
            workspace.update(cx, |ws, cx| ws.activate(1, window, cx));
            panel.update(cx, |panel, cx| panel.focus(window, cx));
        })
        .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes(window, "enter");
        assert!(requests.is_empty());
        cx.simulate_keystrokes(window, "@ r e s u l t down enter");
        assert_eq!(panel.read_with(cx, |panel, _| panel.context_count()), 3);
        cx.simulate_keystrokes(window, "c o m p a r e enter");
        let Command::Prompt(prompt) = requests.try_recv().unwrap() else {
            panic!()
        };
        assert!(prompt.text.starts_with("compare"));
        assert!(prompt.text.contains("@items (local · main)"));
        assert!(prompt.text.contains("sku"));
        assert!(prompt.text.contains("SQL · sales"));
        assert!(prompt.text.contains("Results · sales"));
        assert!(prompt.text.contains("executed_sql"));
        assert!(prompt.text.contains("visible_rows"));
        assert!(prompt.text.contains("select 2;"));
        assert!(prompt.text.contains("select 42;"));
        assert!(!prompt.text.contains("select 99"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    async fn agent_proposals_are_reviewed_and_undoable(cx: &mut TestAppContext) {
        use crate::mcp::Operation::ProposeEdit;
        let dir = temp_dir("proposal");
        let (window, workspace, query) = open_edited_query(cx, &dir, dir.join("query.sql"));
        cx.dispatch_action(window, ToggleAgentChat);
        cx.run_until_parked();
        let panel = workspace.read_with(cx, |ws, _| ws.agent.clone().unwrap());
        let editor = workspace.read_with(cx, |ws, cx| {
            ws.agent_target(cx).unwrap().editor.upgrade().unwrap()
        });
        let key = query.read_with(cx, |q, _| q.db().session_key());
        let run = |cx: &mut TestAppContext, original: &str, allowed: bool| {
            cx.update_window(window, |_, window, cx| {
                workspace.update(cx, |ws, cx| {
                    let permissions = if allowed {
                        Grants::new([(key.clone(), Level::Read)])
                    } else {
                        Grants::default()
                    };
                    ws.agent_operation(
                        ProposeEdit {
                            original_sql: original.into(),
                            sql: "SELECT 3\nFROM items\nLIMIT 5;\n".into(),
                        },
                        &"Test agent".into(),
                        &permissions,
                        &AgentSessions::default(),
                        window,
                        cx,
                    )
                })
            })
            .unwrap()
        };
        let before = "-- café\nSELECT 2\nFROM items\nLIMIT 1;\nSELECT 4;";
        let statement = "SELECT 2\nFROM items\nLIMIT 1";
        let start = before.find(statement).unwrap();
        let prepare = |cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, cx| {
                editor.update(cx, |editor, cx| {
                    editor.replace_all(before, window, cx);
                    editor.set_selected_range(start..start + statement.len(), cx);
                })
            })
            .unwrap();
        };
        prepare(cx);
        assert!(run(cx, statement, false).await.is_err());
        assert!(run(cx, "stale", true).await.is_err());
        assert_eq!(run(cx, statement, true).await.unwrap()["applied"], false);
        cx.run_until_parked();
        assert_eq!(query.read_with(cx, |q, cx| q.text(cx)), before);
        cx.update_window(window, |_, window, cx| {
            editor.update(cx, |editor, cx| editor.replace_all("SELECT 7", window, cx));
            panel.update(cx, |panel, cx| panel.test_review(window, cx, false));
        })
        .unwrap();
        assert_eq!(query.read_with(cx, |q, cx| q.text(cx)), "SELECT 7");
        prepare(cx);
        assert!(run(cx, statement, true).await.is_ok());
        cx.update_window(window, |_, window, cx| {
            panel.update(cx, |panel, cx| panel.test_review(window, cx, true))
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(
            query.read_with(cx, |q, cx| q.text(cx)),
            before.replace("SELECT 2", "SELECT 3")
        );
        cx.simulate_keystrokes(
            window,
            if cfg!(target_os = "macos") {
                "cmd-z"
            } else {
                "ctrl-z"
            },
        );
        cx.run_until_parked();
        assert_eq!(query.read_with(cx, |q, cx| q.text(cx)), before);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    #[ignore = "requires KUERY_TEST_PLAN_DATABASE_URL pointing to a test PostgreSQL server"]
    async fn mcp_plans_ask_before_measuring(cx: &mut TestAppContext) {
        use crate::mcp::Operation::{ExplainAnalyze, ExplainQuery};
        let url = std::env::var("KUERY_TEST_PLAN_DATABASE_URL").unwrap();
        let dir = temp_dir("mcp-plan");
        let (window, workspace, _) = open_edited_query(cx, &dir, dir.join("query.sql"));
        let opener: Opener = Arc::new(move |access| kuery_pg::open(&url, access));
        let db = Db::new(
            "pg".into(),
            Environment::Development,
            Session::open(opener, Access::ReadOnly).await.unwrap(),
            "test".into(),
            None,
        );
        workspace.update(cx, |view, cx| {
            view.explorer
                .update(cx, |tree, _| tree.add_test_database(db.clone()))
        });
        let run = |cx: &mut TestAppContext, operation| {
            cx.update_window(window, |_, window, cx| {
                workspace.update(cx, |view, cx| {
                    view.agent_operation(
                        operation,
                        &"Test agent".into(),
                        &Grants::new([(db.session_key(), Level::Write)]),
                        &AgentSessions::default(),
                        window,
                        cx,
                    )
                })
            })
            .unwrap()
        };
        let estimate = run(
            cx,
            ExplainQuery {
                connection: "pg".into(),
                sql: "SELECT 42".into(),
            },
        )
        .await
        .unwrap();
        assert!(estimate["plan"].as_str().unwrap().contains("Node Type"));
        assert_eq!(estimate["analyzed"], false);
        assert!(!cx.has_pending_prompt());
        let measure = || ExplainAnalyze {
            connection: "pg".into(),
            sql: "SELECT 42".into(),
        };
        let refused = run(cx, measure());
        cx.simulate_prompt_answer("Cancel");
        assert!(refused.await.is_err());
        let approved = run(cx, measure());
        cx.simulate_prompt_answer("Run and Measure");
        let result = approved.await.unwrap();
        assert!(result["plan"].as_str().unwrap().contains("Actual Rows"));
        assert_eq!(result["analyzed"], true);
        for sql in [
            "SELECT 1; SELECT 2",
            "DELETE FROM test",
            "WITH deleted AS (DELETE FROM test RETURNING *) SELECT * FROM deleted",
        ] {
            assert!(
                run(
                    cx,
                    ExplainAnalyze {
                        connection: "pg".into(),
                        sql: sql.into()
                    }
                )
                .await
                .is_err()
            );
            assert!(!cx.has_pending_prompt());
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[gpui::test]
    async fn inline_agent_reuses_a_separate_session_without_mcp(cx: &mut TestAppContext) {
        // Exercise the production process and event loop without a provider account.
        let code = r#"
import json
def read():
    return json.loads(input())
def send(**fields):
    print(json.dumps(dict(jsonrpc="2.0",**fields)),flush=True)
init=read()
assert init["method"]=="initialize"
send(id=init["id"],result=dict(protocolVersion=1,agentCapabilities={}))
new=read()
assert new["method"]=="session/new" and not new["params"]["mcpServers"]
send(id=new["id"],result=dict(sessionId="inline"))
for i in range(2):
    req=read()
    assert req["method"]=="session/prompt" and req["params"]["sessionId"]=="inline"
    assert req["params"]["prompt"][0]["text"]==str(i)
    send(method="session/update",params=dict(sessionId="inline",update=dict(
        sessionUpdate="agent_message_chunk",content=dict(type="text",text=json.dumps({"insert":"FROM items"})))))
    send(id=req["id"],result=dict(stopReason="end_turn"))
input()
"#;
        let command = serde_json::json!({"command":"python3","args":["-c",code]}).to_string();
        let dir = temp_dir("inline-wire");
        let (window, ws, query) = open_edited_query(cx, &dir, dir.join("test.sql"));
        let db = query.read_with(cx, |query, _| query.db().clone());
        cx.dispatch_action(window, ToggleAgentChat);
        cx.run_until_parked();
        let panel = ws.read_with(cx, |ws, _| ws.agent.clone().unwrap());
        let client = panel.update(cx, |_, cx| {
            crate::completion::InlineClient::start(&db, command, dir.clone(), cx)
        });
        for i in 0..2 {
            let raw = client.request(i.to_string()).unwrap().await.unwrap();
            let data: serde_json::Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(data["insert"], "FROM items");
        }
        drop(client);
        cx.run_until_parked();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn inline_sql_uses_tab_escape_and_cancels_stale_requests(cx: &mut TestAppContext) {
        use crate::acp::{Command, Event};
        use agent_client_protocol::schema::v1::StopReason;
        let dir = temp_dir("inline");
        let (window, ws, query) = open_edited_query(cx, &dir, dir.join("test.sql"));
        let db = query.read_with(cx, |q, _| q.db().clone());
        ws.update(cx, |ws, cx| {
            ws.explorer
                .update(cx, |tree, _| tree.add_test_database(db.clone()))
        });
        cx.dispatch_action(window, ToggleAgentChat);
        cx.run_until_parked();
        let panel = ws.read_with(cx, |ws, _| ws.agent.clone().unwrap());
        crate::agent_panel::check_draft(&panel, window, cx);
        let (commands, output) = panel.update(cx, |panel, cx| panel.mock_inline(&db, cx));
        cx.dispatch_action(window, ToggleAgentChat);
        cx.update_window(window, |_, window, cx| {
            let editor = ws
                .read(cx)
                .agent_target(cx)
                .unwrap()
                .editor
                .upgrade()
                .unwrap();
            editor.update(cx, |editor, cx| {
                editor.focus(window, cx);
                editor.set_value("SELECT", window, cx);
                editor.set_selected_range(6..6, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        let tick = |cx: &mut TestAppContext, ms| {
            cx.executor().advance_clock(Duration::from_millis(ms));
            cx.run_until_parked();
        };
        let respond = |insert: &str| {
            let text = serde_json::json!({"insert":insert}).to_string();
            output.try_send(Event::Text(text[..4].into())).unwrap();
            output.try_send(Event::Text(text[4..].into())).unwrap();
            output
                .try_send(Event::Finished(StopReason::EndTurn))
                .unwrap();
        };
        cx.simulate_keystrokes(window, "space");
        tick(cx, 500);
        assert!(commands.is_empty());
        tick(cx, 300);
        let Command::Prompt(mut first) = commands.try_recv().unwrap() else {
            panic!()
        };
        assert!(first.text.contains("SELECT "));
        assert!(first.text.contains("SQLite"));
        cx.simulate_keystrokes(window, "*");
        cx.run_until_parked();
        assert_eq!(first.cancel.try_recv().unwrap(), Some(()));
        respond("stale");
        tick(cx, 800);
        assert!(matches!(commands.try_recv(), Ok(Command::Prompt(_))));
        respond(" FROM rejected");
        cx.run_until_parked();
        cx.simulate_keystrokes(window, "escape space");
        tick(cx, 800);
        assert!(matches!(commands.try_recv(), Ok(Command::Prompt(_))));
        respond("FROM items");
        cx.run_until_parked();
        assert_eq!(query.read_with(cx, |q, cx| q.text(cx)), "SELECT * ");
        cx.simulate_keystrokes(window, "tab");
        cx.run_until_parked();
        assert_eq!(
            query.read_with(cx, |q, cx| q.text(cx)),
            "SELECT * FROM items"
        );
        cx.simulate_keystrokes(
            window,
            if cfg!(target_os = "macos") {
                "cmd-z"
            } else {
                "ctrl-z"
            },
        );
        cx.run_until_parked();
        assert_eq!(query.read_with(cx, |q, cx| q.text(cx)), "SELECT * ");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn agent_shortcuts_append_the_selection_without_sending(cx: &mut TestAppContext) {
        use crate::query_tab::{AgentExplain, AgentFix, AgentOptimize, AgentRefactor};
        let dir = temp_dir("agent-actions");
        let (window, workspace, query) = open_edited_query(cx, &dir, dir.join("query.sql"));
        let focus = |cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, cx| {
                query.update(cx, |tab, cx| tab.focus_editor(window, cx));
                let target = workspace.read(cx).agent_target(cx).unwrap();
                target
                    .editor
                    .upgrade()
                    .unwrap()
                    .update(cx, |editor, cx| editor.set_selected_range(0..6, cx));
            })
            .unwrap();
            cx.run_until_parked();
        };
        focus(cx);
        cx.dispatch_action(window, AgentExplain);
        focus(cx);
        cx.dispatch_action(window, AgentOptimize);
        focus(cx);
        cx.dispatch_action(window, AgentFix);
        focus(cx);
        cx.dispatch_action(window, AgentRefactor);
        cx.run_until_parked();
        workspace.read_with(cx, |ws, cx| {
            assert!(ws.agent_visible);
            let draft = ws.agent.as_ref().unwrap().read(cx).test_draft(cx);
            assert_eq!(draft.matches("```sql\nselect\n```").count(), 4);
            for verb in ["Explain", "Optimize", "Find errors", "Refactor"] {
                assert!(draft.contains(verb));
            }
            assert_eq!(query.read(cx).text(cx), "select 2;\n");
        });
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    async fn mcp_catalog_and_migration_drafts_are_scoped_to_shared_connections(
        cx: &mut TestAppContext,
    ) {
        use crate::mcp::{Operation::*, TableArgs};
        use kuery_core::session::{RunOptions, collect};
        let dir = temp_dir("mcp-catalog");
        let other = temp_dir("mcp-target");
        let (window, workspace, query) = open_edited_query(cx, &dir, dir.join("query.sql"));
        let source = query.read_with(cx, |tab, _| tab.db().clone());
        let mut target = db(&other);
        target.name = "target".into();
        for (db, sql) in [
            (
                &source,
                "create table items (id integer primary key, name text)",
            ),
            (
                &source,
                "create table orders (item integer references items(id) on delete cascade)",
            ),
            (&source, "create index ix_orders on orders(item)"),
            (
                &target,
                "create table items (id integer primary key, price real)",
            ),
        ] {
            collect(db.session.run_autocommit(sql.into(), RunOptions::default()))
                .await
                .unwrap();
        }
        workspace.update(cx, |view, cx| {
            view.explorer.update(cx, |tree, _| {
                tree.add_test_database(source.clone());
                tree.add_test_database(target.clone());
            })
        });
        let run = |cx: &mut TestAppContext, op, access: usize| {
            cx.update_window(window, |_, window, cx| {
                workspace.update(cx, |view, cx| {
                    view.agent_operation(
                        op,
                        &"Test agent".into(),
                        &Grants::new(
                            [&source, &target][..access]
                                .iter()
                                .map(|db| (db.session_key(), Level::Structure)),
                        ),
                        &AgentSessions::default(),
                        window,
                        cx,
                    )
                })
            })
            .unwrap()
        };
        let args = TableArgs {
            connection: "local".into(),
            schema: "main".into(),
            table: "orders".into(),
        };
        let compare = CompareSchemas {
            source_connection: "local".into(),
            source_schema: "main".into(),
            target_connection: "target".into(),
            target_schema: "main".into(),
            after_table: None,
        };
        let script = "alter table orders add column qty integer;";
        let migration = ProposeMigration {
            connection: "local".into(),
            sql: script.into(),
        };
        for op in [
            ListIndexes(args.clone()),
            ListConstraints(args.clone()),
            GetRelationships(args.clone()),
            GetTableStats(args.clone()),
            GetTableDdl(args.clone()),
            migration.clone(),
        ] {
            assert!(run(cx, op, 0).await.is_err());
        }
        assert!(!cx.has_pending_prompt());
        assert!(run(cx, compare.clone(), 1).await.is_err());
        let result = run(cx, compare, 2).await.unwrap();
        assert_eq!(
            result["differences"][0]["changed"]["columns"]["source"][1]["name"],
            "name"
        );
        assert_eq!(result["differences"][1]["table"], "orders");
        assert!(result["differences"][1]["target_kind"].is_null());
        let indexes = run(cx, ListIndexes(args.clone()), 1).await.unwrap();
        assert_eq!(indexes["indexes"][0]["name"], "ix_orders");
        let constraints = run(cx, ListConstraints(args.clone()), 1).await.unwrap();
        assert_eq!(constraints["constraints"][0]["kind"], "FOREIGN KEY");
        let keys = run(cx, GetRelationships(args.clone()), 1).await.unwrap();
        assert_eq!(keys["relationships"][0]["to_table"], "items");
        assert_eq!(keys["relationships"][0]["on_delete"], "CASCADE");
        let stats = run(cx, GetTableStats(args.clone()), 1).await.unwrap();
        assert_eq!(stats["columns"], 1);
        assert_eq!(stats["indexes"], 1);
        let ddl = run(cx, GetTableDdl(args.clone()), 1).await.unwrap();
        assert!(ddl["ddl"].as_str().unwrap().contains("references items"));
        assert_eq!(ddl["source"], "native");
        let cancel = run(cx, migration.clone(), 1);
        cx.simulate_prompt_answer("Cancel");
        assert!(cancel.await.is_err());
        assert_eq!(workspace.read_with(cx, |ws, _| ws.tabs.len()), 1);
        let open = run(cx, migration, 1);
        cx.simulate_prompt_answer("Open Draft");
        assert_eq!(open.await.unwrap()["executed"], false);
        workspace.read_with(cx, |ws, cx| {
            let Tab::Query(tab) = &ws.tabs[ws.active] else {
                panic!()
            };
            assert_eq!(tab.read(cx).text(cx), script);
            assert!(tab.read(cx).mode_status().starts_with("Read-only"));
        });
        assert_eq!(run(cx, GetTableStats(args), 1).await.unwrap()["columns"], 1);
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(other);
    }

    #[gpui::test]
    async fn the_agent_reads_studio_and_shows_an_approved_view(cx: &mut TestAppContext) {
        use crate::commands::OpenStudio;
        use crate::data_file_tabs::DataFileTabs as _;
        use crate::mcp::Operation::*;

        let dir = temp_dir("mcp-studio");
        let (window, workspace, _) = open_edited_query(cx, &dir, dir.join("query.sql"));
        let run = |cx: &mut TestAppContext, operation| {
            cx.update_window(window, |_, window, cx| {
                workspace.update(cx, |view, cx| {
                    view.agent_operation(
                        operation,
                        &"Test agent".into(),
                        &Grants::default(),
                        &AgentSessions::default(),
                        window,
                        cx,
                    )
                })
            })
            .unwrap()
        };
        let wait = |cx: &mut TestAppContext, done: &dyn Fn(&mut TestAppContext) -> bool| {
            for _ in 0..500 {
                cx.run_until_parked();
                if done(cx) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("timed out");
        };
        // The query tab is active: there is no Studio to read.
        assert!(run(cx, ReadStudio {}).await.is_err());

        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../site/public/examples");
        cx.update_window(window, |_, window, cx| {
            workspace.update(cx, |view, cx| {
                view.open_data_path(examples.join("orders.csv"), window, cx)
            })
        })
        .unwrap();
        // Visualize opens once the file's rows are in.
        wait(cx, &|cx| {
            cx.update_window(window, |_, window, cx| {
                workspace.update(cx, |view, cx| {
                    if matches!(view.tabs.get(view.active), Some(Tab::File(_))) {
                        view.open_studio(&OpenStudio, window, cx);
                    }
                    matches!(view.tabs.get(view.active), Some(Tab::Studio(studio))
                        if studio.read(cx).status().contains("6 rows"))
                })
            })
            .unwrap()
        });

        let state = run(cx, ReadStudio {}).await.unwrap();
        assert_eq!(state["rows"], 6);
        let fields = state["fields"].as_array().unwrap();
        assert!(
            fields.contains(&serde_json::json!({"name":"revenue","kind":"integer"})),
            "{fields:?}"
        );
        assert_eq!(state["sample"]["rows"].as_array().unwrap().len(), 6);

        let propose = |view: &str| ProposeStudioView { view: view.into() };
        for bad in [
            "not json",
            r#"{"chart":"bars","group":{"name":"missing","occurrence":0},"period":null,"split":null,"measures":[{"type":"rows"}],"filters":[]}"#,
            r#"{"relationships":[{"source":"regions.csv","file":true,"left":"region","right":"region","join":"Left"}],"chart":"bars","group":{"name":"region","occurrence":0},"period":null,"split":null,"measures":[{"type":"rows"}],"filters":[]}"#,
        ] {
            assert!(run(cx, propose(bad)).await.is_err(), "{bad}");
            assert!(!cx.has_pending_prompt());
        }

        let dashboard =
            std::fs::read_to_string(examples.join("orders-dashboard.kuery.json")).unwrap();
        let declined = run(cx, propose(&dashboard));
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        assert!(declined.await.is_err());

        let shown = run(cx, propose(&dashboard));
        cx.run_until_parked();
        cx.simulate_prompt_answer("Show View");
        let mut shown = shown;
        let answer = loop {
            cx.run_until_parked();
            if let Some(answer) = futures::FutureExt::now_or_never(&mut shown) {
                break answer;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        assert_eq!(
            answer.unwrap(),
            serde_json::json!({"applied":true,"charts":4,"dashboard":true})
        );
        let state = run(cx, ReadStudio {}).await.unwrap();
        assert_eq!(state["page"], "dashboard");
        assert_eq!(state["view"]["charts"].as_array().unwrap().len(), 4);
    }

    /// Counts forever: it ends only cancelled, or at the 30-second limit.
    const ENDLESS: &str =
        "with recursive n(i) as (select 1 union all select i + 1 from n) select count(*) from n";

    /// Well before that limit.
    const SOON: Duration = Duration::from_secs(10);

    /// An agent chat with tools on a database open in the sidebar.
    fn open_agent_chat(
        cx: &mut TestAppContext,
        dir: &Path,
    ) -> (
        AnyWindowHandle,
        Entity<WorkspaceView>,
        Entity<AgentPanel>,
        Db,
        async_channel::Receiver<crate::acp::Command>,
    ) {
        let (window, workspace, query) = open_edited_query(cx, dir, dir.join("query.sql"));
        let db = query.read_with(cx, |tab, _| tab.db().clone());
        workspace.update(cx, |view, cx| {
            view.explorer
                .update(cx, |tree, _| tree.add_test_database(db.clone()))
        });
        cx.dispatch_action(window, ToggleAgentChat);
        cx.run_until_parked();
        let panel = workspace.read_with(cx, |ws, _| ws.agent.clone().unwrap());
        let (prompts, requests) = async_channel::bounded(1);
        panel.update(cx, |panel, _| panel.mock_tools(&db, prompts));
        (window, workspace, panel, db, requests)
    }

    fn query_local(sql: &str) -> crate::mcp::Operation {
        crate::mcp::Operation::QuerySql {
            connection: "local".into(),
            sql: sql.into(),
        }
    }

    /// The agent calls a tool.
    fn call(
        calls: &async_channel::Sender<crate::mcp::Call>,
        operation: crate::mcp::Operation,
    ) -> futures::channel::oneshot::Receiver<crate::mcp::Answer> {
        let (reply, response) = futures::channel::oneshot::channel();
        let call = crate::mcp::Call {
            operation,
            tool: None,
            reply,
        };
        calls.try_send(call).unwrap();
        response
    }

    /// Lets what was asked reach the database's thread.
    fn let_it_run(cx: &mut TestAppContext) {
        for _ in 0..20 {
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[gpui::test]
    async fn stopping_the_agent_stops_its_query_and_no_other(cx: &mut TestAppContext) {
        use kuery_core::session::{Event, RunOptions};
        let dir = temp_dir("agent-stop");
        let (window, _, panel, db, requests) = open_agent_chat(cx, &dir);
        let turn = |cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, cx| {
                panel.update(cx, |panel, cx| panel.test_turn(&requests, window, cx))
            })
            .unwrap()
        };

        // The user's own query keeps the connection's session busy.
        let own = db
            .session
            .run_read_only(ENDLESS.into(), RunOptions::default());
        let started = Instant::now();
        let calls = turn(cx);
        let schemas = call(
            &calls,
            crate::mcp::Operation::ListSchemas {
                connection: "local".into(),
            },
        );
        assert!(schemas.await.unwrap().is_ok());

        // Stop.
        let mut slow = call(&calls, query_local(ENDLESS));
        let_it_run(cx);
        assert_eq!(slow.try_recv(), Ok(None), "the query has no rows yet");
        cx.update_window(window, |_, window, cx| {
            panel.update(cx, |panel, cx| panel.test_stop(window, cx))
        })
        .unwrap();
        let calls = turn(cx);
        let next = call(&calls, query_local("select 7")).await.unwrap();
        assert_eq!(next.unwrap()["rows"][0][0], "7");

        // The agent cancels its request, running or still opening.
        let slow = call(&calls, query_local(ENDLESS));
        let_it_run(cx);
        drop(slow);
        drop(call(&calls, query_local(ENDLESS)));
        let next = call(&calls, query_local("select 8")).await.unwrap();
        assert_eq!(next.unwrap()["rows"][0][0], "8");

        // Rows enough, and then none for as long as it runs.
        let capped = "with recursive n(i) as (select 1 union all select i + 1 from n) \
                      select i from n where i <= 101";
        let sample = call(&calls, query_local(capped)).await.unwrap().unwrap();
        assert_eq!(sample["rows"].as_array().unwrap().len(), 100);
        let next = call(&calls, query_local("select 9")).await.unwrap();
        assert_eq!(next.unwrap()["rows"][0][0], "9");

        // Disconnect.
        let session = panel.read_with(cx, |panel, _| panel.test_sessions().opened(&db));
        let _slow = call(&calls, query_local(ENDLESS));
        let_it_run(cx);
        panel.update(cx, |panel, _| panel.test_disconnect());
        session.overview().await.unwrap();
        assert!(
            started.elapsed() < SOON,
            "the server went on: {:?}",
            started.elapsed()
        );

        let ended = std::iter::from_fn(|| own.try_recv().ok())
            .any(|event| matches!(event, Event::Finished(_) | Event::Failed(_)));
        assert!(!ended, "the user's query was stopped");
        db.session.cancel();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The state of every agent query, the oldest first.
    fn agent_states(
        workspace: &Entity<WorkspaceView>,
        cx: &mut TestAppContext,
    ) -> Vec<crate::agent_queries::State> {
        workspace.update(cx, |view, cx| {
            view.agent_queries.update(cx, |queries, cx| {
                queries.sync(cx);
                let mut all: Vec<_> = queries.live().iter().chain(queries.finished()).collect();
                all.sort_by_key(|query| query.id);
                all.iter().map(|query| query.state()).collect()
            })
        })
    }

    #[gpui::test]
    async fn cancelling_an_agent_query_leaves_the_turn_and_the_others(cx: &mut TestAppContext) {
        use crate::agent_queries::{CANCELLED_BY_USER, State::*};
        let dir = temp_dir("agent-cancel-one");
        let (window, workspace, panel, db, requests) = open_agent_chat(cx, &dir);
        let calls = cx
            .update_window(window, |_, window, cx| {
                panel.update(cx, |panel, cx| panel.test_turn(&requests, window, cx))
            })
            .unwrap();
        let started = Instant::now();
        let (reply, slow) = futures::channel::oneshot::channel();
        calls
            .try_send(crate::mcp::Call {
                operation: query_local(ENDLESS),
                tool: Some("query_sql".into()),
                reply,
            })
            .unwrap();
        let_it_run(cx);

        // Another conversation: one runs, and one waits its turn behind it.
        let other = AgentSessions::default();
        let run = |cx: &mut TestAppContext, sql: &str| {
            cx.update_window(window, |_, window, cx| {
                workspace.update(cx, |view, cx| {
                    let (agent, allowed) = (
                        "Other agent".into(),
                        Grants::new([(db.session_key(), Level::Write)]),
                    );
                    view.agent_operation(query_local(sql), &agent, &allowed, &other, window, cx)
                })
            })
            .unwrap()
        };
        let mut running = run(cx, ENDLESS);
        let_it_run(cx);
        let queued = run(cx, "select 2");
        let_it_run(cx);
        assert_eq!(agent_states(&workspace, cx), [Running, Running, Queued]);

        // From the tool call in the chat.
        panel.update(cx, |panel, cx| panel.test_cancel_call(cx));
        assert_eq!(slow.await.unwrap(), Err(CANCELLED_BY_USER.into()));
        assert!(started.elapsed() < SOON);
        assert_eq!(agent_states(&workspace, cx), [Cancelled, Running, Queued]);
        assert!(futures::poll!(&mut running).is_pending());
        // The turn goes on.
        let next = call(&calls, query_local("select 7")).await.unwrap();
        assert_eq!(next.unwrap()["rows"][0][0], "7");

        // From the list, and what waited behind it runs.
        workspace.update(cx, |view, cx| {
            view.agent_queries.update(cx, |queries, cx| {
                let id = queries.live()[0].id;
                assert!(queries.live()[0].elapsed().is_some());
                queries.cancel(id, cx)
            })
        });
        assert_eq!(running.await, Err(CANCELLED_BY_USER.into()));
        assert_eq!(queued.await.unwrap()["rows"][0][0], "2");
        assert_eq!(
            agent_states(&workspace, cx),
            [Cancelled, Cancelled, Done, Done]
        );

        // Stopping the chat ends its entry too, once the database stopped.
        let _slow = call(&calls, query_local(ENDLESS));
        let_it_run(cx);
        assert_eq!(agent_states(&workspace, cx)[4], Running);
        cx.update_window(window, |_, window, cx| {
            panel.update(cx, |panel, cx| panel.test_stop(window, cx))
        })
        .unwrap();
        let_it_run(cx);
        assert_eq!(agent_states(&workspace, cx)[4], Cancelled);
        assert!(started.elapsed() < SOON);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    async fn an_approved_write_is_listed_and_outlives_the_chat(cx: &mut TestAppContext) {
        use crate::agent_queries::{CANCELLED_BY_USER, State::*};
        use kuery_core::session::{RunOptions, collect};
        let dir = temp_dir("agent-write-list");
        let (window, workspace, _, db, _) = open_agent_chat(cx, &dir);
        let create = "create table items (id integer)";
        collect(
            db.session
                .run_autocommit(create.into(), RunOptions::default()),
        )
        .await
        .unwrap();
        let sessions = AgentSessions::default();
        let write = |cx: &mut TestAppContext, sql: &str| {
            cx.update_window(window, |_, window, cx| {
                workspace.update(cx, |view, cx| {
                    let operation = crate::mcp::Operation::RequestWrite {
                        connection: "local".into(),
                        sql: sql.into(),
                    };
                    let (agent, allowed) = (
                        "Agent".into(),
                        Grants::new([(db.session_key(), Level::Write)]),
                    );
                    view.agent_operation(operation, &agent, &allowed, &sessions, window, cx)
                })
            })
            .unwrap()
        };
        let tab = |id: u64, cx: &mut TestAppContext| {
            workspace.read_with(cx, |view, cx| {
                let queries = view.agent_queries.read(cx);
                let tab = queries.get(id).unwrap().tab.clone();
                tab.and_then(|tab| tab.upgrade())
            })
        };

        let denied = write(cx, "insert into items values (1)");
        assert_eq!(agent_states(&workspace, cx), [Approval]);
        cx.simulate_prompt_answer("Cancel");
        assert!(denied.await.is_err());
        assert_eq!(agent_states(&workspace, cx), [Cancelled]);

        let done = write(cx, "insert into items values (1)");
        cx.simulate_prompt_answer("Run in Transaction");
        assert_eq!(done.await.unwrap()["affected"], 1);
        assert_eq!(agent_states(&workspace, cx), [Cancelled, Done]);
        let query = tab(2, cx).unwrap();
        assert!(query.read_with(cx, |query, _| query.in_transaction()));
        let rollback = query.update(cx, |query, cx| query.end_transaction(false, cx));
        rollback.await.unwrap();

        // The chat stops; the write does not, until the user cancels it.
        let endless = "insert into items with recursive n(i) as \
                       (select 1 union all select i + 1 from n) select i from n where i < 0";
        let started = Instant::now();
        let slow = write(cx, endless);
        cx.simulate_prompt_answer("Run in Transaction");
        let_it_run(cx);
        drop(slow);
        let_it_run(cx);
        assert_eq!(agent_states(&workspace, cx)[2], Running);
        let query = tab(3, cx).unwrap();
        assert!(query.read_with(cx, |query, _| query.is_running()));
        let cancel = |id: u64, cx: &mut TestAppContext| {
            workspace.update(cx, |view, cx| {
                view.agent_queries
                    .update(cx, |queries, cx| queries.cancel(id, cx))
            })
        };
        cancel(3, cx);
        assert_eq!(agent_states(&workspace, cx)[2], Cancelling);
        let_it_run(cx);
        assert_eq!(agent_states(&workspace, cx)[2], Cancelled);
        assert!(!query.read_with(cx, |query, _| query.is_running()));
        let rollback = query.update(cx, |query, cx| query.end_transaction(false, cx));
        let _ = rollback.await;

        // With the chat there, it is told who cancelled it.
        let slow = write(cx, endless);
        cx.simulate_prompt_answer("Run in Transaction");
        let_it_run(cx);
        cancel(4, cx);
        assert_eq!(slow.await, Err(CANCELLED_BY_USER.into()));
        assert!(started.elapsed() < SOON);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    async fn trying_a_message_again_asks_again_before_each_write(cx: &mut TestAppContext) {
        use crate::agent_queries::State::*;
        use kuery_core::session::{RunOptions, collect};
        let dir = temp_dir("agent-retry-write");
        let (window, workspace, panel, db, requests) = open_agent_chat(cx, &dir);
        let create = "create table items (id integer)";
        collect(
            db.session
                .run_autocommit(create.into(), RunOptions::default()),
        )
        .await
        .unwrap();
        panel.update(cx, |panel, cx| panel.test_level(&db, Level::Write, cx));
        let write = || crate::mcp::Operation::RequestWrite {
            connection: "local".into(),
            sql: "insert into items values (1)".into(),
        };
        let calls = cx
            .update_window(window, |_, window, cx| {
                panel.update(cx, |panel, cx| panel.test_turn(&requests, window, cx))
            })
            .unwrap();
        let first = call(&calls, write());
        let_it_run(cx);
        cx.simulate_prompt_answer("Run in Transaction");
        assert_eq!(first.await.unwrap().unwrap()["affected"], 1);
        assert_eq!(agent_states(&workspace, cx), [Done]);

        let calls = cx
            .update_window(window, |_, window, cx| {
                panel.update(cx, |panel, cx| panel.test_retry(&requests, window, cx))
            })
            .unwrap();
        let_it_run(cx);
        assert!(!cx.has_pending_prompt(), "nothing runs by itself");
        let again = call(&calls, write());
        let_it_run(cx);
        assert_eq!(agent_states(&workspace, cx), [Done, Approval]);
        cx.simulate_prompt_answer("Cancel");
        assert!(again.await.unwrap().is_err());
        assert_eq!(agent_states(&workspace, cx), [Done, Cancelled]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    async fn every_tool_follows_the_level_of_its_connection(cx: &mut TestAppContext) {
        use crate::agent_levels::{Need, Rule};
        use crate::mcp::Operation;
        use kuery_core::session::{RunOptions, collect};
        let dir = temp_dir("agent-levels");
        let (window, workspace, _, db, _) = open_agent_chat(cx, &dir);
        let create = "create table items (id integer)";
        collect(
            db.session
                .run_autocommit(create.into(), RunOptions::default()),
        )
        .await
        .unwrap();
        let sessions = AgentSessions::default();
        let run = |cx: &mut TestAppContext, operation: Operation, level: Level| {
            cx.update_window(window, |_, window, cx| {
                workspace.update(cx, |view, cx| {
                    let grants = Grants::new([(db.session_key(), level)]);
                    let agent = "Agent".into();
                    view.agent_operation(operation, &agent, &grants, &sessions, window, cx)
                })
            })
            .unwrap()
        };
        for level in Level::ALL {
            for tool in crate::mcp::tools() {
                let mut args = serde_json::Map::new();
                for field in tool.input_schema["required"].as_array().unwrap() {
                    let field = field.as_str().unwrap();
                    let value = match (field, tool.name.as_ref()) {
                        ("sql", "request_write") => "insert into items values (1)",
                        ("sql", _) => "select 1",
                        ("original_sql", _) => "select 2;\n",
                        ("table", _) => "items",
                        (field, _) if field.contains("schema") => "main",
                        ("view", _) => "{}",
                        _ => "local",
                    };
                    args.insert(field.into(), value.into());
                }
                let wire = serde_json::json!({"name": tool.name, "arguments": args});
                // As a direct call, whatever tools/list said.
                let operation: Operation = serde_json::from_value(wire).unwrap();
                let (name, need) = operation.need();
                // These need a result or a Visualize tab: see the tests after
                // this one.
                if name.contains("studio") || name == "cross_dashboard_queries" {
                    continue;
                }
                // Each tab tool gets a tab of the agent's own.
                let mut operation = operation;
                if let Operation::ShowTab { tab }
                | Operation::ReadTab { tab }
                | Operation::WriteTab { tab, .. }
                | Operation::RunTab { tab }
                | Operation::CloseTab { tab } = &mut operation
                {
                    let open = Operation::OpenQuery {
                        connection: "local".into(),
                        sql: "select 1".into(),
                    };
                    let opened = run(cx, open, level).await.unwrap();
                    *tab = opened["tab"].as_str().unwrap().into();
                }
                // What takes the editor's SQL needs its tab in front.
                workspace.update(cx, |view, _| view.active = 0);
                let rule = level.rule(need);
                let case = format!("{name} at {}", level.label());

                let forwarded = Operation::AgentPermission(Box::new(operation.clone()));
                let forwarded = run(cx, forwarded, level).await;
                assert_eq!(forwarded.is_ok(), rule != Rule::Refuse, "{case}");
                assert!(!cx.has_pending_prompt(), "asked twice: {case}");

                let mut answer = run(cx, operation, level);
                cx.run_until_parked();
                let asks = rule == Rule::Ask && need != Need::Measure;
                assert!(!asks || cx.has_pending_prompt(), "{case}");
                if cx.has_pending_prompt() {
                    assert!(asks || name == "propose_migration", "{case}");
                    assert!(futures::poll!(&mut answer).is_pending());
                    cx.simulate_prompt_answer("Cancel");
                }
                let refused = answer
                    .await
                    .is_err_and(|error| error.contains(&format!("to \"{}\"", level.label())));
                assert_eq!(refused, rule == Rule::Refuse, "{case}");
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    async fn the_agent_works_in_its_own_tabs_and_leaves_the_user_s_alone(cx: &mut TestAppContext) {
        use crate::mcp::Operation::{self, *};
        let dir = temp_dir("agent-tabs");
        let (window, workspace, panel, _, requests) = open_agent_chat(cx, &dir);
        let calls = cx
            .update_window(window, |_, window, cx| {
                panel.update(cx, |panel, cx| panel.test_turn(&requests, window, cx))
            })
            .unwrap();
        let run = |operation: Operation| call(&calls, operation);
        let works_in = |cx: &mut TestAppContext| {
            workspace.read_with(cx, |view, cx| view.agent_works_in(cx).map(String::from))
        };
        let write = |tab: &str, sql: &str| WriteTab {
            tab: tab.into(),
            sql: sql.into(),
        };

        // The user's tab can be listed and read, and nothing else.
        let listed = run(ListTabs {}).await.unwrap().unwrap();
        assert_eq!(listed["tabs"][0]["connection"], "local");
        assert_eq!(listed["tabs"][0]["opened_by_agent"], false);
        let theirs = listed["tabs"][0]["tab"].as_str().unwrap().to_owned();
        assert_eq!(works_in(cx), None);
        let read = run(ReadTab {
            tab: theirs.clone(),
        });
        assert_eq!(read.await.unwrap().unwrap()["sql"], "select 2;\n");
        assert_eq!(works_in(cx).as_deref(), Some("query"));
        for operation in [
            write(&theirs, "select 3"),
            RunTab {
                tab: theirs.clone(),
            },
            CloseTab {
                tab: theirs.clone(),
            },
        ] {
            let refused = run(operation).await.unwrap().unwrap_err();
            assert!(refused.contains("did not open"), "{refused}");
        }

        // Its own tab opens in front, without taking the keyboard from the chat.
        let opened = run(OpenQuery {
            connection: "local".into(),
            sql: "select 1".into(),
        });
        let opened = opened.await.unwrap().unwrap();
        let own = opened["tab"].as_str().unwrap().to_owned();
        cx.update_window(window, |_, window, cx| {
            assert!(panel.read(cx).is_typing(window, cx))
        })
        .unwrap();
        let title = works_in(cx).unwrap();
        assert_ne!(title, "query");

        // It goes on there while the user looks at another tab.
        run(ShowTab { tab: theirs }).await.unwrap().unwrap();
        let sql = "select 7 as n where 1 = 0";
        run(write(&own, sql)).await.unwrap().unwrap();
        let empty = run(RunTab { tab: own.clone() }).await.unwrap().unwrap();
        assert_eq!(empty["rows"], serde_json::json!([]));
        run(write(&own, "select 7 as n")).await.unwrap().unwrap();
        let ran = run(RunTab { tab: own.clone() }).await.unwrap().unwrap();
        assert_eq!(ran["rows"], serde_json::json!([["7"]]));
        assert_eq!(works_in(cx).as_deref(), Some(title.as_str()));
        let query = workspace.read_with(cx, |view, cx| {
            assert_eq!(view.active, 0);
            let Tab::Query(query) = &view.tabs[1] else {
                panic!()
            };
            assert!(!query.read(cx).is_dirty());
            assert!(query.read(cx).agent_grid(cx).is_some());
            query.clone()
        });
        run(write(&own, "delete from items"))
            .await
            .unwrap()
            .unwrap();
        assert!(run(RunTab { tab: own.clone() }).await.unwrap().is_err());

        // Once the user edits it, it is theirs.
        cx.update_window(window, |_, window, cx| {
            query.update(cx, |query, cx| {
                query.write_agent_sql("select 'mine'".into(), window, cx)
            })
        })
        .unwrap();
        for operation in [
            write(&own, "select 8"),
            RunTab { tab: own.clone() },
            CloseTab { tab: own.clone() },
        ] {
            let refused = run(operation).await.unwrap().unwrap_err();
            assert!(refused.contains("theirs now"), "{refused}");
        }

        // Closing one out of sight leaves the tab in front there.
        let another = run(OpenQuery {
            connection: "local".into(),
            sql: "select 1".into(),
        });
        let another = another.await.unwrap().unwrap()["tab"].clone();
        run(ShowTab { tab: own }).await.unwrap().unwrap();
        let close = || CloseTab {
            tab: another.as_str().unwrap().into(),
        };
        run(close()).await.unwrap().unwrap();
        assert!(run(close()).await.unwrap().is_err());
        workspace.read_with(cx, |view, _| {
            assert_eq!((view.tabs.len(), view.active), (2, 1));
        });

        // A connection the chat does not share shows none of its tabs.
        let hidden = cx
            .update_window(window, |_, window, cx| {
                workspace.update(cx, |view, cx| {
                    let (grants, sessions) = (Grants::default(), AgentSessions::default());
                    let agent = "Agent".into();
                    view.agent_operation(ListTabs {}, &agent, &grants, &sessions, window, cx)
                })
            })
            .unwrap();
        assert_eq!(hidden.await.unwrap()["tabs"], serde_json::json!([]));

        // The mark goes when the answer ends.
        assert!(works_in(cx).is_some());
        cx.update_window(window, |_, window, cx| {
            panel.update(cx, |panel, cx| {
                panel.test_stop(window, cx);
                cx.notify();
            })
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(works_in(cx), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    async fn visualize_tools_follow_the_level_of_the_result(cx: &mut TestAppContext) {
        use crate::mcp::Operation::{self, *};
        use crate::query_tab::RunQuery;
        let dir = temp_dir("agent-level-studio");
        let (window, workspace, _, db, _) = open_agent_chat(cx, &dir);
        // The chat has the focus.
        cx.update_window(window, |_, window, cx| {
            workspace.update(cx, |view, cx| view.activate(0, window, cx))
        })
        .unwrap();
        cx.run_until_parked();
        let run = |cx: &mut TestAppContext, operation: Operation, level: Level| {
            cx.update_window(window, |_, window, cx| {
                workspace.update(cx, |view, cx| {
                    let grants = Grants::new([(db.session_key(), level)]);
                    let (agent, sessions) = ("Agent".into(), AgentSessions::default());
                    view.agent_operation(operation, &agent, &grants, &sessions, window, cx)
                })
            })
            .unwrap()
        };
        // Nothing ran yet.
        let early = run(cx, OpenStudio {}, Level::Read).await.unwrap_err();
        assert!(early.contains("no completed result"), "{early}");
        cx.dispatch_action(window, RunQuery);
        let mut opened = Err(String::new());
        for _ in 0..500 {
            cx.run_until_parked();
            opened = run(cx, OpenStudio {}, Level::Read).await;
            if opened.is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let opened = opened.unwrap();
        let tabs = workspace.update(cx, |view, _| {
            assert!(matches!(view.tabs[view.active], Tab::Studio(_)));
            view.tabs.len()
        });
        // Back on the result, the level rules before anything opens, and a
        // second call finds the same tab.
        let to_result = |cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, cx| {
                workspace.update(cx, |view, cx| view.activate(0, window, cx))
            })
            .unwrap()
        };
        to_result(cx);
        let refused = run(cx, OpenStudio {}, Level::Structure).await.unwrap_err();
        assert!(refused.contains("Structure only"), "{refused}");
        assert_eq!(workspace.update(cx, |view, _| view.active), 0);
        assert!(run(cx, OpenStudio {}, Level::Ask).await.is_ok());
        assert_eq!(workspace.update(cx, |view, _| view.tabs.len()), tabs);

        let state = run(cx, ReadStudio {}, Level::Read).await.unwrap();
        assert_eq!(state, opened);
        let view = state["view"].to_string();
        let propose = || ProposeStudioView { view: view.clone() };
        for level in Level::ALL {
            let allowed = level != Level::Structure;
            let case = level.label();
            for operation in [OpenStudio {}, ReadStudio {}, propose()] {
                let forwarded = AgentPermission(Box::new(operation));
                assert_eq!(run(cx, forwarded, level).await.is_ok(), allowed, "{case}");
            }
            let read = run(cx, ReadStudio {}, level).await;
            assert_eq!(read.is_ok(), allowed, "{case}: {read:?}");
            let answer = run(cx, propose(), level);
            cx.run_until_parked();
            if allowed && !cx.has_pending_prompt() {
                panic!("{case}: {:?}", answer.await);
            }
            assert_eq!(cx.has_pending_prompt(), allowed, "{case}");
            if allowed {
                cx.simulate_prompt_answer("Cancel");
            }
            let refused = answer.await.unwrap_err().contains("Structure only");
            assert_eq!(refused, !allowed, "{case}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    async fn the_agent_charts_a_query_without_an_open_tab(cx: &mut TestAppContext) {
        use crate::agent_queries::State;
        use crate::mcp::Operation::{self, *};
        let dir = temp_dir("agent-visualize-query");
        let (window, workspace, _, db, _) = open_agent_chat(cx, &dir);
        let sessions = AgentSessions::default();
        let run = |cx: &mut TestAppContext, operation: Operation, level: Level| {
            cx.update_window(window, |_, window, cx| {
                workspace.update(cx, |view, cx| {
                    let grants = Grants::new([(db.session_key(), level)]);
                    let agent = "Agent".into();
                    view.agent_operation(operation, &agent, &grants, &sessions, window, cx)
                })
            })
            .unwrap()
        };
        let chart = |sql: &str| VisualizeQuery {
            connection: "local".into(),
            sql: sql.into(),
        };
        let tabs = |cx: &mut TestAppContext| workspace.update(cx, |view, _| view.tabs.len());
        let history = |cx: &mut TestAppContext| {
            workspace.update(cx, |view, cx| view.explorer.read(cx).recent_sql().len())
        };
        let before = tabs(cx);
        // More rows than the agent is shown.
        let sales = "with recursive n(i) as (select 1 union all select i + 1 from n where i < 250) \
                     select i % 3 as region, i as revenue from n";

        // Nothing opens for what does not run, or cannot be charted whole.
        let refused = run(cx, chart(sales), Level::Structure).await.unwrap_err();
        assert!(refused.contains("Structure only"), "{refused}");
        let too_many = "with recursive n(i) as (select 1 union all select i + 1 from n where i < \
                        100001) select i from n";
        for (sql, reason) in [
            ("select 1 as n where 0", "no rows"),
            (too_many, "exceeds 100000 rows"),
            ("delete from items", ""),
        ] {
            let error = run(cx, chart(sql), Level::Read).await.unwrap_err();
            assert!(error.contains(reason), "{sql}: {error}");
            assert_eq!(tabs(cx), before, "{sql}");
        }

        let declined = run(cx, chart(sales), Level::Ask);
        cx.run_until_parked();
        cx.simulate_prompt_answer("Cancel");
        assert!(declined.await.is_err());
        assert_eq!(tabs(cx), before);

        let recorded = history(cx);
        let approved = run(cx, chart(sales), Level::Ask);
        cx.run_until_parked();
        cx.simulate_prompt_answer("Run Query");
        let state = approved.await.unwrap();
        assert_eq!(state["rows"], 250);
        assert_eq!(state["sample"]["rows"].as_array().unwrap().len(), 100);
        assert_eq!(
            state["fields"][1],
            serde_json::json!({"name":"revenue","kind":"integer"})
        );
        assert_eq!(history(cx), recorded + 1);
        // The query's tab and Visualize on it, in front.
        workspace.update(cx, |view, cx| {
            assert_eq!(view.tabs.len(), before + 2);
            assert!(matches!(view.tabs[view.active], Tab::Studio(_)));
            let queries = view.agent_queries.read(cx);
            assert_eq!(queries.running(), 0);
            assert_eq!(queries.finished()[0].state(), State::Done);
        });

        // The user still decides what is shown.
        let field = |name: &str| serde_json::json!({"name":name,"occurrence":0});
        let bars = serde_json::json!({
            "chart":"bars","group":field("region"),"period":null,"split":null,
            "measures":[{"type":"column","field":field("revenue"),"aggregate":"sum"}],
        });
        let dashboard = serde_json::json!({
            "title":"Sales",
            "charts":[bars, {"chart":"kpi","group":field("region"),"period":null,"split":null,
                "measures":[{"type":"rows"}]}],
            "filters":[],
        });
        let view = ProposeStudioView {
            view: dashboard.to_string(),
        };
        let shown = run(cx, view, Level::Read);
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Show View");
        assert_eq!(
            shown.await.unwrap(),
            serde_json::json!({"applied":true,"charts":2,"dashboard":true})
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    async fn changing_a_level_applies_to_what_runs_and_what_waits(cx: &mut TestAppContext) {
        use crate::agent_queries::{CANCELLED_BY_USER, State::*};
        use crate::mcp::Operation;
        use kuery_core::session::{RunOptions, collect};
        let dir = temp_dir("agent-level-change");
        let (window, workspace, panel, db, requests) = open_agent_chat(cx, &dir);
        let create = "create table items (id integer)";
        collect(
            db.session
                .run_autocommit(create.into(), RunOptions::default()),
        )
        .await
        .unwrap();
        let calls = cx
            .update_window(window, |_, window, cx| {
                panel.update(cx, |panel, cx| panel.test_turn(&requests, window, cx))
            })
            .unwrap();
        let set = |level: Level, cx: &mut TestAppContext| {
            panel.update(cx, |panel, cx| panel.test_level(&db, level, cx));
        };
        let last = |cx: &mut TestAppContext| *agent_states(&workspace, cx).last().unwrap();
        let write = |sql: &str| Operation::RequestWrite {
            connection: "local".into(),
            sql: sql.into(),
        };
        let started = Instant::now();

        // Mid-query, down to no data at all.
        let slow = call(&calls, query_local(ENDLESS));
        let_it_run(cx);
        assert_eq!(last(cx), Running);
        set(Level::Structure, cx);
        assert!(slow.await.unwrap().unwrap_err().contains("Structure only"));
        assert_eq!(last(cx), Cancelled);
        // The same chat goes on, at the new level.
        let schemas = Operation::ListSchemas {
            connection: "local".into(),
        };
        assert!(call(&calls, schemas).await.unwrap().is_ok());
        let refused = call(&calls, query_local("select 1")).await.unwrap();
        assert!(refused.unwrap_err().contains("Only the user can change it"));
        let list = call(&calls, Operation::ListConnections {}).await.unwrap();
        assert_eq!(list.unwrap()["connections"][0]["level"], "structure_only");

        // Mid-approval: a late yes runs nothing.
        set(Level::Ask, cx);
        let waiting = call(&calls, query_local("select 1"));
        let_it_run(cx);
        assert_eq!(last(cx), Approval);
        set(Level::Structure, cx);
        assert!(
            waiting
                .await
                .unwrap()
                .unwrap_err()
                .contains("Structure only")
        );
        cx.simulate_prompt_answer("Run Query");
        let_it_run(cx);
        assert_eq!(last(cx), Cancelled);

        // An approved query stays while reads may be approved, and no longer.
        set(Level::Ask, cx);
        let approved = call(&calls, query_local("select 41 + 1"));
        let_it_run(cx);
        cx.simulate_prompt_answer("Run Query");
        assert_eq!(approved.await.unwrap().unwrap()["rows"][0][0], "42");
        let mut slow = call(&calls, query_local(ENDLESS));
        let_it_run(cx);
        cx.simulate_prompt_answer("Run Query");
        let_it_run(cx);
        set(Level::Read, cx);
        set(Level::Ask, cx);
        let_it_run(cx);
        assert_eq!((last(cx), slow.try_recv()), (Running, Ok(None)));
        set(Level::Structure, cx);
        assert!(slow.await.unwrap().is_err());

        // One nobody approved does not outlive the level that let it run.
        set(Level::Read, cx);
        let slow = call(&calls, query_local(ENDLESS));
        let_it_run(cx);
        assert!(!cx.has_pending_prompt());
        set(Level::Ask, cx);
        assert!(
            slow.await
                .unwrap()
                .unwrap_err()
                .contains("needs their approval")
        );

        // Writes: one that waits is refused, one that started goes on.
        let refused = call(&calls, write("insert into items values (1)")).await;
        assert!(
            refused
                .unwrap()
                .unwrap_err()
                .contains("does not allow request_write")
        );
        set(Level::Write, cx);
        let waiting = call(&calls, write("insert into items values (1)"));
        let_it_run(cx);
        set(Level::Read, cx);
        assert!(waiting.await.unwrap().is_err());
        cx.simulate_prompt_answer("Run in Transaction");
        let_it_run(cx);
        let tabs = workspace.read_with(cx, |view, _| view.tabs.len());
        assert_eq!((tabs, last(cx)), (1, Cancelled));
        set(Level::Write, cx);
        let endless = "insert into items with recursive n(i) as \
                       (select 1 union all select i + 1 from n) select i from n where i < 0";
        let slow = call(&calls, write(endless));
        let_it_run(cx);
        cx.simulate_prompt_answer("Run in Transaction");
        let_it_run(cx);
        set(Level::Structure, cx);
        let_it_run(cx);
        assert_eq!(last(cx), Running);
        workspace.update(cx, |view, cx| {
            view.agent_queries
                .update(cx, |queries, cx| queries.cancel_all(cx))
        });
        assert_eq!(slow.await.unwrap(), Err(CANCELLED_BY_USER.into()));
        assert!(started.elapsed() < SOON);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    async fn connections_are_shared_and_unshared_during_a_chat(cx: &mut TestAppContext) {
        use crate::agent_queries::State::*;
        use crate::mcp::Operation;
        let dir = temp_dir("agent-share-change");
        let (window, workspace, panel, dev, requests) = open_agent_chat(cx, &dir);
        let mut db = dev.clone();
        db.environment = Environment::Production;
        workspace.update(cx, |view, cx| {
            view.explorer
                .update(cx, |tree, cx| tree.replace_test_database(db.clone(), cx))
        });
        let share = |on: bool, cx: &mut TestAppContext| {
            panel.update(cx, |panel, cx| panel.test_set_shared(&db, on, cx));
        };
        share(false, cx);
        let calls = cx
            .update_window(window, |_, window, cx| {
                panel.update(cx, |panel, cx| panel.test_turn(&requests, window, cx))
            })
            .unwrap();
        let last = |cx: &mut TestAppContext| *agent_states(&workspace, cx).last().unwrap();
        let list = async |calls: &async_channel::Sender<crate::mcp::Call>| {
            let answer = call(calls, Operation::ListConnections {}).await.unwrap();
            answer.unwrap()["connections"].as_array().unwrap().clone()
        };
        let started = Instant::now();

        // Production is not there until the user shares it, mid-answer too.
        assert!(list(&calls).await.is_empty());
        let refused = call(&calls, query_local("select 1")).await.unwrap();
        assert!(refused.unwrap_err().contains("list_connections"));
        share(true, cx);
        let shared = list(&calls).await;
        assert_eq!(shared[0]["environment"], "production");
        assert_eq!(shared[0]["level"], "read_only");
        assert!(call(&calls, query_local("select 1")).await.unwrap().is_ok());

        // Mid-query: it stops, and its session closes.
        let slow = call(&calls, query_local(ENDLESS));
        let_it_run(cx);
        assert_eq!(last(cx), Running);
        share(false, cx);
        let stopped = slow.await.unwrap().unwrap_err();
        assert!(stopped.contains("stopped sharing"), "{stopped}");
        assert_eq!(last(cx), Cancelled);
        assert_eq!(
            panel.read_with(cx, |panel, _| panel.test_sessions().len()),
            0
        );
        assert!(list(&calls).await.is_empty());

        // Mid-approval: a late yes runs nothing, even if shared again.
        share(true, cx);
        panel.update(cx, |panel, cx| panel.test_level(&db, Level::Ask, cx));
        let waiting = call(&calls, query_local("select 1"));
        let_it_run(cx);
        assert_eq!(last(cx), Approval);
        share(false, cx);
        share(true, cx);
        assert!(waiting.await.unwrap().is_err());
        cx.simulate_prompt_answer("Run Query");
        let_it_run(cx);
        assert_eq!(last(cx), Cancelled);
        assert!(started.elapsed() < SOON);
        // Back at the default level, not at the one it had.
        assert_eq!(list(&calls).await[0]["level"], "read_only");

        // What was attached is not sent once its connection is not shared.
        cx.update_window(window, |_, window, cx| {
            panel.update(cx, |panel, cx| {
                panel.test_stop(window, cx);
                panel.test_mention_editor(window, cx);
            })
        })
        .unwrap();
        let_it_run(cx);
        share(false, cx);
        let error = cx
            .update_window(window, |_, window, cx| {
                panel.update(cx, |panel, cx| {
                    assert_eq!(panel.context_count(), 1);
                    panel.test_send_error(window, cx)
                })
            })
            .unwrap();
        assert!(error.contains("no longer share"), "{error}");

        // The next chat starts without production, shared in this one or not.
        share(true, cx);
        panel.update(cx, |panel, cx| {
            panel.test_disconnect();
            assert_eq!(panel.test_grants(cx).level(&db), None);
        });
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    async fn levels_are_remembered_except_on_production(cx: &mut TestAppContext) {
        let dir = temp_dir("agent-level-memory");
        let (window, workspace, panel, dev, _) = open_agent_chat(cx, &dir);
        let live = |environment| {
            let mut db = dev.clone();
            db.environment = environment;
            db
        };
        let open = |db: &Db, cx: &mut TestAppContext| {
            workspace.update(cx, |view, cx| {
                view.explorer
                    .update(cx, |tree, cx| tree.replace_test_database(db.clone(), cx))
            });
        };
        let next = |db: &Db, cx: &mut TestAppContext| {
            panel.update(cx, |panel, cx| panel.test_grants(cx).level(db))
        };

        // SQL attached before the level went down is not sent after.
        cx.update_window(window, |_, window, cx| {
            panel.update(cx, |panel, cx| panel.test_mention_editor(window, cx))
        })
        .unwrap();
        let_it_run(cx);
        let error = cx
            .update_window(window, |_, window, cx| {
                panel.update(cx, |panel, cx| {
                    assert_eq!(panel.context_count(), 1);
                    panel.test_level(&dev, Level::Structure, cx);
                    panel.test_send_error(window, cx)
                })
            })
            .unwrap();
        assert!(error.contains("Structure only"), "{error}");

        // Remembered by name, also once it reconnects.
        panel.update(cx, |panel, _| panel.test_disconnect());
        assert_eq!(next(&dev, cx), Some(Level::Structure));
        panel.update(cx, |panel, cx| panel.test_level(&dev, Level::Ask, cx));
        let again = Db::new(
            dev.name.clone(),
            Environment::Staging,
            dev.session.clone(),
            dev.target.clone(),
            None,
        );
        open(&again, cx);
        assert_eq!(next(&again, cx), Some(Level::Ask));
        assert_eq!(next(&dev, cx), None, "the old one is gone");

        // Production: by hand, for one chat, and the default level after it.
        let production = live(Environment::Production);
        open(&production, cx);
        assert_eq!(next(&production, cx), None);
        panel.update(cx, |panel, cx| {
            panel.test_share(&production);
            panel.test_level(&production, Level::Write, cx);
        });
        assert_eq!(next(&production, cx), Some(Level::Write));
        assert_eq!(next(&production, cx), None);
        panel.update(cx, |panel, _| panel.test_share(&production));
        assert_eq!(next(&production, cx), Some(Level::Read));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    async fn agent_queries_open_in_a_tab_and_their_sql_without_running(cx: &mut TestAppContext) {
        let dir = temp_dir("agent-queries-tab");
        let (window, workspace, panel, _, requests) = open_agent_chat(cx, &dir);
        let calls = cx
            .update_window(window, |_, window, cx| {
                panel.update(cx, |panel, cx| panel.test_turn(&requests, window, cx))
            })
            .unwrap();
        assert!(call(&calls, query_local("select 1")).await.unwrap().is_ok());
        let _slow = call(&calls, query_local(ENDLESS));
        let_it_run(cx);

        cx.dispatch_action(window, ShowAgentQueries);
        cx.dispatch_action(window, ShowAgentQueries);
        cx.run_until_parked();
        let tab = workspace.read_with(cx, |view, cx| {
            let tabs = view.tabs.iter();
            let open = tabs.filter(|tab| matches!(tab, Tab::AgentQueries(_)));
            assert_eq!(open.count(), 1);
            let Tab::AgentQueries(tab) = &view.tabs[view.active] else {
                panic!("another tab is active")
            };
            assert!(view.tabs[view.active].session(cx).is_none());
            assert_eq!(tab.read(cx).status(cx), "1 running · 1 finished");
            tab.clone()
        });
        tab.update(cx, |_, cx| {
            cx.emit(AgentQueriesEvent::OpenQuery {
                connection: "local".into(),
                sql: "select 1".into(),
            })
        });
        cx.run_until_parked();
        workspace.update(cx, |view, cx| {
            let Tab::Query(query) = &view.tabs[view.active] else {
                panic!("no query tab opened")
            };
            assert_eq!(query.read(cx).text(cx), "select 1");
            assert!(!query.read(cx).is_running());
            assert!(query.read(cx).agent_grid(cx).is_none());
            view.agent_queries
                .update(cx, |queries, cx| queries.cancel_all(cx));
        });
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    async fn an_agent_operation_dropped_while_its_session_opens_runs_nothing(
        cx: &mut TestAppContext,
    ) {
        let dir = temp_dir("agent-opening");
        let (window, workspace, _, db, _) = open_agent_chat(cx, &dir);
        let sessions = AgentSessions::default();
        let run = |cx: &mut TestAppContext, sql: &str| {
            cx.update_window(window, |_, window, cx| {
                workspace.update(cx, |view, cx| {
                    let allowed = Grants::new([(db.session_key(), Level::Write)]);
                    view.agent_operation(
                        query_local(sql),
                        &"Test agent".into(),
                        &allowed,
                        &sessions,
                        window,
                        cx,
                    )
                })
            })
            .unwrap()
        };
        let started = Instant::now();
        drop(run(cx, ENDLESS));
        assert_eq!(sessions.len(), 1);
        assert!(run(cx, "select 1").await.is_ok());
        // The same session serves the whole conversation.
        assert_eq!(sessions.len(), 1);
        assert!(started.elapsed() < SOON);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    async fn reconnecting_leaves_the_agent_s_old_session_behind(cx: &mut TestAppContext) {
        use kuery_core::session::{RunOptions, collect};
        let (dir, other) = (temp_dir("agent-old"), temp_dir("agent-new"));
        let (window, workspace, panel, old, requests) = open_agent_chat(cx, &dir);
        let calls = cx
            .update_window(window, |_, window, cx| {
                panel.update(cx, |panel, cx| panel.test_turn(&requests, window, cx))
            })
            .unwrap();
        assert!(call(&calls, query_local("select 1")).await.unwrap().is_ok());
        let sessions = panel.read_with(cx, |panel, _| panel.test_sessions());
        assert_eq!(sessions.len(), 1);
        let started = Instant::now();
        let slow = call(&calls, query_local(ENDLESS));
        let_it_run(cx);

        let new = db(&other);
        let create = "create table only_here (id integer)";
        collect(
            new.session
                .run_autocommit(create.into(), RunOptions::default()),
        )
        .await
        .unwrap();
        workspace.update(cx, |view, cx| {
            view.explorer
                .update(cx, |tree, cx| tree.replace_test_database(new.clone(), cx))
        });
        cx.run_until_parked();
        assert_eq!(sessions.len(), 0);
        assert_eq!(slow.await.unwrap(), Err("Query cancelled.".into()));
        assert!(started.elapsed() < SOON);

        // Outside the chat's permissions, whatever its name.
        assert!(
            call(&calls, query_local("select 1"))
                .await
                .unwrap()
                .is_err()
        );
        let run = |cx: &mut TestAppContext, db: &Db| {
            cx.update_window(window, |_, window, cx| {
                workspace.update(cx, |view, cx| {
                    let sql = "select count(*) from only_here";
                    let allowed = [&old, db].map(|db| (db.session_key(), Level::Read));
                    let allowed = Grants::new(allowed);
                    view.agent_operation(
                        query_local(sql),
                        &"Test agent".into(),
                        &allowed,
                        &sessions,
                        window,
                        cx,
                    )
                })
            })
            .unwrap()
        };
        assert_eq!(run(cx, &new).await.unwrap()["rows"][0][0], "0");
        assert_eq!(sessions.len(), 1);
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(other);
    }

    #[gpui::test]
    async fn mcp_respects_the_project_read_boundary_and_write_approval(cx: &mut TestAppContext) {
        use crate::mcp::Operation::*;
        use kuery_core::session::{RunOptions, collect};

        let dir = temp_dir("mcp");
        let (window, workspace, query) = open_edited_query(cx, &dir, dir.join("query.sql"));
        let db = query.read_with(cx, |tab, _| tab.db().clone());
        let run = |cx: &mut TestAppContext, operation| {
            cx.update_window(window, |_, window, cx| {
                workspace.update(cx, |view, cx| {
                    view.agent_operation(
                        operation,
                        &"Test agent".into(),
                        &Grants::new([(db.session_key(), Level::Write)]),
                        &AgentSessions::default(),
                        window,
                        cx,
                    )
                })
            })
            .unwrap()
        };
        let select = |sql: &str| QuerySql {
            connection: "local".into(),
            sql: sql.into(),
        };
        assert!(run(cx, select("select 1")).await.is_err());
        workspace.update(cx, |view, cx| {
            view.explorer
                .update(cx, |tree, _| tree.add_test_database(db.clone()))
        });
        let restricted = |cx: &mut TestAppContext, operation| {
            cx.update_window(window, |_, window, cx| {
                workspace.update(cx, |view, cx| {
                    view.agent_operation(
                        operation,
                        &"Test agent".into(),
                        &Grants::default(),
                        &AgentSessions::default(),
                        window,
                        cx,
                    )
                })
            })
            .unwrap()
        };
        assert_eq!(
            restricted(cx, ListConnections {}).await.unwrap()["connections"],
            serde_json::json!([])
        );
        for operation in [
            ReadEditor {},
            ReadResults {},
            select("select 1"),
            OpenQuery {
                connection: "local".into(),
                sql: "select 1".into(),
            },
            RequestWrite {
                connection: "local".into(),
                sql: "delete from items".into(),
            },
            ExplainQuery {
                connection: "local".into(),
                sql: "select 1".into(),
            },
        ] {
            assert!(restricted(cx, operation).await.is_err());
            assert!(!cx.has_pending_prompt());
        }
        let list = run(cx, ListConnections {}).await.unwrap();
        assert_eq!(list["connections"][0]["connection"], "local");
        assert!(!list.to_string().contains("test.sqlite"));
        for sql in [
            "select 1; select 2",
            "delete from items",
            "select load_extension('missing')",
        ] {
            assert!(
                run(
                    cx,
                    ExplainAnalyze {
                        connection: "local".into(),
                        sql: sql.into()
                    }
                )
                .await
                .is_err()
            );
            assert!(!cx.has_pending_prompt());
        }
        let unsupported = run(
            cx,
            ExplainQuery {
                connection: "local".into(),
                sql: "select 1".into(),
            },
        )
        .await
        .unwrap_err();
        assert!(unsupported.contains("PostgreSQL"));
        let create = "create table items (id integer primary key, name text)";
        collect(
            db.session
                .run_autocommit(create.into(), RunOptions::default()),
        )
        .await
        .unwrap();
        let schema = run(
            cx,
            ListSchemas {
                connection: "local".into(),
            },
        )
        .await
        .unwrap();
        assert!(
            schema["schemas"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!("main"))
        );
        let table = run(
            cx,
            DescribeTable {
                connection: "local".into(),
                schema: "main".into(),
                table: "items".into(),
            },
        )
        .await
        .unwrap();
        assert_eq!(table["columns"][0]["primary_key"], true);
        assert_eq!(run(cx, ReadEditor {}).await.unwrap()["sql"], "select 2;\n");
        assert!(run(cx, ReadResults {}).await.is_err());
        for sql in [
            "delete from items",
            "select 1; select 2",
            "begin",
            "select load_extension('missing')",
        ] {
            assert!(run(cx, select(sql)).await.is_err(), "{sql}");
        }
        let sample = run(cx, select("with recursive n(i) as (select 1 union all select i+1 from n where i<150) select i,null from n")).await.unwrap();
        assert_eq!(sample["rows"].as_array().unwrap().len(), 100);
        assert_eq!(sample["rows"][0], serde_json::json!(["1", null]));
        assert_eq!(sample["truncated"], true);

        let write = |sql: &str| RequestWrite {
            connection: "local".into(),
            sql: sql.into(),
        };
        for sql in ["drop table items", "commit", "delete from items; commit"] {
            assert!(run(cx, write(sql)).await.is_err());
            assert!(!cx.has_pending_prompt());
        }
        let insert = "insert into items values (1, 'test')";
        let denied = run(cx, write(insert));
        cx.simulate_prompt_answer("Cancel");
        assert!(denied.await.is_err());
        let confirmed = run(cx, write(insert));
        cx.simulate_prompt_answer("Run in Transaction");
        let outcome = confirmed.await.unwrap();
        assert_eq!(outcome["affected"], 1);
        assert_eq!(outcome["committed"], false);
        let rollback = workspace.update(cx, |view, cx| {
            let Tab::Query(tab) = &view.tabs[view.active] else {
                panic!()
            };
            assert!(tab.read(cx).in_transaction());
            tab.update(cx, |tab, cx| tab.end_transaction(false, cx))
        });
        rollback.await.unwrap();
        let count = "select count(*) from items";
        assert_eq!(run(cx, select(count)).await.unwrap()["rows"][0][0], "0");
        run(
            cx,
            OpenQuery {
                connection: "local".into(),
                sql: insert.into(),
            },
        )
        .await
        .unwrap();
        assert_eq!(run(cx, ReadEditor {}).await.unwrap()["sql"], insert);
        assert_eq!(run(cx, select(count)).await.unwrap()["rows"][0][0], "0");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn a_running_query_redraws_ten_times_a_second_until_it_ends(cx: &mut TestAppContext) {
        use crate::query_tab::{CancelQuery, RunAll};

        let dir = temp_dir("elapsed");
        let (window, workspace, _) = open_edited_query(cx, &dir, dir.join("query.sql"));
        let endless = "with recursive n(i) as (select 1 union all select i + 1 from n) \
                       select count(*) from n;";
        let query = cx
            .update_window(window, |_, window, cx| {
                workspace.update(cx, |workspace, cx| {
                    let tab = workspace.new_query_tab(
                        db(&dir),
                        None,
                        Some(endless.into()),
                        None,
                        window,
                        cx,
                    );
                    let Tab::Query(query) = &tab else {
                        unreachable!()
                    };
                    let query = query.clone();
                    workspace.tabs.push(tab);
                    workspace.active = workspace.tabs.len() - 1;
                    cx.notify();
                    query
                })
            })
            .unwrap();
        cx.run_until_parked();
        let send = |cx: &mut TestAppContext, action: Box<dyn gpui_kit::Action>| {
            cx.update_window(window, |_, window, cx| {
                query.update(cx, |query, cx| query.focus_editor(window, cx));
                window.dispatch_action(action, cx);
            })
            .unwrap();
            cx.run_until_parked();
        };
        let running = |cx: &mut TestAppContext| {
            cx.update(|cx| query.read(cx).run_status(cx).0.contains("streaming"))
        };
        let redraws = std::rc::Rc::new(std::cell::Cell::new(0));
        let second = |cx: &mut TestAppContext| {
            redraws.set(0);
            for _ in 0..10 {
                cx.executor().advance_clock(Duration::from_millis(100));
                cx.run_until_parked();
            }
            redraws.get()
        };

        send(cx, Box::new(RunAll));
        assert!(running(cx));
        let counted = redraws.clone();
        cx.update(|cx| {
            cx.observe(&query, move |_, _| counted.set(counted.get() + 1))
                .detach()
        });
        // SQLite reports the columns from its own thread, which redraws the
        // tab too, once and at any moment: the quietest second has only the
        // timer's redraws.
        assert_eq!((0..5).map(|_| second(cx)).min(), Some(10));

        send(cx, Box::new(CancelQuery));
        for _ in 0..500 {
            if !running(cx) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
            cx.run_until_parked();
        }
        assert!(!running(cx));
        assert_eq!(second(cx), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn a_query_that_cannot_be_saved_stays_open(cx: &mut TestAppContext) {
        let dir = temp_dir("unsaved");
        // A file where the query's folder should be: writing it fails.
        std::fs::write(dir.join("queries"), b"").unwrap();
        let file = dir.join("queries").join("monthly.sql");
        let (window, workspace, query) = open_edited_query(cx, &dir, file);

        close_and_save(cx, window, &workspace);

        cx.update(|cx| {
            assert_eq!(workspace.read(cx).tabs.len(), 1);
            let query = query.read(cx);
            assert!(query.is_dirty());
            assert_eq!(query.text(cx), "select 2;\n");
        });
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn a_saved_query_closes(cx: &mut TestAppContext) {
        let dir = temp_dir("saved");
        let file = dir.join("queries").join("monthly.sql");
        let (window, workspace, _) = open_edited_query(cx, &dir, file.clone());

        close_and_save(cx, window, &workspace);

        cx.update(|cx| assert!(workspace.read(cx).tabs.is_empty()));
        assert!(std::fs::read_to_string(file).unwrap().contains("select 2;"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
