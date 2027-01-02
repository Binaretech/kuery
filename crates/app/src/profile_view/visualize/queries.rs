//! The queries behind a dashboard. A combined one reads the results of the
//! others in Kuery, and runs again whenever one of them has new rows.
use super::*;
use crate::connection::{Db, SessionKey};
use crate::explorer::Explorer;
use crate::file_query_tab::table_name;
use crate::project::{ProjectModel, query_connection};
use gpui_kit::EntityId;
use kuery_core::session::{Event, RunOptions, Session};
use kuery_files::{PreviewRequest, PreviewScope, SqlSource, SqlTable};
use sqlparser::ast::{ObjectName, Visit as _, Visitor};
use sqlparser::dialect::GenericDialect;
use sqlparser::parser::Parser;
use std::ops::ControlFlow;
use std::path::{Component, Path, PathBuf};

pub(super) const MAX_QUERIES: usize = 16;
/// A chart of part of the rows would mislead, so a result over these is an
/// error rather than cut short.
const MAX_ROWS: usize = 100_000;
const MAX_BYTES: usize = 128 * 1024 * 1024;
const MAX_COLUMNS: usize = 128;
const LIST_WIDTH: f32 = 248.;

/// A query tab open in the window, whose query a dashboard can take.
pub(crate) struct OpenQuery {
    pub profile: EntityId,
    pub title: SharedString,
    pub db: Db,
    /// The SQL behind the result it shows.
    pub sql: String,
    pub result: Option<ResultSet>,
}

type OpenQueries = Rc<dyn Fn(&App) -> Vec<OpenQuery>>;

/// What a dashboard reads from the project it is in.
#[derive(Clone)]
pub(crate) struct ProjectQueries {
    pub explorer: Entity<Explorer>,
    pub model: Entity<ProjectModel>,
    pub open: OpenQueries,
}

#[derive(Clone, PartialEq)]
pub(super) enum Origin {
    /// The result of the tab Visualize was opened on.
    Tab,
    Connection {
        connection: String,
        sql: String,
    },
    /// A saved query, by its path in the project's queries folder. It is read
    /// again on each run, so changes to it reach the dashboard.
    File(PathBuf),
    /// Reads the other queries, by their names.
    Combined(String),
}

pub(super) enum State {
    /// Has not run since it was opened.
    Idle,
    Running(#[expect(dead_code, reason = "dropping it stops the query")] Task<()>),
    /// Waits for the queries it reads.
    Waiting,
    Ready,
    Failed(String),
}

pub(super) struct Query {
    pub uid: u64,
    /// What charts, and the SQL of combined queries, call it.
    pub name: String,
    pub origin: Origin,
    pub profile: Entity<ProfilePanel>,
    pub set: ResultSet,
    pub scope: Option<String>,
    /// The columns of the last result that had any.
    pub schema: Vec<(String, ColumnKind)>,
    pub state: State,
    /// The tab's result it holds, for [`Origin::Tab`].
    pub generation: u64,
    /// The connection the rows came from.
    pub ran_on: Option<(SharedString, SessionKey)>,
}

impl Query {
    pub fn on_tab(&self) -> bool {
        self.origin == Origin::Tab
    }

    fn has_rows(&self) -> bool {
        !self.set.columns().is_empty() && matches!(self.state, State::Ready)
    }
}

/// The rows of a query and the connection they came from.
pub(super) struct Loaded {
    pub set: ResultSet,
    pub ran_on: Option<(SharedString, SessionKey)>,
}

/// The name an agent's query got, and its rows.
pub(crate) type Added = (String, ResultSet);

/// The names `sql` reads from.
pub(super) fn relations(sql: &str) -> Vec<String> {
    struct Names(Vec<String>);
    impl Visitor for Names {
        type Break = ();
        fn pre_visit_relation(&mut self, name: &ObjectName) -> ControlFlow<()> {
            if let [part] = name.0.as_slice()
                && let Some(table) = part.as_ident()
                && !self.0.contains(&table.value)
            {
                self.0.push(table.value.clone());
            }
            ControlFlow::Continue(())
        }
    }
    let mut names = Names(Vec::new());
    if let Ok(statements) = Parser::parse_sql(&GenericDialect {}, sql) {
        let _ = statements.visit(&mut names);
    }
    names.0
}

async fn read(session: Session, sql: String) -> Result<ResultSet, String> {
    let events = session.run_read_only(sql, RunOptions::default());
    let mut set = ResultSet::default();
    let (mut rows, mut bytes) = (0, 0);
    while let Ok(event) = events.recv().await {
        match event {
            Event::Columns(names) if names.is_empty() || names.len() > MAX_COLUMNS => {
                return Err(format!(
                    "A dashboard query returns between 1 and {MAX_COLUMNS} columns."
                ));
            }
            Event::Columns(names) => set = ResultSet::new(names),
            Event::Types(kinds) => set.set_kinds(kinds),
            Event::Batch(batch) => {
                rows += batch.rows();
                bytes += batch.memory_size();
                if rows > MAX_ROWS || bytes > MAX_BYTES {
                    return Err(format!(
                        "The result exceeds {} rows or {} MiB. Aggregate or filter it in SQL.",
                        thousands(MAX_ROWS as u64),
                        MAX_BYTES / 1024 / 1024
                    ));
                }
                set.push(batch);
            }
            Event::Finished(_) if set.columns().is_empty() => {
                return Err("The query returned no columns to chart.".into());
            }
            Event::Finished(_) => return Ok(set),
            Event::Failed(error) => return Err(error.to_string()),
        }
    }
    Err("Query interrupted.".into())
}

fn combine(sources: &[SqlSource], sql: &str) -> Result<ResultSet, String> {
    if sources.is_empty() {
        return Err("Read at least one query of this dashboard, by its name.".into());
    }
    let limits = PreviewRequest {
        row_limit: MAX_ROWS,
        byte_limit: MAX_BYTES,
    };
    let result = kuery_files::query_sources(sources, sql, limits).map_err(|e| e.to_string())?;
    match result.scope {
        PreviewScope::Complete => Ok(result.results),
        PreviewScope::PrefixLimited { .. } => Err(format!(
            "The result exceeds {} rows or {} MiB. Aggregate it, or join on a key that \
             repeats less.",
            thousands(MAX_ROWS as u64),
            MAX_BYTES / 1024 / 1024
        )),
    }
}

/// The connection and SQL of the saved query at `path` in `folder`.
pub(super) fn read_saved(folder: &Path, path: &Path) -> Result<(String, String), String> {
    let inside = path
        .components()
        .all(|part| matches!(part, Component::Normal(_)));
    if !inside || path.as_os_str().is_empty() {
        return Err("A saved query is a file in the project's queries folder.".into());
    }
    let text = std::fs::read_to_string(folder.join(path))
        .map_err(|error| format!("Could not read the saved query {}: {error}", path.display()))?;
    let Some(connection) = query_connection(&text) else {
        return Err(format!(
            "{} names no connection. Open it and save it again.",
            path.display()
        ));
    };
    let sql = text.split_once('\n').map_or("", |(_, body)| body);
    Ok((connection.to_owned(), sql.trim().to_owned()))
}

/// What tells the connection the rows came from, without keeping it open.
fn origin_of(db: &Db) -> Option<(SharedString, SessionKey)> {
    Some((db.name.clone(), db.session_key()))
}

impl Studio {
    pub(super) fn query(&self, uid: u64) -> Option<&Query> {
        self.queries.iter().find(|query| query.uid == uid)
    }

