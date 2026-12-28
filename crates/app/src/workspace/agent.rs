//! Resolve names through this window's explorer on every call. Never open a
//! saved connection or serialize its settings for an agent.

mod catalog;
mod sessions;

use sessions::AgentDb;
pub(crate) use sessions::AgentSessions;

use super::{DataFileTabs as _, Db, Tab, WorkspaceView, WriteKind};
use crate::agent_queries::{Execution, Fault, Outcome, Request};
use crate::connection::SessionKey;
use crate::history::HistoryEntry;
use crate::mcp::{Answer, Operation};
use crate::write_mode::{self, Review};
use futures::channel::oneshot;
use futures::future::{Either, select};
use gpui_kit::{
    App, AppContext as _, AsyncApp, Context, EntityId, PromptLevel, SharedString, Task, WeakEntity,
    Window,
};
use kuery_core::catalog::TableRef;
use kuery_core::result_set::ResultSet;
use kuery_core::session::{Access, Event, QueryError, RunOptions, Session};
use serde_json::json;
use sqlparser::ast::Statement;
use sqlparser::parser::Parser;
use std::pin::pin;

const MAX_ROWS: usize = 100;
const MAX_BYTES: usize = 64 * 1024;
const MAX_SQL: usize = 32 * 1024;

impl Tab {
    fn agent_grid<'a>(
        &'a self,
        cx: &'a App,
    ) -> Option<(&'a crate::results::ResultsDelegate, &'a str)> {
        match self {
            Tab::Query(tab) => tab.read(cx).agent_grid(cx),
            Tab::FileQuery(tab) => tab.read(cx).agent_grid(cx),
            _ => None,
        }
    }
}

/// Local picker only. Listing tabs never copies SQL or materializes result rows.
pub(crate) struct MentionTab<'a> {
    tab: &'a Tab,
    pub id: EntityId,
    pub title: SharedString,
    pub connection: SharedString,
    pub active: bool,
    dialect: &'static str,
}

impl MentionTab<'_> {
    pub fn result(&self, cx: &App) -> Option<(u64, usize)> {
        let (grid, _) = self.tab.agent_grid(cx)?;
        Some((grid.generation(), grid.shown().rows()))
    }

    pub fn snapshot(
        &self,
        generation: Option<u64>,
        read_editor: bool,
        cx: &App,
    ) -> Result<Task<Answer>, String> {
        let mut data = json!({"tab": self.title.as_str(), "connection": self.connection.as_str(), "dialect": self.dialect});
        if let Some(generation) = generation {
            let (grid, sql) = self
                .tab
                .agent_grid(cx)
                .filter(|(grid, _)| grid.generation() == generation)
                .ok_or("Results changed. Select the result again.")?;
            let set = grid.shown().clone();
            data["visible_rows"] = json!(set.rows());
            if read_editor && sql.len() <= MAX_SQL {
                data["executed_sql"] = json!(sql);
            }
            return Ok(cx.background_spawn(async move {
                data["sample"] = sample(&set)?;
                Ok(data)
            }));
        }
        if !read_editor {
            return Err("Reading SQL is disabled.".into());
        }
        let sql = match self.tab {
            Tab::Query(tab) => tab.read(cx).text(cx),
            Tab::FileQuery(tab) => tab.read(cx).text(cx),
            _ => return Err("Choose an SQL tab.".into()),
        };
        if sql.trim().is_empty() || sql.len() > MAX_SQL {
            return Err(
                "Choose a nonempty SQL tab up to 32 KiB or use @editor for a selection.".into(),
            );
        }
        data["sql"] = sql.into();
        Ok(Task::ready(Ok(data)))
    }
}

