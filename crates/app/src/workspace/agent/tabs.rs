//! The project's tabs as an agent sees and uses them. It may look at any tab
//! whose connection the chat shares, and only change, run or close the ones
//! it opened itself, until the user makes them their own.

use super::*;
use crate::mcp::TableArgs;
use crate::query_tab::QueryTab;
use crate::table_tab::TableView;
use gpui_kit::Entity;
use kuery_core::catalog::{TableInfo, TableKind};

const NO_TAB: &str = "No open tab has that identifier. Use list_tabs.";
const NOT_YOURS: &str = "You did not open this tab. Use show_tab and propose_edit, or open_query \
                         for a tab of your own.";
const CHANGED: &str =
    "The user changed or is using this tab, so it is theirs now. Use show_tab and propose_edit.";

fn identifier(tab: &Tab) -> String {
    format!("tab-{}", tab.id().as_u64())
}

/// The tab's connection, none for local files, if it is one the chat shares.
/// A Visualize tab is only shared with every connection behind its rows.
fn shared(view: &WorkspaceView, tab: &Tab, grants: &Grants, cx: &App) -> Option<Vec<Db>> {
    match tab {
        Tab::Query(_) | Tab::Table(_) | Tab::Diagram(_) | Tab::Activity(_) => {
            tab.db(cx).filter(|db| grants.shares(db)).map(|db| vec![db])
        }
        Tab::File(_) | Tab::FileQuery(_) => Some(Vec::new()),
        Tab::Studio(studio) => {
            let dbs = view.studio_dbs(studio, cx).ok()?;
            dbs.iter().all(|db| grants.shares(db)).then_some(dbs)
        }
        Tab::RedisKey(_)
        | Tab::RedisConsole(_)
        | Tab::Collection(_)
        | Tab::DocumentConsole(_)
        | Tab::AgentQueries(_) => None,
    }
}

fn kind(tab: &Tab) -> &'static str {
    match tab {
        Tab::Query(_) => "sql",
        Tab::FileQuery(_) => "file_sql",
        Tab::Table(_) => "table",
        Tab::Diagram(_) => "diagram",
        Tab::Activity(_) => "server_activity",
        Tab::File(_) => "file",
        Tab::Studio(_) => "visualize",
        _ => "other",
    }
}

impl WorkspaceView {
    /// Notes the tab `operation` is about to use as the one the agent works in.
    pub(super) fn follow_agent(
        &mut self,
        operation: &Operation,
        grants: &Grants,
        cx: &mut Context<Self>,
    ) {
        use Operation::*;
        let index = match operation {
            ReadEditor {}
            | ReadResults {}
            | ProposeEdit { .. }
            | OpenStudio {}
            | ReadStudio {}
            | CrossDashboardQueries { .. }
            | ProposeStudioView { .. } => Some(self.active),
            ShowTab { tab } | ReadTab { tab } | WriteTab { tab, .. } | RunTab { tab } => {
                self.tabs.iter().position(|open| identifier(open) == *tab)
            }
            _ => None,
        };
        if let Some(tab) = index.and_then(|index| self.tabs.get(index))
            && self.check_level(operation, grants, cx).is_ok()
        {
            self.agent_tab = Some(tab.id());
            cx.notify();
        }
    }

    /// The title of the tab the agent works in, while it answers.
    pub(crate) fn agent_works_in(&self, cx: &App) -> Option<SharedString> {
        let tab = self
            .tabs
            .iter()
            .find(|tab| Some(tab.id()) == self.agent_tab);
        Some(tab?.title(cx))
    }