    fn query_mut(&mut self, uid: u64) -> Option<&mut Query> {
        self.queries.iter_mut().find(|query| query.uid == uid)
    }

    pub(super) fn tab_query(&self) -> Option<&Query> {
        self.queries.iter().find(|query| query.on_tab())
    }

    pub(super) fn tab_query_mut(&mut self) -> Option<&mut Query> {
        self.queries.iter_mut().find(|query| query.on_tab())
    }

    pub(super) fn set_of(&self, uid: u64) -> &ResultSet {
        self.query(uid).map_or(&self.empty, |query| &query.set)
    }

    /// The names of the columns the charts of `uid` are on, which stay while
    /// it runs again.
    pub(super) fn names_of(&self, uid: u64) -> Vec<String> {
        self.query(uid).map_or_else(Vec::new, |query| {
            query.schema.iter().map(|(name, _)| name.clone()).collect()
        })
    }

    /// The result in the Columns and Chart pages.
    pub(super) fn set(&self) -> &ResultSet {
        self.set_of(self.current)
    }

    pub(super) fn scope(&self) -> Option<&String> {
        self.query(self.current)?.scope.as_ref()
    }

    /// Whether this is more than one result of a tab: a dashboard of the
    /// project, or one with several queries.
    pub(super) fn mixed(&self) -> bool {
        self.board.is_some() || self.queries.len() > 1
    }

    pub(super) fn current_on_tab(&self) -> bool {
        self.query(self.current).is_some_and(Query::on_tab)
    }

    pub(super) fn showing_join(&self) -> bool {
        self.model.joined() && self.current_on_tab()
    }

    /// Why there is nothing to draw from the query.
    pub(super) fn unavailable(&self, uid: u64) -> String {
        let Some(query) = self.query(uid) else {
            return "Add a query to draw from.".into();
        };
        let name = &query.name;
        match &query.state {
            State::Idle => format!("“{name}” has not run yet. Choose “Run every query again”."),
            State::Running(_) => format!("Running “{name}”…"),
            State::Waiting => format!("“{name}” waits for the queries it reads."),
            State::Failed(error) => format!("“{name}” failed. {error}"),
            State::Ready if query.set.columns().is_empty() => {
                format!("“{name}” has no results. Run it in its tab.")
            }
            State::Ready => format!("“{name}” returned no rows."),
        }
    }

    /// Why a chart of the dashboard cannot be drawn, if it cannot. One whose
    /// query runs again keeps showing the rows it had.
    pub(super) fn blocked(&self, chart: &Chart) -> Option<String> {
        let query = self.query(chart.query)?;
        let missing = query.set.columns().is_empty();
        if missing || matches!(query.state, State::Failed(_)) {
            return Some(self.unavailable(chart.query));
        }
        let pending = chart.pending.as_ref()?;
        Some(match &pending.reason {
            Some(reason) => format!("{reason} Change the query, or remove the chart."),
            None => self.unavailable(chart.query),
        })
    }

    /// A name for a query after `hint`, which SQL reads unquoted and no other
    /// query here has.
    pub(super) fn free_name(&self, hint: &str) -> String {
        let mut used = self.queries.iter().map(|q| q.name.clone()).collect();
        table_name(hint, "query", &mut used)
    }