impl WorkspaceView {
    pub(crate) fn mention_tabs<'a>(
        &'a self,
        allowed: &'a [SessionKey],
        cx: &'a App,
    ) -> impl Iterator<Item = MentionTab<'a>> {
        self.tabs
            .iter()
            .enumerate()
            .filter_map(move |(index, tab)| {
                let (title, connection, dialect) = match tab {
                    Tab::Query(query) => {
                        let query = query.read(cx);
                        let db = query.db();
                        if !allowed.iter().any(|key| key.matches(db)) {
                            return None;
                        }
                        (query.title(), db.name.clone(), db.session.dialect().name)
                    }
                    Tab::FileQuery(query) => {
                        (query.read(cx).title(), "Local files".into(), "Polars SQL")
                    }
                    _ => return None,
                };
                Some(MentionTab {
                    tab,
                    id: tab.id(),
                    title,
                    connection,
                    dialect,
                    active: index == self.active,
                })
            })
    }

    pub(crate) fn agent_target(&self, cx: &gpui_kit::App) -> Option<crate::agent_panel::Target> {
        match self.tabs.get(self.active)? {
            Tab::Query(tab) => Some(tab.read(cx).agent_target(cx)),
            Tab::FileQuery(tab) => Some(tab.read(cx).agent_target(cx)),
            _ => None,
        }
    }

    pub(crate) fn mention_tables<'a>(
        &'a self,
        cx: &'a gpui_kit::App,
    ) -> impl Iterator<Item = (&'a Db, &'a kuery_core::catalog::TableInfo)> {
        self.explorer.read(cx).open_tables()
    }

    pub(crate) fn agent_databases(&self, cx: &gpui_kit::App) -> Vec<Db> {
        let explorer = self.explorer.read(cx);
        explorer
            .open_connections()
            .into_iter()
            .filter_map(|name| explorer.db_by_name(&name))
            .collect()
    }

    /// Lists `request` as running, runs `work` for it, and says how it ended.
    fn run_agent<F>(
        &self,
        request: Request,
        work: impl FnOnce(Execution) -> F,
        cx: &mut Context<Self>,
    ) -> Task<Answer>
    where
        F: Future<Output = Outcome> + Send + 'static,
    {
        let queries = self.agent_queries.clone();
        let (id, execution) = queries.update(cx, |queries, cx| queries.add(request, cx));
        let stop = execution.until_dropped();
        let work = cx.background_spawn(work(execution));
        cx.spawn(async move |_, cx| {
            let outcome = work.await;
            let answer = queries.update(cx, |queries, cx| queries.finish(id, outcome, cx));
            drop(stop);
            answer
        })
    }

    /// Lists `request` as waiting for the user, whom `work` asks.
    fn ask_agent(
        &self,
        request: Request,
        cx: &mut Context<Self>,
        work: impl AsyncFnOnce(WeakEntity<Self>, u64, Execution, &mut AsyncApp) -> Outcome + 'static,
    ) -> Task<Answer> {
        let queries = self.agent_queries.clone();
        let (id, execution) = queries.update(cx, |queries, cx| queries.add(request, cx));
        let stop = execution.until_dropped();
        cx.spawn(async move |this, cx| {
            let outcome = work(this, id, execution, cx).await;
            let answer = queries.update(cx, |queries, cx| queries.finish(id, outcome, cx));
            drop(stop);
            answer
        })
    }

    /// [`Self::agent_operation`] for a tool call, with the id of the agent
    /// query it lists, if it uses a database.
    pub(crate) fn agent_call(
        &mut self,
        operation: Operation,
        agent: &SharedString,
        allowed: &[SessionKey],
        sessions: &AgentSessions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Task<Answer>, Option<u64>) {
        let before = self.agent_queries.read(cx).last();
        let answer = self.agent_operation(operation, agent, allowed, sessions, window, cx);
        let last = self.agent_queries.read(cx).last();
        (answer, (last != before).then_some(last))
    }

    /// `agent` names who asks, for the list of agent queries.
    pub(crate) fn agent_operation(
        &mut self,
        operation: Operation,
        agent: &SharedString,
        allowed: &[SessionKey],
        sessions: &AgentSessions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Answer> {
        self.dispatch_agent(operation, agent, allowed, sessions, window, cx)
            .unwrap_or_else(|message| Task::ready(Err(message)))
    }

    fn dispatch_agent(
        &mut self,
        operation: Operation,
        agent: &SharedString,
        allowed: &[SessionKey],
        sessions: &AgentSessions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Task<Answer>, String> {
        use Operation::*;
        let explorer = self.explorer.read(cx);
        let permitted = |db: &Db| allowed.iter().any(|key| key.matches(db));
        if matches!(
            operation,
            ReadEditor {} | ReadResults {} | AttachPlan | ProposeEdit { .. }
        ) && self
            .tabs
            .get(self.active)
            .and_then(|tab| tab.db(cx))
            .is_some_and(|db| !permitted(&db))
        {
            return Err("The active connection is outside this session’s permissions.".into());
        }
        let resolve = |connection: &str| {
            explorer
                .db_by_name(connection)
                .filter(permitted)
                .ok_or_else(|| "Choose a connected SQL database from list_connections.".to_owned())
        };
        let value = match operation {
            AgentPermission(detail) => {
                let answer = window.prompt(
                    PromptLevel::Warning,
                    "Allow this agent tool call once?",
                    Some(&detail),
                    &["Deny", "Allow Once"],
                    cx,
                );
                return Ok(cx.spawn(async move |_, _| {
                    if matches!(answer.await, Ok(1)) {
                        Ok(json!({}))
                    } else {
                        Err("The user declined the tool call.".into())
                    }
                }));
            }
            ListConnections {} => {
                let active = self.active_db(cx);
                let connections: Vec<_> = explorer.open_connections().into_iter()
                    .filter_map(|name| explorer.db_by_name(&name))
                    .filter(permitted)
                    .map(|db| json!({
                        "connection": db.name.as_str(),
                        "dialect": db.session.dialect().name,
                        "environment": db.environment.name(),
                        "active": active.as_ref().is_some_and(|current| db.same_session(current)),
                    })).collect();
                json!({"connections":connections})
            }
            AttachPlan => {
                let Some(Tab::Query(tab)) = self.tabs.get(self.active) else {
                    return Err("Open a SQL tab with a plan.".into());
                };
                let plan = tab
                    .read(cx)
                    .agent_plan(cx)
                    .ok_or("Run Explain first to attach its plan.")?;
                let end = plan.floor_char_boundary(MAX_BYTES.min(plan.len()));
                json!({"plan":&plan[..end],"truncated":end<plan.len()})
            }
            AttachHistory => {
                let entries: Vec<_> = explorer.recent_sql().iter()
                    .filter(|entry| entry.language.is_none() && resolve(&entry.connection).is_ok())
                    .take(5).map(|entry|json!({"connection":entry.connection,"sql":entry.sql,"failed":entry.failed})).collect();
                if entries.is_empty() {
                    return Err("No SQL history for shared connections.".into());
                }
                json!({"queries": entries})
            }
            ReadEditor {} => {
                let (dialect, sql) = self
                    .agent_sql(cx)
                    .ok_or("Open an SQL editor in Kuery first.")?;
                if sql.len() > MAX_SQL {
                    return Err("Select a smaller SQL fragment in Kuery.".into());
                }
                json!({"dialect": dialect, "sql":sql, "connection":self.active_db(cx).map(|db| db.name.to_string())})
            }
            ProposeEdit { original_sql, sql } => {
                check_size(&sql)?;
                let target = self.agent_target(cx).ok_or("Open an SQL editor first.")?;
                if target.sql() != original_sql {
                    return Err("The editor changed. Read the current SQL again.".into());
                }
                self.agent
                    .as_ref()
                    .ok_or("Chat closed.")?
                    .update(cx, |panel, cx| panel.propose(target, sql, cx))?;
                json!({"status":"awaiting user review","applied":false,"executed":false})
            }
            ReadResults {} => {
                let (grid, _) = self
                    .tabs
                    .get(self.active)
                    .and_then(|tab| tab.agent_grid(cx))
                    .ok_or("No completed SQL result in the active tab.")?;
                let set = grid.shown().clone();
                return Ok(cx.background_spawn(async move { sample(&set) }));
            }
            ListSchemas { connection } => {
                let db = resolve(&connection)?;
                let request = Request::new(agent, &db, "list_schemas");
                let db = sessions.on(&db);
                let work = async move |execution: Execution| {
                    let db = db.ready(&execution).await?;
                    let catalog = db.session.overview().await?;
                    Ok(json!({"schemas":catalog.schemas}))
                };
                return Ok(self.run_agent(request, work, cx));
            }
            ListTables { connection, schema } => {
                let db = resolve(&connection)?;
                let request = Request::new(agent, &db, "list_tables");
                let db = sessions.on(&db);
                let work = async move |execution: Execution| {
                    let db = db.ready(&execution).await?;
                    let catalog = db.session.overview().await?;
                    let tables: Vec<_> = catalog.tables.iter().filter(|t| t.table.schema == schema)
                        .map(|t| json!({"name":t.table.name,"kind":t.kind.label(),"estimated_rows":t.estimated_rows})).collect();
                    Ok(json!({"schema":schema, "tables":tables}))
                };
                return Ok(self.run_agent(request, work, cx));
            }
            DescribeTable {
                connection,
                schema,
                table,
            } => {
                let db = resolve(&connection)?;
                let request = Request::new(agent, &db, "describe_table");
                let db = sessions.on(&db);
                let work = async move |execution: Execution| {
                    let db = db.ready(&execution).await?;
                    let definition = db.session.definition(TableRef::new(schema, table)).await?;
                    let columns: Vec<_> = definition.columns.iter().map(|col| json!({
                        "name":col.name, "type":col.data_type, "nullable":col.nullable,
                        "primary_key":col.primary_key,
                        "references":col.foreign_key.as_ref().map(|fk| json!({
                            "schema":fk.table.schema, "table":fk.table.name, "column":fk.column
                        })),
                    })).collect();
                    let indexes: Vec<_> = definition.indexes.iter().map(|idx| json!({
                        "name":idx.name, "unique":idx.unique, "primary":idx.primary, "definition":idx.definition
                    })).collect();
                    Ok(json!({"columns":columns, "indexes":indexes}))
                };
                return Ok(self.run_agent(request, work, cx));
            }
            ListIndexes(ref args)
            | ListConstraints(ref args)
            | GetRelationships(ref args)
            | GetTableStats(ref args)
            | GetTableDdl(ref args) => {
                let db = resolve(&args.connection)?;
                let tool = match operation {
                    ListIndexes(_) => "list_indexes",
                    ListConstraints(_) => "list_constraints",
                    GetRelationships(_) => "get_relationships",
                    GetTableStats(_) => "get_table_stats",
                    _ => "get_table_ddl",
                };
                let request = Request::new(agent, &db, tool);
                let db = sessions.on(&db);
                let table = TableRef::new(&args.schema, &args.table);
                let work = async move |execution: Execution| {
                    catalog::inspect(&db.ready(&execution).await?, table, operation).await
                };
                return Ok(self.run_agent(request, work, cx));
            }
            CompareSchemas {
                source_connection,
                source_schema,
                target_connection,
                target_schema,
                after_table,
            } => {
                let source = resolve(&source_connection)?;
                let target = resolve(&target_connection)?;
                let request = Request::new(agent, &source, "compare_schemas").and(&target);
                let source = sessions.on(&source);
                let target = sessions.on(&target);
                let work = async move |execution: Execution| {
                    let (source, target) =
                        futures::try_join!(source.ready(&execution), target.ready(&execution))?;
                    catalog::compare(&source, source_schema, &target, target_schema, after_table)
                        .await
                };
                return Ok(self.run_agent(request, work, cx));
            }
            ProposeMigration { connection, sql } => {
                let db = resolve(&connection)?;
                check_size(&sql)?;
                let answer = window.prompt(
                    PromptLevel::Warning,
                    &format!("Review a migration for {} ({})?", db.name, db.environment.label()),
                    Some("Opens a new read-only SQL tab. Nothing will be executed or saved. Inspect the entire script before choosing whether to run it."),
                    &["Cancel", "Open Draft"], cx,
                );
                return Ok(cx.spawn_in(window, async move |this, cx| {
                    if !matches!(answer.await, Ok(1)) {
                        return Err("The user declined the migration draft.".into());
                    }
                    this.update_in(cx, |view, window, cx| {
                        if !view
                            .explorer
                            .read(cx)
                            .db_by_name(&connection)
                            .is_some_and(|current| current.same_session(&db))
                        {
                            return Err("The connection changed. Request review again.".into());
                        }
                        view.open_query(
                            db,
                            Some("Migration review".into()),
                            Some(sql),
                            None,
                            window,
                            cx,
                        );
                        Ok(json!({"opened":true,"executed":false,"saved":false}))
                    })
                    .map_err(|_| "Project closed.")?
                }));
            }
            OpenDiagram { connection, schema } => {
                let db = resolve(&connection)?;
                self.open_diagram(db, schema, window, cx);
                json!({"opened":true})
            }
            OpenQuery { connection, sql } => {
                check_size(&sql)?;
                let db = resolve(&connection)?;
                self.open_query(db, None, Some(sql), None, window, cx);
                json!({"opened":true,"executed":false})
            }
            QuerySql { connection, sql } => {
                check_size(&sql)?;
                let db = resolve(&connection)?;
                let request = Request::new(agent, &db, "query_sql").sql(&sql);
                let db = sessions.on(&db);
                let statement = sql.clone();
                let work = async move |execution: Execution| {
                    read(&db.ready(&execution).await?, statement).await
                };
                let job = self.run_agent(request, work, cx);
                return Ok(cx.spawn(async move |this, cx| {
                    let answer = job.await;
                    let outcome = match &answer {
                        Ok(value) => format!(
                            "MCP · {} rows shared",
                            value["rows"].as_array().map_or(0, Vec::len)
                        ),
                        Err(message) => format!("MCP · {message}"),
                    };
                    let entry = HistoryEntry::now(&connection, &sql, outcome, answer.is_err());
                    this.update(cx, |view, cx| {
                        view.explorer
                            .update(cx, |explorer, cx| explorer.record(entry, cx))
                    })
                    .ok();
                    answer
                }));
            }
            ExplainQuery { connection, sql } => {
                let db = resolve(&connection)?;
                check_plan(&db, &sql)?;
                let request = Request::new(agent, &db, "explain_query").sql(&sql);
                let db = sessions.on(&db);
                let work = async move |execution: Execution| {
                    plan(&db.ready(&execution).await?, sql, false).await
                };
                return Ok(self.run_agent(request, work, cx));
            }
            ExplainAnalyze { connection, sql } => {
                let db = resolve(&connection)?;
                check_plan(&db, &sql)?;
                check_reviewable(&sql)?;
                let confirmation = window.prompt(
                    PromptLevel::Warning,
                    &format!(
                        "Run EXPLAIN ANALYZE on {} ({})?",
                        db.name,
                        db.environment.label()
                    ),
                    Some(&format!(
                        "{}\nThis executes the query and shares the measured plan.\n\n{sql}",
                        db.target
                    )),
                    &["Cancel", "Run and Measure"],
                    cx,
                );
                let sessions = sessions.clone();
                let request = Request::new(agent, &db, "explain_analyze")
                    .sql(&sql)
                    .needs_approval();
                return Ok(
                    self.ask_agent(request, cx, async move |this, id, execution, cx| {
                        if !matches!(confirmation.await, Ok(1)) {
                            return Err(Fault::Declined(
                                "The user declined EXPLAIN ANALYZE.".into(),
                            ));
                        }
                        let unchanged = this
                            .read_with(cx, |view, cx| {
                                view.explorer
                                    .read(cx)
                                    .db_by_name(&connection)
                                    .is_some_and(|current| db.same_session(&current))
                            })
                            .unwrap_or(false);
                        if !unchanged {
                            return Err("Connection changed. Request approval again.".into());
                        }
                        this.update(cx, |view, cx| {
                            view.agent_queries
                                .update(cx, |queries, cx| queries.approve(id, cx))
                        })
                        .ok();
                        plan(&sessions.on(&db).ready(&execution).await?, sql, true).await
                    }),
                );
            }
            RequestWrite { connection, sql } => {
                let db = resolve(&connection)?;
                return self.request_agent_write(agent, db, sql, window, cx);
            }
            ReadStudio {} => {
                let studio = self.agent_studio(allowed, cx)?;
                let (set, mut state) = studio.read(cx).agent_state();
                return Ok(cx.background_spawn(async move {
                    state["sample"] = sample(&set).unwrap_or(serde_json::Value::Null);
                    Ok(state)
                }));
            }
            ProposeStudioView { view } => {
                let studio = self.agent_studio(allowed, cx)?;
                let proposal = studio.read(cx).check_agent_view(&view)?;
                let title = studio.read(cx).title();
                let answer = window.prompt(
                    PromptLevel::Info,
                    &format!("Show the agent’s view in {title}?"),
                    Some(&format!(
                        "{}\n\nIt replaces the current chart or dashboard. Nothing is saved.",
                        proposal.summary
                    )),
                    &["Cancel", "Show View"],
                    cx,
                );
                let studio = studio.downgrade();
                return Ok(cx.spawn(async move |_, cx| {
                    if !matches!(answer.await, Ok(1)) {
                        return Err("The user declined the view.".into());
                    }
                    studio
                        .update(cx, |studio, cx| studio.apply_agent_view(proposal, cx))
                        .map_err(|_| "Studio closed.".to_owned())?
                        .await
                }));
            }
        };
        Ok(Task::ready(Ok(value)))
    }

    /// The active Visualize tab, if the agent may read its data: the tab it
    /// came from must still be open and its connection shared, and it must
    /// not join results from other tabs, which may come from any connection.
    fn agent_studio(
        &self,
        allowed: &[SessionKey],
        cx: &gpui_kit::App,
    ) -> Result<gpui_kit::Entity<crate::profile_view::Studio>, String> {
        let Some(Tab::Studio(studio)) = self.tabs.get(self.active) else {
            return Err("Open a Visualize tab in Kuery first.".into());
        };
        let source = studio.read(cx).source_id();
        let origin = self
            .tabs
            .iter()
            .find(|tab| match tab {
                Tab::File(file) => file.read(cx).profile.entity_id() == source,
                Tab::FileQuery(query) => query.read(cx).profile.entity_id() == source,
                Tab::Query(query) => query.read(cx).profile.entity_id() == source,
                _ => false,
            })
            .ok_or("Reopen the tab this Visualize tab shows.")?;
        if origin
            .db(cx)
            .is_some_and(|db| !allowed.iter().any(|key| key.matches(&db)))
        {
            return Err("The active connection is outside this session’s permissions.".into());
        }
        if studio.read(cx).joins_results() {
            return Err("This Visualize tab joins other results. Share one without them.".into());
        }
        Ok(studio.clone())
    }

    fn request_agent_write(
        &mut self,
        agent: &SharedString,
        db: Db,
        sql: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Task<Answer>, String> {
        let warning = review_write(&db, &sql)?;
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Run an agent write on {} ({})?", db.name, db.environment.label()),
            Some(&format!("{}\n{warning}\n{sql}\n\nKuery will open a new transaction. Review the changes before you commit.", db.target)),
            &["Cancel", "Run in Transaction"], cx,
        );
        let request = Request::new(agent, &db, "request_write")
            .sql(&sql)
            .needs_approval();
        let queries = self.agent_queries.clone();
        let (id, execution) = queries.update(cx, |queries, cx| queries.add(request, cx));
        let stop = execution.until_dropped();
        Ok(cx.spawn_in(window, async move |this, cx| {
            let started: Result<_, Fault> = async {
                if !matches!(answer.await, Ok(1)) {
                    return Err(Fault::Declined("The user declined the write.".into()));
                }
                queries.update(cx, |queries, cx| queries.approve(id, cx));
                let opening = pin!(db.session.reopen(Access::ReadWrite));
                let session = match select(opening, pin!(execution.stopped())).await {
                    Either::Left((session, _)) => session,
                    Either::Right(_) => return Err(QueryError::Cancelled.into()),
                };
                let session = session.map_err(|_| "Could not open the write session.")?;
                if execution.is_stopping() {
                    return Err(QueryError::Cancelled.into());
                }
                this.update_in(cx, |view, window, cx| {
                    view.start_agent_write(id, db, sql, session, window, cx)
                })
                .map_err(|_| "Project closed.")?
            }
            .await;
            match started {
                // From here on the write goes on without the chat.
                Ok(answer) => {
                    stop.release();
                    answer
                        .await
                        .unwrap_or_else(|_| Err("Check the write outcome in Kuery.".into()))
                }
                Err(fault) => queries.update(cx, |queries, cx| queries.finish(id, Err(fault), cx)),
            }
        }))
    }

    /// Runs an approved write in a tab of its own. The answer comes once it
    /// ends; it does not stop when nobody waits for it.
    fn start_agent_write(
        &mut self,
        id: u64,
        db: Db,
        sql: String,
        session: Session,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<oneshot::Receiver<Answer>, Fault> {
        let current = self.explorer.read(cx).db_by_name(&db.name);
        if !current.is_some_and(|current| current.same_session(&db))
            || !db.allows(WriteKind::Transactional)
        {
            return Err("Connection or write permissions changed. Request approval again.".into());
        }
        let title = Some("Agent write".into());
        let tab = self.new_query_tab(db, title, Some(sql.clone()), None, window, cx);
        let Tab::Query(query) = &tab else {
            unreachable!()
        };
        if query.read(cx).text(cx) != sql {
            return Err("The editor changed the approved SQL. Nothing ran.".into());
        }
        let report = query.update(cx, |query, cx| query.run_approved_write(session, cx));
        let (tell, told) = oneshot::channel();
        self.agent_queries.update(cx, |queries, cx| {
            queries.write(id, query.downgrade(), cx);
            cx.spawn(async move |queries, cx| {
                let outcome = match report.await {
                    Ok(Ok(affected)) => Ok(json!({
                        "affected": affected,
                        "committed": false,
                        "next": "User must commit or roll back in Kuery.",
                    })),
                    Ok(Err(error)) => Err(Fault::Write(error)),
                    Err(_) => Err("Check the write outcome in Kuery.".into()),
                };
                if let Ok(answer) =
                    queries.update(cx, |queries, cx| queries.finish(id, outcome, cx))
                {
                    let _ = tell.send(answer);
                }
            })
            .detach();
        });
        self.tabs.push(tab);
        self.activate(self.tabs.len() - 1, window, cx);
        Ok(told)
    }
}

fn check_size(sql: &str) -> Result<(), String> {
    if sql.trim().is_empty() || sql.len() > MAX_SQL || sql.contains('\0') {
        return Err("Supply non-empty SQL up to 32 KiB without NUL characters.".into());
    }
    Ok(())
}

// Keep the complete SQL visible in approval dialogs.
fn check_reviewable(sql: &str) -> Result<(), String> {
    if sql.len() > 2000
        || sql.lines().count() > 30
        || sql.contains([
            '\u{202a}', '\u{202b}', '\u{202d}', '\u{202e}', '\u{2066}', '\u{2067}', '\u{2068}',
        ])
    {
        return Err("Open this SQL in a query tab for manual review.".into());
    }
    Ok(())
}

fn review_write(db: &Db, sql: &str) -> Result<String, String> {
    check_size(sql)?;
    if !db.allows(WriteKind::Transactional) {
        return Err(
            "The user must first allow transactional writes on this connection in Kuery.".into(),
        );
    }
    check_reviewable(sql)?;
    let dialect = db.session.dialect();
    let statements =
        Parser::parse_sql(&*dialect.parser(), sql).map_err(|_| "Cannot parse the write.")?;
    if !matches!(
        statements.as_slice(),
        [Statement::Insert(_) | Statement::Update(_) | Statement::Delete(_)]
    ) {
        return Err("Request one INSERT, UPDATE or DELETE.".into());
    }
    match write_mode::review(dialect, sql, db.environment, WriteKind::Transactional) {
        Review::Refuse(message) => Err(message),
        Review::Run { writes: false } => Err("Use query_sql for reads.".into()),
        Review::Run { writes: true } => Ok(String::new()),
        Review::Confirm(review) if review.warning.is_some() => {
            Err("Kuery cannot analyze this write. Review it in the SQL editor.".into())
        }
        Review::Confirm(review) => Ok(review
            .rows
            .into_iter()
            .filter_map(|row| match row.check {
                write_mode::Check::Risky(reason) => Some(reason),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")),
    }
}

fn check_plan(db: &Db, sql: &str) -> Result<(), String> {
    check_size(sql)?;
    check_query(db, sql)?;
    let dialect = db.session.dialect();
    kuery_core::read_only::check_in(dialect, sql).map_err(|error| error.to_string())?;
    if dialect.explain.is_none() {
        return Err("Query plans are available on PostgreSQL and SQL Server.".into());
    }
    Ok(())
}

async fn plan(db: &AgentDb, sql: String, analyze: bool) -> Outcome {
    let text = db
        .session
        .explain(sql, analyze, RunOptions::default())
        .await?;
    let end = text.floor_char_boundary(MAX_BYTES.min(text.len()));
    Ok(json!({"plan":&text[..end], "analyzed":analyze, "truncated":end < text.len()}))
}

fn check_query(db: &Db, sql: &str) -> Result<(), String> {
    let dialect = db.session.dialect();
    let statements =
        Parser::parse_sql(&*dialect.parser(), sql).map_err(|_| "Cannot parse the query.")?;
    if !matches!(statements.as_slice(), [Statement::Query(_)]) {
        return Err("Only a single SELECT or WITH query is allowed.".into());
    }
    Ok(())
}

async fn read(db: &AgentDb, sql: String) -> Outcome {
    check_query(db, &sql)?;
    // The driver's own read-only checks still apply, including side effects
    // inside SELECT. Stop after the first extra row: the caller's `AgentDb`
    // cancels the rest.
    let events = db.session.run_read_only(
        sql,
        RunOptions {
            first_batch_rows: MAX_ROWS + 1,
            max_batch_rows: MAX_ROWS + 1,
            ..Default::default()
        },
    );
    let mut set = ResultSet::default();
    while let Ok(event) = events.recv().await {
        match event {
            Event::Columns(columns) => set = ResultSet::new(columns),
            Event::Types(kinds) => set.set_kinds(kinds),
            Event::Batch(batch) => {
                set.push(batch);
                db.received(set.rows());
                if set.rows() > MAX_ROWS {
                    return Ok(sample(&set)?);
                }
            }
            Event::Finished(_) => return Ok(sample(&set)?),
            Event::Failed(error) => return Err(error.into()),
        }
    }
    Err("Query interrupted.".into())
}

fn sample(set: &ResultSet) -> Answer {
    let columns = set.columns();
    if columns.is_empty() || columns.len() > 128 {
        return Err("Choose a query returning between 1 and 128 columns.".into());
    }
    let mut bytes = serde_json::to_vec(columns).unwrap().len();
    let mut rows = Vec::new();
    for row in 0..set.rows().min(MAX_ROWS) {
        let values: Vec<_> = (0..columns.len())
            .map(|column| set.cell(row, column).flatten())
            .collect();
        if values.iter().flatten().map(|s| s.len()).sum::<usize>() > MAX_BYTES {
            break;
        }
        bytes += serde_json::to_vec(&values).unwrap().len() + 1;
        if bytes > MAX_BYTES {
            break;
        }
        rows.push(values);
    }
    if (bytes > MAX_BYTES || set.rows() > 0) && rows.is_empty() {
        return Err("Result too wide. Select fewer or smaller values.".into());
    }
    Ok(json!({"columns":columns, "rows":rows, "truncated":rows.len() < set.rows()}))
}
