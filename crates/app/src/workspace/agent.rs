//! Resolve names through this window's explorer on every call. Never open a
//! saved connection or serialize its settings for an agent.

mod catalog;
mod sessions;
mod tabs;

use sessions::AgentDb;
pub(crate) use sessions::AgentSessions;

use super::{DataFileTabs as _, Db, Studio, Tab, WorkspaceView, WriteKind};
use crate::agent_levels::{Grants, Level, Need, Rule};
use crate::agent_queries::{Execution, Fault, Outcome, Request};
use crate::history::HistoryEntry;
use crate::mcp::{Answer, Operation};
use crate::profile_view::DataSource;
use crate::write_mode::{self, Review};
use futures::channel::oneshot;
use futures::future::{Either, select};
use gpui_kit::{
    App, AppContext as _, AsyncApp, Context, Entity, EntityId, PromptLevel, SharedString, Task,
    WeakEntity, Window,
};
use kuery_core::catalog::TableRef;
use kuery_core::result_set::ResultSet;
use kuery_core::session::{Access, Event, QueryError, RunOptions, Session};
use serde_json::json;
use sqlparser::ast::Statement;
use sqlparser::parser::Parser;
use std::pin::pin;
use std::sync::{Arc, Mutex, PoisonError};

const MAX_ROWS: usize = 100;
const MAX_BYTES: usize = 64 * 1024;
const MAX_SQL: usize = 32 * 1024;
/// What an agent's query may load into Visualize.
const MAX_STUDIO_ROWS: usize = 100_000;
const MAX_STUDIO_BYTES: usize = 128 * 1024 * 1024;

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
        grants: &'a Grants,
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
                        // Its SQL and rows are data.
                        let shown = |level: Level| level.rule(Need::Shown) != Rule::Refuse;
                        if !grants.level(db).is_some_and(shown) {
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
        grants: &Grants,
        sessions: &AgentSessions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Task<Answer>, Option<u64>) {
        self.follow_agent(&operation, grants, cx);
        let before = self.agent_queries.read(cx).last();
        let answer = self.agent_operation(operation, agent, grants, sessions, window, cx);
        let last = self.agent_queries.read(cx).last();
        (answer, (last != before).then_some(last))
    }

    /// `agent` names who asks, for the list of agent queries.
    pub(crate) fn agent_operation(
        &mut self,
        operation: Operation,
        agent: &SharedString,
        grants: &Grants,
        sessions: &AgentSessions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Answer> {
        self.dispatch_agent(operation, agent, grants, sessions, window, cx)
            .unwrap_or_else(|message| Task::ready(Err(message)))
    }

    fn dispatch_agent(
        &mut self,
        operation: Operation,
        agent: &SharedString,
        grants: &Grants,
        sessions: &AgentSessions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Task<Answer>, String> {
        use Operation::*;
        let explorer = self.explorer.read(cx);
        let permitted = |db: &Db| grants.shares(db);
        self.check_level(&operation, grants, cx)?;
        let need = operation.need();
        let resolve = |connection: &str| {
            explorer
                .db_by_name(connection)
                .filter(permitted)
                .ok_or_else(|| "Choose a connected SQL database from list_connections.".to_owned())
        };
        let value = match operation {
            // Its level allows the call, or Kuery asks when it arrives.
            AgentPermission(_) => json!({}),
            ListConnections {} => {
                let active = self.active_db(cx);
                let connections: Vec<_> = explorer.open_connections().into_iter()
                    .filter_map(|name| explorer.db_by_name(&name))
                    .filter(permitted)
                    .map(|db| json!({
                        "connection": db.name.as_str(),
                        "dialect": db.session.dialect().name,
                        "environment": db.environment.name(),
                        "level": grants.level(&db).map(Level::name),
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
                    .filter(|entry| entry.language.is_none()
                        && resolve(&entry.connection).is_ok_and(|db| grants.check(&db, need).is_ok()))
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
                let active = self.tabs.get(self.active).and_then(|tab| tab.db(cx));
                let key = active.map(|db| db.session_key());
                let target = self.agent_target(cx).ok_or("Open an SQL editor first.")?;
                if target.sql() != original_sql {
                    return Err("The editor changed. Read the current SQL again.".into());
                }
                self.agent
                    .as_ref()
                    .ok_or("Chat closed.")?
                    .update(cx, |panel, cx| panel.propose(target, sql, key, cx))?;
                json!({"status":"awaiting user review","applied":false,"executed":false})
            }
            ReadResults {} => {
                let (grid, _) = self
                    .tabs
                    .get(self.active)
                    .and_then(|tab| tab.agent_grid(cx))
                    .ok_or("No completed SQL result in the active tab.")?;
                let set = grid.shown().clone();
                let db = self.tabs.get(self.active).and_then(|tab| tab.db(cx));
                let job = cx.background_spawn(async move { sample(&set) });
                return Ok(share(job, grants, db, need, cx));
            }
            ListSchemas { connection } => {
                let db = resolve(&connection)?;
                let request = Request::new(agent, &db, need);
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
                let request = Request::new(agent, &db, need);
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
                let request = Request::new(agent, &db, need);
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
                let request = Request::new(agent, &db, need);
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
                let request = Request::new(agent, &source, need).and(&target);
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
                let tab = self.agent_opens(window, cx, |view, window, cx| {
                    view.open_diagram(db, schema, window, cx)
                });
                json!({"opened":true,"tab":tab})
            }
            OpenQuery { connection, sql } => {
                check_size(&sql)?;
                let db = resolve(&connection)?;
                let tab = self.agent_opens(window, cx, |view, window, cx| {
                    view.open_query(db, None, Some(sql), None, window, cx)
                });
                json!({"opened":true,"executed":false,"tab":tab})
            }
            OpenTable(args) => {
                let db = resolve(&args.connection)?;
                return self.open_agent_table(db, args, need, grants, window, cx);
            }
            ListTabs {} => self.list_agent_tabs(grants, cx),
            ShowTab { tab } => {
                let (index, _) = self.find_agent_tab(&tab, grants, need, cx)?;
                self.keep_typing(window, cx, |view, window, cx| {
                    view.activate(index, window, cx)
                });
                json!({"active":true})
            }
            ReadTab { tab } => return self.read_agent_tab(&tab, grants, need, cx),
            WriteTab { tab, sql } => {
                check_size(&sql)?;
                self.write_agent_tab(&tab, sql, grants, need, window, cx)?;
                json!({"written":true,"executed":false})
            }
            RunTab { tab } => {
                return self.run_agent_tab(&tab, agent, grants, need, sessions, window, cx);
            }
            CloseTab { tab } => {
                self.close_agent_tab(&tab, grants, need, window, cx)?;
                json!({"closed":true})
            }
            QuerySql { connection, sql } => {
                let db = resolve(&connection)?;
                let note =
                    format!("This reads data and shares up to {MAX_ROWS} rows with the agent.");
                let job = self.agent_read(
                    agent, need, db, &sql, &note, None, grants, sessions, window, cx,
                )?;
                return Ok(cx.spawn(async move |this, cx| {
                    let answer = job.await;
                    let outcome = match &answer {
                        Ok(value) => format!(
                            "MCP · {} rows shared",
                            value["rows"].as_array().map_or(0, Vec::len)
                        ),
                        // It never ran.
                        Err(message) if message == DECLINED_QUERY => return answer,
                        Err(message) => format!("MCP · {message}"),
                    };
                    let entry = HistoryEntry::now(&connection, &sql, outcome, answer.is_err());
                    this.update(cx, |view, cx| view.record_agent(entry, cx))
                        .ok();
                    answer
                }));
            }
            VisualizeQuery { connection, sql } => {
                let db = resolve(&connection)?;
                let note = format!(
                    "This reads data, opens it in Visualize and shares up to {MAX_ROWS} rows with \
                     the agent."
                );
                let kept = Kept::default();
                let job = self.agent_read(
                    agent,
                    need,
                    db.clone(),
                    &sql,
                    &note,
                    Some(kept.clone()),
                    grants,
                    sessions,
                    window,
                    cx,
                )?;
                let grants = grants.clone();
                return Ok(cx.spawn_in(window, async move |this, cx| {
                    if let Err(message) = job.await {
                        if message != DECLINED_QUERY {
                            let outcome = format!("MCP · {message}");
                            let entry = HistoryEntry::now(&connection, &sql, outcome, true);
                            this.update(cx, |view, cx| view.record_agent(entry, cx))
                                .ok();
                        }
                        return Err(message);
                    }
                    this.update_in(cx, |view, window, cx| {
                        let current = view.explorer.read(cx).db_by_name(&connection);
                        if !current.is_some_and(|current| current.same_session(&db)) {
                            return Err("The connection changed. Run the query again.".to_owned());
                        }
                        grants.check(&db, need)?;
                        view.open_agent_studio(db, sql, kept.take(), &grants, need, window, cx)
                    })
                    .map_err(|_| "Project closed.")??
                    .await
                }));
            }
            ExplainQuery { connection, sql } => {
                let db = resolve(&connection)?;
                check_plan(&db, &sql)?;
                let request = Request::new(agent, &db, need).sql(&sql);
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
                let (grants, sessions) = (grants.clone(), sessions.clone());
                let request = Request::new(agent, &db, need).sql(&sql).needs_approval();
                return Ok(
                    self.ask_agent(request, cx, async move |this, id, execution, cx| {
                        let asked = Asked {
                            id,
                            need,
                            db,
                            grants,
                        };
                        let declined = "The user declined EXPLAIN ANALYZE.";
                        asked
                            .wait(confirmation, declined, &execution, &this, cx)
                            .await?;
                        let db = &asked.db;
                        plan(&sessions.on(db).ready(&execution).await?, sql, true).await
                    }),
                );
            }
            RequestWrite { connection, sql } => {
                let db = resolve(&connection)?;
                return self.request_agent_write(agent, db, sql, grants, window, cx);
            }
            OpenStudio {} => {
                let tab = self.tabs.get(self.active);
                if !matches!(tab, Some(Tab::Studio(_))) {
                    self.agent_opens(window, cx, |view, window, cx| {
                        view.open_studio(&crate::commands::OpenStudio, window, cx)
                    });
                }
                if !matches!(self.tabs.get(self.active), Some(Tab::Studio(_))) {
                    return Err(NOTHING_TO_VISUALIZE.into());
                }
                return self.read_agent_studio(grants, need, cx);
            }
            ReadStudio {} => return self.read_agent_studio(grants, need, cx),
            AddDashboardQuery {
                connection,
                name,
                sql,
            } => {
                let db = resolve(&connection)?;
                // The answer also describes what the tab already shows.
                let studio = match self.tabs.get(self.active) {
                    Some(Tab::Studio(_)) => Some(self.agent_studio(grants, need, cx)?.0),
                    _ => None,
                };
                let note = format!(
                    "This reads data, adds it to a dashboard as “{name}” and shares up to \
                     {MAX_ROWS} rows with the agent."
                );
                let kept = Kept {
                    empty: true,
                    ..Default::default()
                };
                let rows = Some(kept.clone());
                let job = self.agent_read(
                    agent,
                    need,
                    db.clone(),
                    &sql,
                    &note,
                    rows,
                    grants,
                    sessions,
                    window,
                    cx,
                )?;
                let studio = studio.map(|studio| studio.downgrade());
                let grants = grants.clone();
                return Ok(cx.spawn_in(window, async move |this, cx| {
                    if let Err(message) = job.await {
                        if message != DECLINED_QUERY {
                            let outcome = format!("MCP · {message}");
                            let entry = HistoryEntry::now(&connection, &sql, outcome, true);
                            this.update(cx, |view, cx| view.record_agent(entry, cx))
                                .ok();
                        }
                        return Err(message);
                    }
                    this.update_in(cx, |view, window, cx| {
                        let current = view.explorer.read(cx).db_by_name(&connection);
                        if !current.is_some_and(|current| current.same_session(&db)) {
                            return Err("The connection changed. Run the query again.".to_owned());
                        }
                        grants.check(&db, need)?;
                        let studio = match studio {
                            Some(studio) => studio
                                .upgrade()
                                .filter(|studio| {
                                    view.tabs.iter().any(|tab| tab.id() == studio.entity_id())
                                })
                                .ok_or("The user closed the dashboard.")?,
                            None => {
                                view.agent_opens(window, cx, |view, window, cx| {
                                    view.new_dashboard(&crate::commands::NewDashboard, window, cx)
                                });
                                let Some(Tab::Studio(studio)) = view.tabs.get(view.active) else {
                                    unreachable!("it was just opened")
                                };
                                studio.clone()
                            }
                        };
                        let added = studio.update(cx, |studio, cx| {
                            studio.add_agent_query(&db, &name, sql, kept.take(), window, cx)
                        })?;
                        view.read_dashboard(&studio, Some(added), &grants, need, cx)
                    })
                    .map_err(|_| "Project closed.")??
                    .await
                }));
            }
            CrossDashboardQueries { name, sql } => {
                check_size(&sql)?;
                let (studio, _) = self.agent_studio(grants, need, cx)?;
                let job = studio.update(cx, |studio, cx| {
                    studio.cross_agent_queries(name, sql, window, cx)
                })?;
                let studio = studio.downgrade();
                let grants = grants.clone();
                return Ok(cx.spawn(async move |this, cx| {
                    let added = job.await?;
                    this.update(cx, |view, cx| {
                        let studio = studio.upgrade().ok_or("The user closed the dashboard.")?;
                        view.read_dashboard(&studio, Some(added), &grants, need, cx)
                    })
                    .map_err(|_| "Project closed.")??
                    .await
                }));
            }
            ProposeStudioView { view } => {
                let (studio, dbs) = self.agent_studio(grants, need, cx)?;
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
                let grants = grants.clone();
                return Ok(cx.spawn(async move |_, cx| {
                    if !matches!(answer.await, Ok(1)) {
                        return Err("The user declined the view.".into());
                    }
                    for db in dbs {
                        grants.check(&db, need)?;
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

    /// The connections whose data the active tab shows to `operation`.
    pub(crate) fn shown_dbs(&self, operation: &Operation, cx: &App) -> Vec<Db> {
        use Operation::*;
        let tab = self.tabs.get(self.active);
        match (operation, tab) {
            (
                ReadStudio {}
                | ProposeStudioView { .. }
                | CrossDashboardQueries { .. }
                | OpenStudio {},
                Some(Tab::Studio(studio)),
            ) => self.studio_dbs(studio, cx).unwrap_or_default(),
            (ReadStudio {} | ProposeStudioView { .. } | CrossDashboardQueries { .. }, _) => {
                Vec::new()
            }
            (_, tab) => tab.and_then(|tab| tab.db(cx)).into_iter().collect(),
        }
    }

    pub(crate) fn tab_db(&self, id: EntityId, cx: &App) -> Option<Db> {
        self.tabs.iter().find(|tab| tab.id() == id)?.db(cx)
    }

    /// Whether the levels of the connections `operation` touches allow it,
    /// asking the user first or not. The Studio checks its own.
    fn check_level(&self, operation: &Operation, grants: &Grants, cx: &App) -> Result<(), String> {
        use Operation::*;
        let need = operation.need();
        let explorer = self.explorer.read(cx);
        for connection in operation.connections() {
            let db = explorer
                .db_by_name(connection)
                .ok_or("Choose a connected SQL database from list_connections.")?;
            grants.check(&db, need)?;
        }
        if let Some(tab) = operation.tab() {
            self.find_agent_tab(tab, grants, need, cx)?;
        }
        let (asked, forwarding) = match operation {
            AgentPermission(asked) => (&**asked, true),
            asked => (asked, false),
        };
        match asked {
            ReadEditor {} | ReadResults {} | AttachPlan | ProposeEdit { .. } | OpenStudio {} => {
                let shown = self.shown_dbs(asked, cx);
                shown
                    .iter()
                    .try_for_each(|db| check_active(db, grants, need))
            }
            ReadStudio {} | ProposeStudioView { .. } | CrossDashboardQueries { .. }
                if forwarding =>
            {
                self.agent_studio(grants, need, cx).map(drop)
            }
            _ => Ok(()),
        }
    }

    /// Runs one read for the agent, after the user's yes where the level says
    /// so. It answers with a sample; `kept`, if any, gets every row.
    #[allow(clippy::too_many_arguments)]
    fn agent_read(
        &mut self,
        agent: &SharedString,
        need: (&'static str, Need),
        db: Db,
        sql: &str,
        note: &str,
        kept: Option<Kept>,
        grants: &Grants,
        sessions: &AgentSessions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Task<Answer>, String> {
        check_size(sql)?;
        let request = Request::new(agent, &db, need).sql(sql);
        let statement = sql.to_owned();
        let run = async move |db: AgentDb| match kept {
            Some(kept) => read_all(&db, statement, kept).await,
            None => read(&db, statement).await,
        };
        if grants.check(&db, need)? != Rule::Ask {
            let db = sessions.on(&db);
            let work = async move |execution: Execution| run(db.ready(&execution).await?).await;
            return Ok(self.run_agent(request, work, cx));
        }
        // Nobody should review what would be refused anyway.
        check_query(&db, sql)?;
        kuery_core::read_only::check_in(db.session.dialect(), sql)
            .map_err(|error| error.to_string())?;
        check_reviewable(sql)?;
        let answer = window.prompt(
            PromptLevel::Info,
            &format!(
                "Run an agent query on {} ({})?",
                db.name,
                db.environment.label()
            ),
            Some(&format!("{}\n{note}\n\n{sql}", db.target)),
            &["Cancel", "Run Query"],
            cx,
        );
        let (grants, sessions) = (grants.clone(), sessions.clone());
        Ok(self.ask_agent(
            request.needs_approval(),
            cx,
            async move |this, id, execution, cx| {
                let asked = Asked {
                    id,
                    need,
                    db,
                    grants,
                };
                asked
                    .wait(answer, DECLINED_QUERY, &execution, &this, cx)
                    .await?;
                let db = sessions.on(&asked.db);
                let work = async move { run(db.ready(&execution).await?).await };
                cx.background_spawn(work).await
            },
        ))
    }

    fn record_agent(&mut self, entry: HistoryEntry, cx: &mut Context<Self>) {
        self.explorer
            .update(cx, |explorer, cx| explorer.record(entry, cx));
    }

    /// Opens the rows of a read that ran for the agent in a query tab, and
    /// Visualize on them. Nothing runs again.
    #[allow(clippy::too_many_arguments)]
    fn open_agent_studio(
        &mut self,
        db: Db,
        sql: String,
        events: Vec<Event>,
        grants: &Grants,
        need: (&'static str, Need),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Task<Answer>, String> {
        self.agent_opens(window, cx, |view, window, cx| {
            let title = Some("Agent query".into());
            let tab = view.new_query_tab(db, title, Some(sql.clone()), None, window, cx);
            let Tab::Query(query) = &tab else {
                unreachable!()
            };
            query.update(cx, |query, cx| query.show_finished_read(sql, events, cx));
            view.tabs.push(tab);
            view.activate(view.tabs.len() - 1, window, cx);
        });
        self.agent_opens(window, cx, |view, window, cx| {
            view.open_studio(&crate::commands::OpenStudio, window, cx)
        });
        self.read_agent_studio(grants, need, cx)
    }

    /// What the agent reads about the active Visualize tab.
    fn read_agent_studio(
        &self,
        grants: &Grants,
        need: (&'static str, Need),
        cx: &mut Context<Self>,
    ) -> Result<Task<Answer>, String> {
        let (studio, _) = self.agent_studio(grants, need, cx)?;
        self.read_dashboard(&studio, None, grants, need, cx)
    }

    /// What the agent reads about `studio`, and a sample of the query it just
    /// added, if any.
    fn read_dashboard(
        &self,
        studio: &Entity<Studio>,
        added: Option<(String, ResultSet)>,
        grants: &Grants,
        need: (&'static str, Need),
        cx: &mut Context<Self>,
    ) -> Result<Task<Answer>, String> {
        let dbs = self.check_studio(studio, grants, need, cx)?;
        let (set, mut state) = studio.read(cx).agent_state();
        let job = cx.background_spawn(async move {
            if let Some((name, set)) = added {
                state["added"] = json!({
                    "name": name,
                    "sample": sample(&set).unwrap_or(serde_json::Value::Null),
                });
            } else {
                state["sample"] = sample(&set).unwrap_or(serde_json::Value::Null);
            }
            Ok(state)
        });
        Ok(share(job, grants, dbs, need, cx))
    }

    /// The connections the rows of a Visualize tab came from. It fails unless
    /// every one of them is known and still open: the tab its result is from,
    /// and the connection each query of a dashboard last ran on.
    fn studio_dbs(&self, studio: &Entity<Studio>, cx: &App) -> Result<Vec<Db>, String> {
        let mut dbs: Vec<Db> = Vec::new();
        for source in studio.read(cx).data_sources() {
            let db = match source {
                DataSource::Tab(id) => {
                    let origin = self.tabs.iter().find(|tab| match tab {
                        Tab::File(file) => file.read(cx).profile.entity_id() == id,
                        Tab::FileQuery(query) => query.read(cx).profile.entity_id() == id,
                        Tab::Query(query) => query.read(cx).profile.entity_id() == id,
                        _ => false,
                    });
                    let origin = origin.ok_or("Reopen the tab this Visualize tab shows.")?;
                    origin.db(cx)
                }
                DataSource::Connection(name, key) => {
                    let db = self.explorer.read(cx).db_by_name(&name);
                    let same = db.filter(|db| key.as_ref().is_none_or(|key| key.matches(db)));
                    Some(same.ok_or(NOT_REFRESHED)?)
                }
                DataSource::NotRun => return Err(NOT_REFRESHED.into()),
            };
            if let Some(db) = db
                && !dbs.iter().any(|other| other.same_session(&db))
            {
                dbs.push(db);
            }
        }
        Ok(dbs)
    }

    /// The active Visualize tab, if the agent may read its data.
    fn agent_studio(
        &self,
        grants: &Grants,
        need: (&'static str, Need),
        cx: &App,
    ) -> Result<(Entity<Studio>, Vec<Db>), String> {
        let Some(Tab::Studio(studio)) = self.tabs.get(self.active) else {
            return Err(
                "No Visualize tab is active. Use visualize_query or open_studio first.".into(),
            );
        };
        let dbs = self.check_studio(studio, grants, need, cx)?;
        Ok((studio.clone(), dbs))
    }

    /// The connections behind `studio`, if the agent may read its data: every
    /// one must be shared, and it must not join results from other tabs,
    /// which may come from any connection.
    fn check_studio(
        &self,
        studio: &Entity<Studio>,
        grants: &Grants,
        need: (&'static str, Need),
        cx: &App,
    ) -> Result<Vec<Db>, String> {
        let dbs = self.studio_dbs(studio, cx)?;
        for db in &dbs {
            check_active(db, grants, need)?;
        }
        if studio.read(cx).joins_results() {
            return Err("This Visualize tab joins other results. Share one without them.".into());
        }
        Ok(dbs)
    }

    fn request_agent_write(
        &mut self,
        agent: &SharedString,
        db: Db,
        sql: String,
        grants: &Grants,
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
        let need = ("request_write", Need::Write);
        let request = Request::new(agent, &db, need).sql(&sql).needs_approval();
        let queries = self.agent_queries.clone();
        let (id, execution) = queries.update(cx, |queries, cx| queries.add(request, cx));
        let stop = execution.until_dropped();
        let asked = Asked {
            id,
            need,
            db,
            grants: grants.clone(),
        };
        Ok(cx.spawn_in(window, async move |this, cx| {
            let started: Result<_, Fault> = async {
                let declined = "The user declined the write.";
                asked.wait(answer, declined, &execution, &this, cx).await?;
                let opening = pin!(asked.db.session.reopen(Access::ReadWrite));
                let session = match select(opening, pin!(execution.stopped())).await {
                    Either::Left((session, _)) => session,
                    Either::Right(_) => return Err(QueryError::Cancelled.into()),
                };
                let session = session.map_err(|_| "Could not open the write session.")?;
                if execution.is_stopping() {
                    return Err(QueryError::Cancelled.into());
                }
                asked.grants.check(&asked.db, need)?;
                this.update_in(cx, |view, window, cx| {
                    view.start_agent_write(id, asked.db, sql, session, window, cx)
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
        // The user commits it, so the tab is theirs from the start.
        self.agent_tab = Some(tab.id());
        self.keep_typing(window, cx, |view, window, cx| {
            view.tabs.push(tab);
            view.activate(view.tabs.len() - 1, window, cx);
        });
        Ok(told)
    }
}

/// The active tab's connection, for a tool that takes what it shows.
fn check_active(db: &Db, grants: &Grants, need: (&'static str, Need)) -> Result<(), String> {
    if !grants.shares(db) {
        return Err("The active connection is outside this session’s permissions.".into());
    }
    grants.check(db, need).map(drop)
}

/// The answer of `job`, unless the level of one of `dbs` changed meanwhile.
fn share<V: 'static>(
    job: Task<Answer>,
    grants: &Grants,
    dbs: impl IntoIterator<Item = Db> + 'static,
    need: (&'static str, Need),
    cx: &mut Context<V>,
) -> Task<Answer> {
    let grants = grants.clone();
    cx.spawn(async move |_, _| {
        let answer = job.await;
        for db in dbs {
            grants.check(&db, need)?;
        }
        answer
    })
}

const NOTHING_TO_VISUALIZE: &str =
    "The active tab has no completed result or data file. Use visualize_query to run a query.";
const NOT_REFRESHED: &str = "A query of this dashboard has not run on an open connection since it \
                             changed. Ask the user to refresh the dashboard.";
const DECLINED_QUERY: &str = "The user declined the query.";

/// An execution that waits for the user's yes.
struct Asked {
    id: u64,
    need: (&'static str, Need),
    db: Db,
    grants: Grants,
}

impl Asked {
    /// Goes on once the user says yes, if meanwhile nothing they looked at
    /// changed: neither the connection nor its level.
    async fn wait(
        &self,
        answer: oneshot::Receiver<usize>,
        declined: &str,
        execution: &Execution,
        view: &WeakEntity<WorkspaceView>,
        cx: &mut AsyncApp,
    ) -> Result<(), Fault> {
        match select(answer, pin!(execution.stopped())).await {
            Either::Left((Ok(1), _)) if !execution.is_stopping() => {}
            Either::Left(_) if !execution.is_stopping() => {
                return Err(Fault::Declined(declined.into()));
            }
            _ => return Err(QueryError::Cancelled.into()),
        }
        view.update(cx, |view, cx| {
            let current = view.explorer.read(cx).db_by_name(&self.db.name);
            if !current.is_some_and(|current| current.same_session(&self.db)) {
                return Err("Connection changed. Request approval again.".to_owned());
            }
            self.grants.check(&self.db, self.need)?;
            view.agent_queries
                .update(cx, |queries, cx| queries.approve(self.id, cx));
            Ok(())
        })
        .map_err(|_| "Project closed.")??;
        Ok(())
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

/// Everything a read sent, for the tab that shows it.
#[derive(Clone, Default)]
struct Kept {
    events: Arc<Mutex<Vec<Event>>>,
    /// For a grid, which can be empty. A chart cannot.
    empty: bool,
}

impl Kept {
    fn take(&self) -> Vec<Event> {
        std::mem::take(&mut *self.events.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// [`read`] to the end, into `kept`. A grid or chart of part of the rows
/// would mislead, so a result over the limits is refused whole.
async fn read_all(db: &AgentDb, sql: String, kept: Kept) -> Outcome {
    check_query(db, &sql)?;
    let received = db.session.run_read_only(sql, RunOptions::default());
    let (mut events, mut rows, mut bytes) = (Vec::new(), 0, 0);
    while let Ok(event) = received.recv().await {
        match &event {
            Event::Columns(columns) if columns.is_empty() || columns.len() > 128 => {
                return Err("Choose a query returning between 1 and 128 columns.".into());
            }
            Event::Batch(batch) => {
                rows += batch.rows();
                bytes += batch.memory_size();
                db.received(rows);
                if rows > MAX_STUDIO_ROWS || bytes > MAX_STUDIO_BYTES {
                    return Err(format!(
                        "The result exceeds {MAX_STUDIO_ROWS} rows or {} MiB. Aggregate or \
                         filter it in SQL.",
                        MAX_STUDIO_BYTES / 1024 / 1024
                    )
                    .into());
                }
            }
            _ => {}
        }
        match event {
            Event::Failed(error) => return Err(error.into()),
            Event::Finished(_) if rows == 0 && !kept.empty => {
                return Err("The query returned no rows to chart.".into());
            }
            Event::Finished(_) => {
                events.push(event);
                *kept.events.lock().unwrap_or_else(PoisonError::into_inner) = events;
                return Ok(json!({"rows":rows}));
            }
            event => events.push(event),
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