    /// Adds a query with no rows yet.
    pub(super) fn attach(
        &mut self,
        origin: Origin,
        name: String,
        profile: Entity<ProfilePanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> u64 {
        let uid = self.next_query;
        self.next_query += 1;
        cx.subscribe_in(
            &profile,
            window,
            move |this, profile, event: &ProfileEvent, window, cx| {
                let here = this
                    .query(this.current)
                    .is_some_and(|q| q.profile == *profile);
                if !here {
                    return;
                }
                match event {
                    ProfileEvent::ShowRows(rows) => this.show_source_rows(rows.clone(), window, cx),
                    ProfileEvent::Chart(column) => this.chart_column(column, cx),
                }
            },
        )
        .detach();
        if self.queries.is_empty() {
            self.current = uid;
        }
        let state = match origin {
            Origin::Tab => State::Ready,
            _ => State::Idle,
        };
        self.queries.push(Query {
            uid,
            name,
            origin,
            profile,
            set: ResultSet::default(),
            scope: None,
            schema: Vec::new(),
            state,
            generation: 0,
            ran_on: None,
        });
        uid
    }

    /// Adds a query and runs it, unless its rows are here already.
    pub(super) fn add_query(
        &mut self,
        origin: Origin,
        hint: &str,
        loaded: Option<Loaded>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        if self.queries.len() >= MAX_QUERIES {
            self.view_notice = Some(format!("A dashboard has up to {MAX_QUERIES} queries."));
            cx.notify();
            return None;
        }
        let name = self.free_name(hint);
        let profile = cx.new(|_| ProfilePanel::default());
        let uid = self.attach(origin, name, profile, window, cx);
        self.queries_open = true;
        match loaded {
            Some(loaded) => self.received(uid, Ok(loaded), cx),
            None => self.run_query(uid, cx),
        }
        Some(uid)
    }

    /// The open connection named `name`, opening it if it is not.
    pub(super) fn connect(&self, name: &str, cx: &mut Context<Self>) -> Task<Result<Db, String>> {
        let Some(project) = &self.project else {
            return Task::ready(Err("Open a project to run queries here.".into()));
        };
        let explorer = project.explorer.clone();
        if let Some(Ok(db)) = explorer.read(cx).opened(name) {
            return Task::ready(Ok(db));
        }
        explorer.update(cx, |explorer, cx| explorer.ensure_connected(name, cx));
        if let Some(done) = explorer.read(cx).opened(name) {
            return Task::ready(done);
        }
        let (tx, rx) = async_channel::bounded(1);
        let name = name.to_owned();
        let watch = cx.observe(&explorer, move |_, explorer, cx| {
            if let Some(done) = explorer.read(cx).opened(&name) {
                let _ = tx.try_send(done);
            }
        });
        cx.spawn(async move |_, _| {
            let done = rx.recv().await;
            drop(watch);
            done.unwrap_or_else(|_| Err("The project was closed.".into()))
        })
    }

    /// The rows of `origin`, as it is now. `None` for a combined query whose
    /// inputs are not all there.
    pub(super) fn fetch(
        &self,
        origin: &Origin,
        cx: &mut Context<Self>,
    ) -> Task<Result<Loaded, String>> {
        let (connection, sql) = match origin {
            Origin::Tab => return Task::ready(Err("Run it in its tab.".into())),
            Origin::Connection { connection, sql } => (connection.clone(), sql.clone()),
            Origin::File(path) => {
                let Some(project) = &self.project else {
                    return Task::ready(Err("Open a project to run saved queries.".into()));
                };
                let folder = project.model.read(cx).project.queries_dir();
                match read_saved(&folder, path) {
                    Ok(saved) => saved,
                    Err(error) => return Task::ready(Err(error)),
                }
            }
            Origin::Combined(sql) => {
                let inputs = self.inputs(sql);
                let sources: Vec<_> = inputs
                    .iter()
                    .map(|query| {
                        SqlSource::Table(SqlTable {
                            name: query.name.clone(),
                            results: query.set.clone(),
                        })
                    })
                    .collect();
                if let Some(query) = inputs.iter().find(|query| !query.has_rows()) {
                    return Task::ready(Err(self.unavailable(query.uid)));
                }
                let sql = sql.clone();
                return cx.spawn(async move |_, cx| {
                    let permit = crate::file_jobs::limiter().acquire().await;
                    cx.background_spawn(async move {
                        let _permit = permit;
                        Ok(Loaded {
                            set: combine(&sources, &sql)?,
                            ran_on: None,
                        })
                    })
                    .await
                });
            }
        };
        let db = self.connect(&connection, cx);
        cx.spawn(async move |_, _| {
            let db = db.await?;
            Ok(Loaded {
                ran_on: origin_of(&db),
                set: read(db.session.scoped(), sql).await?,
            })
        })
    }

    /// The queries `sql` reads.
    pub(super) fn inputs(&self, sql: &str) -> Vec<&Query> {
        let names = relations(sql);
        self.queries
            .iter()
            .filter(|query| names.contains(&query.name))
            .collect()
    }

    /// The combined queries that read `uid`.
    pub(super) fn dependents(&self, uid: u64) -> Vec<u64> {
        let Some(name) = self.query(uid).map(|query| &query.name) else {
            return Vec::new();
        };
        self.queries
            .iter()
            .filter(|query| match &query.origin {
                Origin::Combined(sql) => relations(sql).contains(name),
                _ => false,
            })
            .map(|query| query.uid)
            .collect()
    }

    /// Whether `uid` would read itself, through others, if it read `sql`.
    pub(super) fn loops(&self, uid: u64, sql: &str) -> bool {
        let mut seen = HashSet::new();
        let mut next: Vec<u64> = self.inputs(sql).iter().map(|query| query.uid).collect();
        while let Some(input) = next.pop() {
            if input == uid {
                return true;
            }
            if seen.insert(input)
                && let Some(Origin::Combined(sql)) = self.query(input).map(|query| &query.origin)
            {
                next.extend(self.inputs(sql).iter().map(|query| query.uid));
            }
        }
        false
    }

    pub(super) fn run_query(&mut self, uid: u64, cx: &mut Context<Self>) {
        let Some(origin) = self.query(uid).map(|query| query.origin.clone()) else {
            return;
        };
        if origin == Origin::Tab {
            return;
        }
        if let Origin::Combined(sql) = &origin {
            // Only a dashboard file changed by hand gets here. What reads it
            // is not told, as that may be itself.
            if self.loops(uid, sql) {
                let error = "It reads itself, through the queries it combines.";
                self.set_state(uid, State::Failed(error.into()), cx);
                return;
            }
            let inputs = self.inputs(sql);
            let failed = inputs
                .iter()
                .find(|input| matches!(input.state, State::Failed(_)))
                .map(|input| format!("It reads “{}”, which failed.", input.name));
            let state = match failed {
                Some(error) => Some(State::Failed(error)),
                None if inputs.iter().any(|input| !input.has_rows()) => Some(State::Waiting),
                None => None,
            };
            if let Some(state) = state {
                self.set_state(uid, state, cx);
                self.run_dependents(uid, cx);
                return;
            }
        }
        let fetch = self.fetch(&origin, cx);
        let task = cx.spawn(async move |this, cx| {
            let result = fetch.await;
            this.update(cx, |this, cx| this.received(uid, result, cx))
                .ok();
        });
        self.set_state(uid, State::Running(task), cx);
        self.run_dependents(uid, cx);
    }

    fn set_state(&mut self, uid: u64, state: State, cx: &mut Context<Self>) {
        if let Some(query) = self.query_mut(uid) {
            query.state = state;
        }
        cx.notify();
    }

    /// Takes the rows of a run, and runs what reads them.
    pub(super) fn received(
        &mut self,
        uid: u64,
        result: Result<Loaded, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(query) = self.query_mut(uid) else {
            return;
        };
        match result {
            Ok(loaded) => {
                // The panel works out the kinds the server did not report.
                query
                    .profile
                    .update(cx, |profile, cx| profile.load(loaded.set, cx));
                query.set = query.profile.read(cx).set.clone().unwrap_or_default();
                query.ran_on = loaded.ran_on;
                query.state = State::Ready;
                if self.current == uid {
                    self.details = None;
                }
                let gone = self
                    .filter_field
                    .is_some_and(|(q, i)| i >= self.set_of(q).columns().len());
                if gone {
                    self.close_values();
                }
                self.build_chart(cx);
            }
            Err(error) => {
                query.state = State::Failed(error);
                cx.notify();
            }
        }
        self.run_dependents(uid, cx);
    }

    pub(super) fn run_dependents(&mut self, uid: u64, cx: &mut Context<Self>) {
        for dependent in self.dependents(uid) {
            self.run_query(dependent, cx);
        }
    }

    /// Runs every query again. Those that read others follow them.
    pub(super) fn run_all(&mut self, cx: &mut Context<Self>) {
        let own: Vec<u64> = self
            .queries
            .iter()
            .filter(|query| !matches!(query.origin, Origin::Tab | Origin::Combined(_)))
            .map(|query| query.uid)
            .collect();
        for uid in own {
            self.run_query(uid, cx);
        }
        let idle: Vec<u64> = self
            .queries
            .iter()
            .filter(|query| {
                matches!(query.origin, Origin::Combined(_)) && matches!(query.state, State::Idle)
            })
            .map(|query| query.uid)
            .collect();
        for uid in idle {
            self.run_query(uid, cx);
        }
    }

    /// Shows `uid` in the chart editor, on a chart to begin with.
    pub(super) fn reset_editor(&mut self, uid: u64) {
        self.current = uid;
        self.spec = None;
        self.measures = vec![Measure::Rows.into()];
        self.formula = None;
        self.set_chart_title(String::new());
        self.sort = Sort::Natural;
        self.limit = None;
        self.set_notes(Notes::default());
        if self.shape == Shape::Text {
            self.shape = Shape::Bars;
        }
        self.output = None;
        self.details = None;
        self.close_values();
    }

    fn remove_query(&mut self, uid: u64, cx: &mut Context<Self>) {
        let Some(name) = self.query(uid).map(|query| query.name.clone()) else {
            return;
        };
        let charts = self
            .dashboard
            .charts
            .iter()
            .filter(|chart| chart.query == uid)
            .count();
        let reader = self
            .dependents(uid)
            .first()
            .and_then(|uid| self.query(*uid));
        let refused = match (charts, reader) {
            (0, None) => None,
            (0, Some(reader)) => Some(format!("“{}” reads “{name}”.", reader.name)),
            (1, _) => Some(format!(
                "A chart draws from “{name}”. Remove the chart first."
            )),
            (n, _) => Some(format!(
                "{n} charts draw from “{name}”. Remove the charts first."
            )),
        };
        if refused.is_some() {
            self.view_notice = refused;
            cx.notify();
            return;
        }
        self.queries.retain(|query| query.uid != uid);
        self.filters.retain(|filter| filter.only != Some(uid));
        if self.current == uid {
            let next = self.queries.first().map_or(0, |query| query.uid);
            self.reset_editor(next);
        }
        self.close_values();
        if let Some(first) = self.dashboard.charts.first().cloned() {
            self.use_chart(&first);
        }
        self.build_chart(cx);
    }

    /// Adds the rows an agent's query returned. Gives the name it got.
    pub(crate) fn add_agent_query(
        &mut self,
        db: &Db,
        name: &str,
        sql: String,
        events: Vec<Event>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Added, String> {
        let mut set = ResultSet::default();
        for event in events {
            match event {
                Event::Columns(names) => set = ResultSet::new(names),
                Event::Types(kinds) => set.set_kinds(kinds),
                Event::Batch(batch) => set.push(batch),
                _ => {}
            }
        }
        let origin = Origin::Connection {
            connection: db.name.to_string(),
            sql,
        };
        let loaded = Loaded {
            set,
            ran_on: origin_of(db),
        };
        self.added(origin, name, loaded, window, cx)
    }

    /// Combines the queries here for an agent, once `sql` ran.
    pub(crate) fn cross_agent_queries(
        &mut self,
        name: String,
        sql: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Task<Result<Added, String>>, String> {
        if self.inputs(&sql).is_empty() {
            let names: Vec<_> = self.queries.iter().map(|q| q.name.as_str()).collect();
            return Err(format!(
                "Read at least one query of this dashboard by its name: {}.",
                names.join(", ")
            ));
        }
        let origin = Origin::Combined(sql);
        let rows = self.fetch(&origin, cx);
        Ok(cx.spawn_in(window, async move |this, cx| {
            let rows = rows.await?;
            this.update_in(cx, |this, window, cx| {
                this.added(origin, &name, rows, window, cx)
            })
            .map_err(|_| "The user closed the dashboard.".to_owned())?
        }))
    }

    fn added(
        &mut self,
        origin: Origin,
        name: &str,
        loaded: Loaded,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Added, String> {
        let uid = self
            .add_query(origin, name, Some(loaded), window, cx)
            .ok_or(format!("A dashboard has up to {MAX_QUERIES} queries."))?;
        let query = self.query(uid).expect("just added");
        Ok((query.name.clone(), query.set.clone()))
    }

    pub(super) fn queries_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        toggle(
            "studio-queries",
            match self.queries.len() {
                0 => "Queries".to_string(),
                n => format!("Queries · {n}"),
            },
            self.queries_open,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.queries_open = !this.queries_open;
            this.close_values();
            cx.notify();
        }))
    }

    /// The query the Columns and Chart pages are about.
    pub(super) fn query_picker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let current = self.current;
        let entries: Vec<_> = self
            .queries
            .iter()
            .map(|query| (query.uid, query.name.clone()))
            .collect();
        let name = self
            .query(current)
            .map_or_else(|| "No query".to_owned(), |query| query.name.clone());
        picker(
            "studio-query",
            Some((AppIcon::Database.into(), theme::TEXT_SECONDARY)),
            name.into(),
            true,
        )
        .dropdown_menu(move |mut menu, _, _| {
            for (uid, name) in &entries {
                let uid = *uid;
                menu = menu.item(
                    item(name.clone(), &weak, move |this, _, cx| {
                        if this.current != uid {
                            this.reset_editor(uid);
                            this.build_chart(cx);
                        }
                    })
                    .checked(uid == current),
                );
            }
            menu
        })
    }