    /// Brings the tab the agent works in to the front, for the user.
    pub(crate) fn show_agent_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let index = self
            .tabs
            .iter()
            .position(|tab| Some(tab.id()) == self.agent_tab);
        if let Some(index) = index {
            self.activate(index, window, cx);
        }
    }

    pub(crate) fn agent_tab_title(&self, tab: &str, cx: &App) -> Option<SharedString> {
        let tab = self.tabs.iter().find(|open| identifier(open) == tab)?;
        Some(tab.title(cx))
    }

    /// Does what `act` does, which may bring another tab to the front, without
    /// taking the keyboard from a message the user is writing in the chat.
    pub(super) fn keep_typing<T>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        act: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) -> T,
    ) -> T {
        let chat = self
            .agent
            .clone()
            .filter(|chat| chat.read(cx).is_typing(window, cx));
        let done = act(self, window, cx);
        if let Some(chat) = chat {
            chat.update(cx, |chat, cx| chat.focus(window, cx));
        }
        done
    }

    /// Runs `open`, which leaves a tab in front, for the agent. The tab counts
    /// as the agent's unless it was open before. Gives its identifier.
    pub(super) fn agent_opens(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        open: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>),
    ) -> Option<String> {
        let before: Vec<_> = self.tabs.iter().map(Tab::id).collect();
        self.keep_typing(window, cx, open);
        let tab = self.tabs.get(self.active)?;
        let (id, name) = (tab.id(), identifier(tab));
        if !before.contains(&id) {
            let sql = match tab {
                Tab::Query(query) => Some(query.read(cx).text(cx)),
                _ => None,
            };
            self.agent_tabs
                .retain(|id, _| self.tabs.iter().any(|tab| tab.id() == *id));
            self.agent_tabs.insert(id, sql);
        }
        self.agent_tab = Some(id);
        cx.notify();
        Some(name)
    }

    /// The place of an open tab the agent may use for `need`, and its
    /// connections: a Visualize tab can have several.
    pub(super) fn find_agent_tab(
        &self,
        tab: &str,
        grants: &Grants,
        need: (&'static str, Need),
        cx: &App,
    ) -> Result<(usize, Vec<Db>), String> {
        let index = self
            .tabs
            .iter()
            .position(|open| identifier(open) == tab)
            .ok_or(NO_TAB)?;
        // One the chat does not share is not told from one that is not there.
        let dbs = shared(self, &self.tabs[index], grants, cx).ok_or(NO_TAB)?;
        for db in &dbs {
            grants.check(db, need)?;
        }
        Ok((index, dbs))
    }

    pub(super) fn list_agent_tabs(&self, grants: &Grants, cx: &App) -> serde_json::Value {
        let tabs = self.tabs.iter().enumerate().filter_map(|(index, tab)| {
            let dbs = shared(self, tab, grants, cx)?;
            let names: Vec<_> = dbs.iter().map(|db| db.name.to_string()).collect();
            Some(json!({
                "tab": identifier(tab),
                "title": tab.title(cx).as_str(),
                "kind": kind(tab),
                "connection": (!names.is_empty()).then(|| names.join(", ")),
                "active": index == self.active,
                "opened_by_agent": self.agent_tabs.contains_key(&tab.id()),
            }))
        });
        json!({"tabs": tabs.collect::<Vec<_>>()})
    }

    /// Shows a table's rows to the user, after their yes where the level asks
    /// before each read.
    pub(super) fn open_agent_table(
        &mut self,
        db: Db,
        args: TableArgs,
        need: (&'static str, Need),
        grants: &Grants,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Task<Answer>, String> {
        let table = TableRef::new(&args.schema, &args.table);
        let info = self.table_info(&db, table, cx)?;
        if grants.check(&db, need)? != Rule::Ask {
            return Ok(Task::ready(Ok(self.show_agent_table(db, info, window, cx))));
        }
        let answer = window.prompt(
            PromptLevel::Info,
            &format!(
                "Open {} on {} ({})?",
                args.table,
                db.name,
                db.environment.label()
            ),
            Some("The agent wants to show you this table. Its rows are read for you and not shared with the agent."),
            &["Cancel", "Open Table"],
            cx,
        );
        let grants = grants.clone();
        Ok(cx.spawn_in(window, async move |this, cx| {
            if !matches!(answer.await, Ok(1)) {
                return Err("The user declined to open the table.".into());
            }
            this.update_in(cx, |view, window, cx| {
                view.check_session(&db, cx)?;
                grants.check(&db, need)?;
                Ok(view.show_agent_table(db, info, window, cx))
            })
            .map_err(|_| "Project closed.")?
        }))
    }

    fn table_info(&self, db: &Db, table: TableRef, cx: &App) -> Result<TableInfo, String> {
        let mut loaded = false;
        for (other, info) in self.explorer.read(cx).open_tables() {
            if other.same_session(db) {
                loaded = true;
                if info.table == table {
                    return Ok(info.clone());
                }
            }
        }
        if loaded {
            return Err("No such table. Use list_tables.".into());
        }
        // The sidebar has not loaded the catalog yet.
        Ok(TableInfo {
            table,
            kind: TableKind::Table,
            estimated_rows: None,
            comment: None,
        })
    }

    fn show_agent_table(
        &mut self,
        db: Db,
        info: TableInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> serde_json::Value {
        let tab = self.agent_opens(window, cx, |view, window, cx| {
            view.open_table(db, info, TableView::Data, window, cx)
        });
        json!({"opened":true,"tab":tab})
    }

    /// Whether `db` is still the open connection of its name.
    fn check_session(&self, db: &Db, cx: &App) -> Result<(), String> {
        let current = self.explorer.read(cx).db_by_name(&db.name);
        match current.is_some_and(|current| current.same_session(db)) {
            true => Ok(()),
            false => Err("The connection changed. List the connections again.".into()),
        }
    }

    pub(super) fn read_agent_tab(
        &self,
        tab: &str,
        grants: &Grants,
        need: (&'static str, Need),
        cx: &mut Context<Self>,
    ) -> Result<Task<Answer>, String> {
        let (index, dbs) = self.find_agent_tab(tab, grants, need, cx)?;
        let db = dbs.into_iter().next();
        let tab = &self.tabs[index];
        let (sql, running) = match tab {
            Tab::Query(query) => (query.read(cx).text(cx), query.read(cx).is_running()),
            Tab::FileQuery(query) => (query.read(cx).text(cx), false),
            Tab::Studio(_) => return Err("Use show_tab and read_studio for this tab.".into()),
            _ => return Err("Only SQL and File SQL tabs can be read.".into()),
        };
        let mut state = json!({
            "title": tab.title(cx).as_str(),
            "connection": db.as_ref().map(|db| db.name.to_string()),
            "running": running,
        });
        if sql.len() > MAX_SQL {
            return Err("The tab holds more than 32 KiB of SQL.".into());
        }
        state["sql"] = sql.into();
        let grid = tab.agent_grid(cx);
        let result = grid.map(|(grid, sql)| (grid.shown().clone(), sql.to_owned()));
        let job = cx.background_spawn(async move {
            if let Some((set, sql)) = result {
                state["result"] = sample(&set)?;
                if sql.len() <= MAX_SQL {
                    state["result"]["executed_sql"] = sql.into();
                }
            }
            Ok(state)
        });
        Ok(share(job, grants, db, need, cx))
    }

    /// A query tab the agent opened, while it may still change it: it holds
    /// the SQL the agent left, does not run, is not saved to a file and is not
    /// in write mode.
    fn own_query(&self, index: usize, cx: &App) -> Result<Entity<QueryTab>, String> {
        let tab = &self.tabs[index];
        let left = self.agent_tabs.get(&tab.id()).ok_or(NOT_YOURS)?;
        let Tab::Query(query) = tab else {
            return Err("This is not a query tab.".into());
        };
        let state = query.read(cx);
        if left.as_ref() != Some(&state.text(cx))
            || state.is_running()
            || state.is_writing()
            || state.file().is_some()
        {
            return Err(CHANGED.into());
        }
        Ok(query.clone())
    }

    pub(super) fn write_agent_tab(
        &mut self,
        tab: &str,
        sql: String,
        grants: &Grants,
        need: (&'static str, Need),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let (index, _) = self.find_agent_tab(tab, grants, need, cx)?;
        let query = self.own_query(index, cx)?;
        query.update(cx, |query, cx| query.write_agent_sql(sql, window, cx));
        let text = query.read(cx).text(cx);
        self.agent_tabs.insert(query.entity_id(), Some(text));
        Ok(())
    }

    /// Runs the tab's SQL as [`Operation::QuerySql`] does, and shows every row
    /// in the tab.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_agent_tab(
        &mut self,
        tab: &str,
        agent: &SharedString,
        grants: &Grants,
        need: (&'static str, Need),
        sessions: &AgentSessions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Task<Answer>, String> {
        let (index, dbs) = self.find_agent_tab(tab, grants, need, cx)?;
        let query = self.own_query(index, cx)?;
        let db = dbs.into_iter().next().ok_or(NOT_YOURS)?;
        self.check_session(&db, cx)?;
        let sql = query.read(cx).text(cx);
        let note = format!(
            "This reads data, shows it in “{}” and shares up to {MAX_ROWS} rows with the agent.",
            query.read(cx).title()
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
        let grants = grants.clone();
        Ok(cx.spawn(async move |this, cx| {
            if let Err(message) = job.await {
                if message != DECLINED_QUERY {
                    let outcome = format!("MCP · {message}");
                    let entry = HistoryEntry::now(&db.name, &sql, outcome, true);
                    this.update(cx, |view, cx| view.record_agent(entry, cx))
                        .ok();
                }
                return Err(message);
            }
            let set = this
                .update(cx, |view, cx| {
                    grants.check(&db, need)?;
                    let index = view
                        .tabs
                        .iter()
                        .position(|tab| tab.id() == query.entity_id());
                    let index = index.ok_or("The user closed the tab.")?;
                    view.own_query(index, cx)?;
                    if query.read(cx).text(cx) != sql {
                        return Err(CHANGED.to_owned());
                    }
                    query.update(cx, |query, cx| {
                        query.show_finished_read(sql, kept.take(), cx)
                    });
                    let query = query.read(cx);
                    let (grid, _) = query.agent_grid(cx).ok_or("The query returned nothing.")?;
                    Ok(grid.shown().clone())
                })
                .map_err(|_| "Project closed.")??;
            let answer = cx.background_spawn(async move { sample(&set) }).await;
            grants.check(&db, need)?;
            answer
        }))
    }

    pub(super) fn close_agent_tab(
        &mut self,
        tab: &str,
        grants: &Grants,
        need: (&'static str, Need),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let (index, _) = self.find_agent_tab(tab, grants, need, cx)?;
        let tab = &self.tabs[index];
        let id = tab.id();
        if !self.agent_tabs.contains_key(&id) {
            return Err(NOT_YOURS.into());
        }
        if let Tab::Query(_) = tab {
            self.own_query(index, cx)?;
        }
        // Nothing tells whether the user worked on the charts of this one.
        if matches!(tab, Tab::Studio(_)) {
            return Err("Only the user closes Visualize tabs.".into());
        }
        if tab.needs_attention(cx) {
            return Err(CHANGED.into());
        }
        self.agent_tabs.remove(&id);
        if index == self.active {
            self.keep_typing(window, cx, |view, window, cx| {
                view.remove_tab(index, window, cx)
            });
        } else {
            // Out of sight: what the user has in front keeps the focus.
            self.tabs.remove(index);
            self.active -= usize::from(self.active > index);
            cx.notify();
        }
        Ok(())
    }
}