    /// Where another query can come from.
    pub(super) fn add_query_menu(
        &self,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let crossing = self
            .queries
            .iter()
            .any(|query| !query.set.columns().is_empty());
        picker(
            id,
            Some((IconName::Plus.into(), theme::TEXT_SECONDARY)),
            "Add query".into(),
            true,
        )
        .dropdown_menu(move |menu, _, cx| {
            let mut menu = menu
                .item(
                    item("New query…", &weak, |this, window, cx| {
                        this.new_query(window, cx)
                    })
                    .icon(AppIcon::Code),
                )
                .item(
                    item("Combine queries…", &weak, |this, window, cx| {
                        this.new_combination(window, cx)
                    })
                    .icon(AppIcon::Link)
                    .disabled(!crossing),
                );
            let Some(studio) = weak.upgrade() else {
                return menu;
            };
            let Some(project) = studio.read(cx).project.clone() else {
                return menu;
            };
            let profile = studio.read(cx).tab_query().map(|q| q.profile.entity_id());
            let open: Vec<_> = (project.open)(cx)
                .into_iter()
                .filter(|open| Some(open.profile) != profile && open.result.is_some())
                .collect();
            if !open.is_empty() {
                menu = menu.separator().label("Open tabs");
                for open in open {
                    let title = open.title.clone();
                    let open = Rc::new(open);
                    menu = menu.item(item(title, &weak, move |this, window, cx| {
                        this.take_open(&open, window, cx)
                    }));
                }
            }
            let saved = project.model.read(cx).project.queries();
            let saved: Vec<_> = saved.into_iter().filter(|entry| !entry.is_dir).collect();
            if !saved.is_empty() {
                menu = menu.separator().label("Saved queries");
                for entry in saved {
                    let label = entry.relative.with_extension("").display().to_string();
                    menu = menu.item(item(label, &weak, move |this, window, cx| {
                        let origin = Origin::File(entry.relative.clone());
                        this.add_query(origin, &entry.name(), None, window, cx);
                    }));
                }
            }
            menu.scrollable(true)
        })
    }

    /// Adds the query of an open tab, with the rows it shows there.
    fn take_open(&mut self, open: &OpenQuery, window: &mut Window, cx: &mut Context<Self>) {
        let origin = Origin::Connection {
            connection: open.db.name.to_string(),
            sql: open.sql.clone(),
        };
        let loaded = open.result.clone().map(|set| Loaded {
            set,
            ran_on: origin_of(&open.db),
        });
        self.add_query(origin, &open.title, loaded, window, cx);
    }

    /// What a dashboard with no charts says.
    pub(super) fn empty_board(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let ready = self.has_data();
        let text = if self.queries.is_empty() {
            "Add a query to chart its results.".to_owned()
        } else if ready {
            "No charts yet.".to_owned()
        } else {
            let failed = |query: &&Query| matches!(query.state, State::Failed(_));
            let query = self.queries.iter().find(failed);
            let query = query.or(self.queries.first());
            self.unavailable(query.map_or(0, |query| query.uid))
        };
        v_flex()
            .size_full()
            .p(px(24.))
            .gap(px(14.))
            .items_center()
            .justify_center()
            .child(
                div()
                    .max_w(px(460.))
                    .text_center()
                    .text_color(color(theme::TEXT_SECONDARY))
                    .child(text),
            )
            .when(self.queries.is_empty(), |v| {
                v.child(self.add_query_menu("empty-add-query", cx))
            })
            .when(ready, |v| v.child(self.add_chart_button(cx)))
    }

    pub(super) fn has_data(&self) -> bool {
        self.queries
            .iter()
            .any(|query| !query.set.columns().is_empty())
    }

    /// Runs the queries again, when any is the dashboard's own.
    pub(super) fn reload_button(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        self.queries
            .iter()
            .any(|query| !matches!(query.origin, Origin::Tab))
            .then(|| {
                chrome::icon_button(
                    "run-queries",
                    AppIcon::Reload,
                    "Run every query again",
                    true,
                )
                .on_click(cx.listener(|this, _, _, cx| this.run_all(cx)))
            })
    }

    fn view_columns(&mut self, uid: u64, cx: &mut Context<Self>) {
        if self.current != uid {
            self.reset_editor(uid);
        }
        self.close_values();
        self.columns_page = true;
        self.build_chart(cx);
    }

    fn query_row(&self, query: &Query, cx: &mut Context<Self>) -> impl IntoElement {
        let uid = query.uid;
        let (tone, status) = match &query.state {
            State::Ready if query.set.columns().is_empty() => {
                (theme::TEXT_QUIET, "No results".to_owned())
            }
            State::Ready => (
                theme::GREEN,
                match query.set.rows() {
                    1 => "1 row".to_owned(),
                    n => format!("{} rows", thousands(n as u64)),
                },
            ),
            State::Idle => (theme::TEXT_QUIET, "Not run yet".to_owned()),
            State::Running(_) => (theme::ACCENT, "Running…".to_owned()),
            State::Waiting => (theme::TEXT_QUIET, "Waiting".to_owned()),
            State::Failed(error) => (theme::AMBER, error.clone()),
        };
        let source = match &query.origin {
            Origin::Tab => "Result of a tab".to_owned(),
            Origin::Connection { connection, .. } => connection.clone(),
            Origin::File(path) => format!("Saved · {}", path.with_extension("").display()),
            Origin::Combined(sql) => {
                let names: Vec<_> = self.inputs(sql).iter().map(|q| q.name.clone()).collect();
                format!("Combines {}", names.join(", "))
            }
        };
        let tip = format!("{source}\n{status}");
        let weak = cx.entity().downgrade();
        let on_tab = query.on_tab();
        let rows = !query.set.columns().is_empty();
        h_flex()
            .id(("dashboard-query", uid as usize))
            .px(px(8.))
            .py(px(6.))
            .gap(px(8.))
            .rounded(px(6.))
            .hover(|s| s.bg(color(theme::ACTIVE)))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .child(chrome::dot(tone))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(query.name.clone()))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(color(theme::TEXT_SECONDARY))
                            .child(format!("{source} · {status}")),
                    ),
            )
            .child(
                Button::new(("query-menu", uid as usize))
                    .ghost()
                    .compact()
                    .icon(IconName::Ellipsis)
                    .accessibility_label(format!("Options of {}", query.name))
                    .tooltip("Query options")
                    .dropdown_menu(move |menu, _, _| {
                        menu.item(
                            item("Edit…", &weak, move |this, window, cx| {
                                this.edit_query(uid, window, cx)
                            })
                            .disabled(on_tab),
                        )
                        .item(
                            item("Run", &weak, move |this, _, cx| this.run_query(uid, cx))
                                .disabled(on_tab),
                        )
                        .item(
                            item("View rows", &weak, move |this, window, cx| {
                                this.show_rows(uid, Vec::new(), window, cx)
                            })
                            .disabled(!rows),
                        )
                        .item(
                            item("View columns", &weak, move |this, _, cx| {
                                this.view_columns(uid, cx)
                            })
                            .disabled(!rows),
                        )
                        .separator()
                        .item(
                            item("Remove", &weak, move |this, _, cx| {
                                this.remove_query(uid, cx)
                            })
                            .disabled(on_tab),
                        )
                    }),
            )
    }

    pub(super) fn query_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w(px(LIST_WIDTH))
            .flex_shrink_0()
            .h_full()
            .border_r_1()
            .border_color(color(theme::HAIRLINE))
            .bg(color(theme::SIDEBAR))
            .child(
                div()
                    .px(px(12.))
                    .pt(px(12.))
                    .pb(px(6.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Queries"),
            )
            .child(
                div()
                    .id("dashboard-queries")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(6.))
                    .children(
                        self.queries
                            .iter()
                            .map(|query| self.query_row(query, cx).into_any_element()),
                    ),
            )
            .child(
                div()
                    .p(px(10.))
                    .border_t_1()
                    .border_color(color(theme::HAIRLINE))
                    .child(self.add_query_menu("add-query", cx)),
            )
    }
}

#[cfg(test)]
impl Studio {
    /// Each chart of the dashboard: its groups and their first measure, by
    /// name. Empty for a chart with nothing to draw.
    pub(crate) fn test_totals(&self) -> Vec<Vec<(String, Option<f64>)>> {
        let totals = |i: usize| {
            let Some(Ok(pivot)) = self.dashboard.results.get(i) else {
                return Vec::new();
            };
            let mut totals: Vec<_> = pivot
                .groups
                .iter()
                .zip(&pivot.cells)
                .map(|(group, row)| {
                    let value = row[0].as_ref().and_then(|cell| cell.value);
                    (caption(group), value)
                })
                .collect();
            totals.sort_by(|a, b| a.0.cmp(&b.0));
            totals
        };
        (0..self.dashboard.charts.len()).map(totals).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use kuery_core::result_set::BatchBuilder;

    fn rows(columns: [&str; 2], rows: &[[&str; 2]]) -> Loaded {
        let mut set = ResultSet::new(columns.map(String::from).to_vec());
        let mut batch = BatchBuilder::new(2, rows.len());
        for row in rows {
            batch.push_row(|i| Some(row[i]));
        }
        set.push(batch.finish());
        Loaded { set, ran_on: None }
    }

    fn targets() -> Loaded {
        rows(
            ["region", "target"],
            &[["West", "10"], ["East", "20"], ["North", "5"]],
        )
    }

    fn sql(connection: &str) -> Origin {
        Origin::Connection {
            connection: connection.into(),
            sql: "select 1".into(),
        }
    }

    fn update<R>(
        cx: &mut TestAppContext,
        window: gpui_kit::AnyWindowHandle,
        studio: &Entity<Studio>,
        f: impl FnOnce(&mut Studio, &mut Window, &mut Context<Studio>) -> R,
    ) -> R {
        let done = cx
            .update_window(window, |_, window, cx| {
                let done = studio.update(cx, |studio, cx| f(studio, window, cx));
                window.draw(cx).clear(cx);
                done
            })
            .unwrap();
        cx.run_until_parked();
        done
    }

    /// Queries take time: the engine runs on threads of its own.
    fn wait(cx: &mut TestAppContext, studio: &Entity<Studio>, done: impl Fn(&Studio) -> bool) {
        for _ in 0..500 {
            cx.run_until_parked();
            if studio.read_with(cx, |studio, _| done(studio)) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("timed out");
    }

    #[test]
    fn finds_the_queries_sql_reads() {
        assert_eq!(
            relations("with x as (select * from a) select * from x join \"B c\" on 1=1"),
            ["a", "x", "B c"]
        );
        assert_eq!(relations("select * from s.a"), Vec::<String>::new());
        assert_eq!(relations("not sql"), Vec::<String>::new());
    }

    #[test]
    fn saved_queries_stay_in_their_folder() {
        let dir = std::env::temp_dir().join(format!("kuery-saved-{}", crate::project::new_id()));
        let queries = dir.join("queries");
        std::fs::create_dir_all(queries.join("monthly")).unwrap();
        std::fs::write(dir.join("out.sql"), "-- connection: local\nselect 1").unwrap();
        std::fs::write(
            queries.join("monthly/in.sql"),
            "-- connection: local\nselect 2;\n",
        )
        .unwrap();
        std::fs::write(queries.join("bare.sql"), "select 3").unwrap();
        assert_eq!(
            read_saved(&queries, Path::new("monthly/in.sql")).unwrap(),
            ("local".to_owned(), "select 2;".to_owned())
        );
        let outside = dir.join("out.sql");
        for path in [Path::new("../out.sql"), &outside, Path::new("bare.sql")] {
            assert!(read_saved(&queries, path).is_err(), "{path:?}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[gpui::test]
    fn a_combined_query_follows_those_it_reads(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (window, studio, source) = super::super::tests::open_studio(cx);
        cx.run_until_parked();
        let (targets_uid, crossed) = update(cx, window, &studio, |studio, window, cx| {
            assert_eq!(studio.tab_query().unwrap().name, "orders");
            let targets = studio
                .add_query(sql("crm"), "Targets", Some(targets()), window, cx)
                .unwrap();
            let sql = "select o.region, t.target from orders o join targets t \
                       on o.region = t.region";
            let crossed = studio
                .add_query(Origin::Combined(sql.into()), "targets", None, window, cx)
                .unwrap();
            assert_eq!(studio.query(crossed).unwrap().name, "targets_2");
            (targets, crossed)
        });
        wait(cx, &studio, |studio| studio.set_of(crossed).rows() == 3);

        // New rows on either side reach it.
        cx.update(|cx| {
            source.update(cx, |source, cx| {
                let only = rows(["region", "amount"], &[["East", "1"]]);
                source.load(only.set, cx)
            })
        });
        wait(cx, &studio, |studio| studio.set_of(crossed).rows() == 1);
        update(cx, window, &studio, |studio, _, cx| {
            let twice = rows(["region", "target"], &[["East", "1"], ["East", "2"]]);
            studio.received(targets_uid, Ok(twice), cx);
        });
        wait(cx, &studio, |studio| studio.set_of(crossed).rows() == 2);

        // A failure is told, and what others read is not removed.
        update(cx, window, &studio, |studio, _, cx| {
            studio.received(targets_uid, Err("no route".into()), cx);
            assert!(studio.unavailable(crossed).contains("targets"));
            assert!(matches!(
                studio.query(crossed).unwrap().state,
                State::Failed(_)
            ));
            studio.remove_query(targets_uid, cx);
            assert!(studio.view_notice.take().unwrap().contains("targets_2"));
            assert!(studio.loops(targets_uid, "select * from targets_2"));
            assert!(studio.loops(crossed, "select * from targets_2"));
            assert!(!studio.loops(crossed, "select * from orders"));
            studio.remove_query(crossed, cx);
            studio.remove_query(targets_uid, cx);
            assert_eq!(studio.queries.len(), 1);
        });
    }

    #[gpui::test]
    fn the_columns_of_a_query_lead_back_to_its_dashboard(cx: &mut TestAppContext) {
        let (window, studio, _source) = super::super::tests::open_studio(cx);
        cx.run_until_parked();
        let uid = update(cx, window, &studio, |studio, window, cx| {
            studio.finish_tile(true, cx);
            studio
                .add_query(sql("crm"), "targets", Some(targets()), window, cx)
                .unwrap()
        });
        let before = studio.read_with(cx, |studio, _| studio.test_totals());
        update(cx, window, &studio, |studio, _, cx| {
            studio.view_columns(uid, cx);
            assert!(studio.page() == Page::Columns && studio.current == uid);
        });
        update(cx, window, &studio, |studio, _, cx| {
            studio.show_page(Page::Dashboard, cx);
            assert!(studio.page() == Page::Dashboard);
        });
        let after = studio.read_with(cx, |studio, _| studio.test_totals());
        assert_eq!(after, before);
        assert_eq!(after.len(), 1);
    }

    #[gpui::test]
    fn filters_reach_every_query_with_the_field_or_only_one(cx: &mut TestAppContext) {
        let (window, studio, _source) = super::super::tests::open_studio(cx);
        cx.run_until_parked();
        let uid = update(cx, window, &studio, |studio, window, cx| {
            studio.spec = Some(Spec {
                dimension: 0,
                period: None,
                series: None,
            });
            studio.measures = vec![Measure::Rows.into()];
            studio.finish_tile(true, cx);
            let uid = studio
                .add_query(sql("crm"), "targets", Some(targets()), window, cx)
                .unwrap();
            let mut chart = studio.dashboard.charts[0].clone();
            chart.query = uid;
            studio.dashboard.charts.push(chart);
            studio.cross_filter(0, &[(0, Match::Value("West".into()))], cx);
            uid
        });
        let groups = |cx: &mut TestAppContext| -> Vec<Vec<String>> {
            let totals = studio.read_with(cx, |studio, _| studio.test_totals());
            let names = |chart: Vec<(String, _)>| chart.into_iter().map(|(name, _)| name);
            totals.into_iter().map(|c| names(c).collect()).collect()
        };
        assert_eq!(groups(cx), [["West"], ["West"]]);
        update(cx, window, &studio, |studio, _, cx| {
            studio.filters[0].only = Some(uid);
            studio.build_chart(cx);
        });
        let shown = groups(cx);
        assert_eq!((shown[0].len(), shown[1].len()), (2, 1));
        // A field the other query lacks leaves its charts whole.
        update(cx, window, &studio, |studio, _, cx| {
            studio.filters.clear();
            studio.cross_filter(0, &[(2, Match::Value("12".into()))], cx);
        });
        let shown = groups(cx);
        assert_eq!((shown[0].len(), shown[1].len()), (1, 3));
    }

    #[gpui::test]
    fn charts_keep_their_fields_by_name_when_a_query_changes(cx: &mut TestAppContext) {
        let (window, studio, _source) = super::super::tests::open_studio(cx);
        cx.run_until_parked();
        let uid = update(cx, window, &studio, |studio, window, cx| {
            studio.spec = Some(Spec {
                dimension: 0,
                period: None,
                series: None,
            });
            studio.measures = vec![Measure::Rows.into()];
            studio.finish_tile(true, cx);
            let uid = studio
                .add_query(sql("crm"), "targets", Some(targets()), window, cx)
                .unwrap();
            studio.dashboard.charts[0].query = uid;
            studio.build_chart(cx);
            uid
        });
        let before = studio.read_with(cx, |studio, _| studio.test_totals());
        assert_eq!(before[0].len(), 3);
        // The columns swap places.
        update(cx, window, &studio, |studio, _, cx| {
            let swapped = rows(["target", "region"], &[["10", "West"], ["20", "East"]]);
            studio.received(uid, Ok(swapped), cx);
        });
        studio.read_with(cx, |studio, _| {
            assert_eq!(studio.test_totals()[0][0].0, "East");
        });
        // The field goes, and comes back.
        update(cx, window, &studio, |studio, _, cx| {
            let other = rows(["target", "area"], &[["10", "West"], ["20", "East"]]);
            studio.received(uid, Ok(other), cx);
        });
        studio.read_with(cx, |studio, _| {
            let why = studio.blocked(&studio.dashboard.charts[0]).unwrap();
            assert!(why.contains("region"), "{why}");
        });
        update(cx, window, &studio, |studio, _, cx| {
            studio.received(uid, Ok(targets()), cx)
        });
        let after = studio.read_with(cx, |studio, _| studio.test_totals());
        assert_eq!(after, before);
    }
}
