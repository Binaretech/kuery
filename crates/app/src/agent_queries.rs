//! What agents run on this window's databases through Kuery's tools: what
//! waits, what runs and how the last ones ended. In memory only.
//!
//! The registry follows each execution to its real end: one whose chat
//! stopped stays listed as cancelling until its database stopped it.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use gpui_kit::{Context, SharedString, Task, WeakEntity};
use kuery_core::session::{QueryError, Session};
use serde_json::Value;

use crate::agent_levels::{Grants, Need, Rule};
use crate::connection::{Db, Environment, SessionKey};
use crate::mcp::Answer;
use crate::query_tab::{QueryTab, describe_error};

/// Finished executions kept.
const KEPT: usize = 200;

/// How often what runs is looked at.
const LOOK: Duration = Duration::from_millis(100);

/// What an agent is told when the user cancels its query.
pub const CANCELLED_BY_USER: &str = "Cancelled by the user. Do not retry it without asking.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Approval,
    Queued,
    Running,
    Cancelling,
    Done,
    Cancelled,
    Failed,
    TimedOut,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            State::Approval => "Waiting for approval",
            State::Queued => "Queued",
            State::Running => "Running",
            State::Cancelling => "Cancelling",
            State::Done => "Done",
            State::Cancelled => "Cancelled",
            State::Failed => "Failed",
            State::TimedOut => "Timed out",
        }
    }
}

/// Why an execution gave no result.
pub enum Fault {
    /// Words fit for the agent and the user.
    Message(String),
    /// The user said no.
    Declined(String),
    Database(QueryError),
    /// From the tab that runs an approved write, where only the user cancels.
    Write(QueryError),
}

/// What an execution came to, before anyone is told.
pub type Outcome = Result<Value, Fault>;

impl From<&str> for Fault {
    fn from(message: &str) -> Self {
        Fault::Message(message.into())
    }
}

impl From<String> for Fault {
    fn from(message: String) -> Self {
        Fault::Message(message)
    }
}

impl From<QueryError> for Fault {
    fn from(error: QueryError) -> Self {
        Fault::Database(error)
    }
}

impl Fault {
    fn state(&self) -> State {
        match self {
            Fault::Declined(_)
            | Fault::Database(QueryError::Cancelled)
            | Fault::Write(QueryError::Cancelled) => State::Cancelled,
            Fault::Database(error) | Fault::Write(error) if timed_out(error) => State::TimedOut,
            _ => State::Failed,
        }
    }

    /// For the user, who may see what the database said.
    fn detail(self) -> String {
        match self {
            Fault::Message(message) | Fault::Declined(message) => message,
            Fault::Database(error) | Fault::Write(error) => describe_error(error),
        }
    }

    /// For the agent. Connection and driver errors may contain addresses,
    /// paths or credentials.
    fn answer(&self, reason: Option<Reason>) -> String {
        match self {
            Fault::Message(message) | Fault::Declined(message) => message.clone(),
            Fault::Write(QueryError::Cancelled) => CANCELLED_BY_USER.into(),
            Fault::Write(_) => "Write failed. Check the query tab in Kuery.".into(),
            Fault::Database(QueryError::Rejected(reason)) => reason.to_string(),
            Fault::Database(QueryError::Cancelled) => match reason {
                Some(Reason::Cancelled) => CANCELLED_BY_USER.into(),
                Some(Reason::Level(refusal)) => refusal,
                None => "Query cancelled.".into(),
            },
            Fault::Database(QueryError::Database { code, .. }) => {
                format!("Database rejected the operation ({code}). Check SQL in Kuery.")
            }
            Fault::Database(_) => {
                "Database operation failed. Check the connection in Kuery.".into()
            }
        }
    }
}

/// Whether the statement hit its time limit, in each driver's words.
/// (Postgres's 57014 is also a cancel, which its driver tells apart.)
fn timed_out(error: &QueryError) -> bool {
    matches!(error, QueryError::Database { code, message }
        if matches!(code.as_str(), "57014" | "timeout") || message == "The statement ran out of time")
}

/// One execution as its work and the registry both see it. The work opens
/// its sessions through it, so stopping it reaches them whenever they come.
#[derive(Clone)]
pub struct Execution(Arc<Shared>);

/// What the user did that stops an execution.
#[derive(Clone)]
enum Reason {
    Cancelled,
    /// Its connection's level no longer allows it, or it is not shared now.
    Level(String),
}

struct Shared {
    /// Why the user stopped it, in words for its agent.
    reason: Mutex<Option<Reason>>,
    /// Its chat went away, so nobody will say how it ended.
    abandoned: AtomicBool,
    /// Closed when it has to stop, whoever asked.
    stop: async_channel::Sender<()>,
    stopped: async_channel::Receiver<()>,
    /// Scoped to this execution.
    sessions: Mutex<Vec<Session>>,
    rows: AtomicU64,
}

impl Execution {
    fn new() -> Self {
        let (stop, stopped) = async_channel::bounded(1);
        Self(Arc::new(Shared {
            reason: Mutex::default(),
            abandoned: AtomicBool::new(false),
            stop,
            stopped,
            sessions: Mutex::default(),
            rows: AtomicU64::new(0),
        }))
    }

    /// `session` for this execution alone.
    pub fn open(&self, session: &Session) -> Session {
        let session = session.scoped();
        let mut sessions = self.sessions();
        sessions.push(session.clone());
        // Checked with the list held: a stop either sees it there or is seen.
        if self.0.stop.is_closed() {
            session.cancel();
        }
        session
    }

    pub fn received(&self, rows: usize) {
        self.0.rows.store(rows as u64, Ordering::SeqCst);
    }

    /// Ends once it has to stop.
    pub async fn stopped(&self) {
        let _ = self.0.stopped.recv().await;
    }

    /// Stops it when dropped: its chat went away before it ended. After it
    /// ended that stops nothing.
    pub fn until_dropped(&self) -> StopOnDrop {
        StopOnDrop(Some(self.clone()))
    }

    fn stop(&self) {
        self.0.stop.close();
        for session in self.sessions().iter() {
            session.cancel();
        }
    }

    fn stop_for(&self, reason: Reason) {
        *self.reason() = Some(reason);
        self.stop();
    }

    fn reason(&self) -> std::sync::MutexGuard<'_, Option<Reason>> {
        self.0.reason.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn is_stopping(&self) -> bool {
        self.0.stop.is_closed()
    }

    fn sessions(&self) -> std::sync::MutexGuard<'_, Vec<Session>> {
        self.0
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn began(&self) -> Option<Instant> {
        self.sessions().iter().filter_map(Session::began).min()
    }

    fn is_running(&self) -> bool {
        self.sessions().iter().any(Session::is_running)
    }
}

pub struct StopOnDrop(Option<Execution>);

impl StopOnDrop {
    /// It goes on without the chat, as an approved write does.
    pub fn release(mut self) {
        self.0 = None;
    }
}

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        if let Some(execution) = self.0.take() {
            execution.0.abandoned.store(true, Ordering::SeqCst);
            execution.stop();
        }
    }
}

enum Phase {
    Approval,
    /// A read, through the execution's sessions.
    Reading,
    /// An approved write, which its tab runs.
    Writing(Instant),
    Finished(State, Option<Duration>),
}

pub struct AgentQuery {
    pub id: u64,
    pub agent: SharedString,
    pub connection: SharedString,
    pub environment: Environment,
    /// `PostgreSQL`, `SQLite`.
    pub engine: SharedString,
    pub tool: &'static str,
    pub sql: Option<SharedString>,
    /// The SQL's start on one line, for a row.
    pub preview: SharedString,
    /// When the agent asked, in seconds since 1970.
    pub at: u64,
    /// Why it ended as it did, or what it changed.
    pub detail: Option<SharedString>,
    /// The Agent write tab of an approved write.
    pub tab: Option<WeakEntity<QueryTab>>,
    need: Need,
    /// The connections it uses.
    keys: Vec<(SessionKey, SharedString)>,
    /// The user said yes to it.
    approved: bool,
    phase: Phase,
    execution: Execution,
    /// The state last announced.
    shown: State,
}

impl AgentQuery {
    pub fn state(&self) -> State {
        match self.phase {
            Phase::Finished(state, _) => state,
            _ if self.execution.is_stopping() => State::Cancelling,
            Phase::Approval => State::Approval,
            Phase::Reading if self.execution.began().is_none() => State::Queued,
            Phase::Reading | Phase::Writing(_) => State::Running,
        }
    }

    pub fn is_live(&self) -> bool {
        !matches!(self.phase, Phase::Finished(..))
    }

    /// Since it began to run, or how long it ran. `None` if it never did.
    pub fn elapsed(&self) -> Option<Duration> {
        match self.phase {
            Phase::Approval => None,
            Phase::Reading => self.execution.began().map(|began| began.elapsed()),
            Phase::Writing(began) => Some(began.elapsed()),
            Phase::Finished(_, elapsed) => elapsed,
        }
    }

    /// Rows received by a read that returns any.
    pub fn rows(&self) -> Option<u64> {
        (self.tool == "query_sql").then(|| self.execution.0.rows.load(Ordering::SeqCst))
    }

    pub fn can_cancel(&self) -> bool {
        matches!(self.state(), State::Queued | State::Running)
    }
}

/// What an agent asks to run.
pub struct Request {
    pub agent: SharedString,
    pub connection: SharedString,
    pub environment: Environment,
    pub engine: SharedString,
    pub tool: &'static str,
    pub need: Need,
    pub keys: Vec<(SessionKey, SharedString)>,
    pub sql: Option<String>,
    /// It waits for the user's yes first.
    pub approval: bool,
}

impl Request {
    pub fn new(agent: &SharedString, db: &Db, (tool, need): (&'static str, Need)) -> Self {
        Self {
            agent: agent.clone(),
            connection: db.name.clone(),
            environment: db.environment,
            engine: db.session.dialect().name.into(),
            tool,
            need,
            keys: vec![(db.session_key(), db.name.clone())],
            sql: None,
            approval: false,
        }
    }

    pub fn sql(mut self, sql: &str) -> Self {
        self.sql = Some(sql.into());
        self
    }

    pub fn needs_approval(mut self) -> Self {
        self.approval = true;
        self
    }

    /// It reads `other` too. Shown as the more delicate of both environments.
    pub fn and(mut self, other: &Db) -> Self {
        self.keys.push((other.session_key(), other.name.clone()));
        let engine = other.session.dialect().name;
        if self.connection != other.name {
            self.connection = format!("{} → {}", self.connection, other.name).into();
        }
        if self.engine != engine {
            self.engine = format!("{} → {engine}", self.engine).into();
        }
        self.environment = [Environment::Production, Environment::Staging]
            .into_iter()
            .find(|environment| [self.environment, other.environment].contains(environment))
            .unwrap_or(Environment::Development);
        self
    }
}

#[derive(Default)]
pub struct AgentQueries {
    /// Oldest first.
    live: Vec<AgentQuery>,
    /// Newest first.
    finished: VecDeque<AgentQuery>,
    last: u64,
    look: Option<Task<()>>,
}

impl AgentQueries {
    pub fn live(&self) -> &[AgentQuery] {
        &self.live
    }

    pub fn finished(&self) -> &VecDeque<AgentQuery> {
        &self.finished
    }

    pub fn get(&self, id: u64) -> Option<&AgentQuery> {
        self.live
            .iter()
            .chain(&self.finished)
            .find(|query| query.id == id)
    }

    /// The id of the last one added.
    pub fn last(&self) -> u64 {
        self.last
    }

    /// How many wait their turn, run or are being cancelled.
    pub fn running(&self) -> usize {
        self.live
            .iter()
            .filter(|query| query.state() != State::Approval)
            .count()
    }

    pub fn add(&mut self, request: Request, cx: &mut Context<Self>) -> (u64, Execution) {
        self.last += 1;
        let execution = Execution::new();
        let preview = request.sql.as_deref().unwrap_or_default();
        // A little more than fits, without going through all of it.
        let preview = preview
            .split_whitespace()
            .take(100)
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(300)
            .collect::<String>();
        let query = AgentQuery {
            id: self.last,
            agent: request.agent,
            connection: request.connection,
            environment: request.environment,
            engine: request.engine,
            tool: request.tool,
            sql: request.sql.map(Into::into),
            preview: preview.into(),
            at: crate::history::now(),
            detail: None,
            tab: None,
            need: request.need,
            keys: request.keys,
            approved: false,
            phase: match request.approval {
                true => Phase::Approval,
                false => Phase::Reading,
            },
            execution: execution.clone(),
            shown: State::Queued,
        };
        self.live.push(query);
        self.look(cx);
        cx.notify();
        (self.last, execution)
    }

    /// The user said yes to a read.
    pub fn approve(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(query) = self.live_mut(id) {
            query.phase = Phase::Reading;
            query.approved = true;
            cx.notify();
        }
    }

    /// The user said yes to a write, which `tab` now runs.
    pub fn write(&mut self, id: u64, tab: WeakEntity<QueryTab>, cx: &mut Context<Self>) {
        if let Some(query) = self.live_mut(id) {
            query.phase = Phase::Writing(Instant::now());
            query.tab = Some(tab);
            cx.notify();
        }
    }

    /// It ended. Returns what its agent is told.
    pub fn finish(&mut self, id: u64, result: Outcome, cx: &mut Context<Self>) -> Answer {
        let reason = self
            .live_mut(id)
            .and_then(|query| query.execution.reason().clone());
        let (state, detail, answer) = match result {
            // It ended before the database could stop it, but what it read
            // is no longer the agent's to have.
            Ok(_) if let Some(Reason::Level(refusal)) = reason => {
                let detail = "It ended as you changed the permissions. The agent did not get it.";
                (State::Done, Some(detail.into()), Err(refusal))
            }
            Ok(value) => {
                let changed = value["affected"].as_u64();
                let detail = changed.map(|n| match n {
                    1 => "1 row changed in its transaction".to_string(),
                    n => format!(
                        "{} rows changed in its transaction",
                        crate::ui::thousands(n)
                    ),
                });
                (State::Done, detail, Ok(value))
            }
            Err(fault) => {
                let answer = Err(fault.answer(reason));
                (fault.state(), Some(fault.detail()), answer)
            }
        };
        self.end(id, state, detail, cx);
        answer
    }

    fn end(&mut self, id: u64, state: State, detail: Option<String>, cx: &mut Context<Self>) {
        let Some(index) = self.live.iter().position(|query| query.id == id) else {
            return;
        };
        let mut query = self.live.remove(index);
        query.phase = Phase::Finished(state, query.elapsed());
        query.detail = detail.map(Into::into);
        // They would keep the agent's connection open.
        query.execution.sessions().clear();
        self.finished.push_front(query);
        self.finished.truncate(KEPT);
        cx.notify();
    }

    /// Cancels one, and no other. Its agent goes on with the turn.
    pub fn cancel(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(query) = self.live_mut(id).filter(|query| query.can_cancel()) else {
            return;
        };
        query.execution.stop_for(Reason::Cancelled);
        if matches!(query.phase, Phase::Writing(_))
            && let Some(tab) = query.tab.clone().and_then(|tab| tab.upgrade())
        {
            tab.update(cx, |tab, cx| tab.cancel_running(cx));
        }
        cx.notify();
    }

    /// Stops what `grants` does not allow now, on connections at a lower level
    /// or no longer shared: what runs, what waits its turn and what waits for
    /// a yes. A write that started stays.
    pub fn enforce(&mut self, grants: &Grants, cx: &mut Context<Self>) {
        for query in &self.live {
            let refusal = query.keys.iter().find_map(|(key, name)| {
                let Some(level) = grants.level_of(key) else {
                    return Some(format!(
                        "The user stopped sharing {name} with agents. Only the user can share \
                         it again, in Permissions in Kuery."
                    ));
                };
                let allowed = match level.rule(query.need) {
                    Rule::Allow => true,
                    Rule::Ask => query.approved || matches!(query.phase, Phase::Approval),
                    Rule::Refuse => false,
                };
                (!allowed).then(|| level.refusal(name, query.tool, query.need))
            });
            if let Some(refusal) = refusal
                && !matches!(query.phase, Phase::Writing(_))
            {
                query.execution.stop_for(Reason::Level(refusal));
            }
        }
        cx.notify();
    }

    pub fn cancel_all(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<_> = self.live.iter().map(|query| query.id).collect();
        for id in ids {
            self.cancel(id, cx);
        }
    }

    fn live_mut(&mut self, id: u64) -> Option<&mut AgentQuery> {
        self.live.iter_mut().find(|query| query.id == id)
    }

    /// Looks at what is live until nothing is.
    fn look(&mut self, cx: &mut Context<Self>) {
        if self.look.is_some() {
            return;
        }
        self.look = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(LOOK).await;
                let more = this.update(cx, |this, cx| {
                    this.sync(cx);
                    if this.live.is_empty() {
                        this.look = None;
                    }
                    this.look.is_some()
                });
                if !matches!(more, Ok(true)) {
                    break;
                }
            }
        }));
    }

    /// Notices what began, and what stopped with nobody left to say so.
    pub(crate) fn sync(&mut self, cx: &mut Context<Self>) {
        let mut stopped = Vec::new();
        let mut changed = false;
        for query in &mut self.live {
            let state = query.state();
            changed |= std::mem::replace(&mut query.shown, state) != state;
            let execution = &query.execution;
            if execution.0.abandoned.load(Ordering::SeqCst) && !execution.is_running() {
                let by_user = execution.reason().is_some();
                stopped.push((query.id, (!by_user).then(|| "The chat stopped".into())));
            }
        }
        for (id, detail) in stopped {
            self.end(id, State::Cancelled, detail, cx);
        }
        if changed {
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use gpui_kit::{AppContext as _, Entity};
    use serde_json::json;

    fn request(approval: bool) -> Request {
        Request {
            agent: "Agent".into(),
            connection: "local".into(),
            environment: Environment::Development,
            engine: "SQLite".into(),
            tool: "query_sql",
            need: Need::Query,
            keys: Vec::new(),
            sql: Some("select\n  1".into()),
            approval,
        }
    }

    fn add(queries: &Entity<AgentQueries>, approval: bool, cx: &mut TestAppContext) -> u64 {
        queries.update(cx, |queries, cx| queries.add(request(approval), cx).0)
    }

    fn state(queries: &Entity<AgentQueries>, id: u64, cx: &mut TestAppContext) -> State {
        queries.read_with(cx, |queries, _| queries.get(id).unwrap().state())
    }

    #[gpui::test]
    fn each_end_has_its_state_and_its_words(cx: &mut TestAppContext) {
        let queries = cx.new(|_| AgentQueries::default());
        let database = |code: &str, message: &str| QueryError::Database {
            code: code.into(),
            message: message.into(),
        };
        let mut end = |outcome: Outcome| {
            let id = add(&queries, false, cx);
            assert_eq!(state(&queries, id, cx), State::Queued);
            let answer = queries.update(cx, |queries, cx| queries.finish(id, outcome, cx));
            let detail =
                queries.read_with(cx, |queries, _| queries.get(id).unwrap().detail.clone());
            (state(&queries, id, cx), detail.unwrap_or_default(), answer)
        };
        assert_eq!(end(Ok(json!({}))), (State::Done, "".into(), Ok(json!({}))));
        assert_eq!(
            end(Ok(json!({"affected": 1}))).1,
            "1 row changed in its transaction"
        );
        assert_eq!(end(Err(Fault::Declined("No.".into()))).0, State::Cancelled);
        assert_eq!(
            end(Err(QueryError::Cancelled.into())).2,
            Err("Query cancelled.".into())
        );
        for error in [
            database("timeout", "Took too long"),
            database("57014", "canceling statement due to statement timeout"),
            database("HY000", "The statement ran out of time"),
        ] {
            assert_eq!(end(Err(error.clone().into())).0, State::TimedOut);
            assert_eq!(end(Err(Fault::Write(error))).0, State::TimedOut);
        }
        // The user sees what the database said; the agent only its code.
        let (state, detail, answer) = end(Err(database("42P01", "no table at 10.0.0.1").into()));
        assert_eq!(state, State::Failed);
        assert!(detail.contains("10.0.0.1"));
        assert!(!answer.unwrap_err().contains("10.0.0.1"));
        let (_, _, answer) = end(Err(Fault::Write(database("1", "at 10.0.0.1"))));
        assert!(!answer.unwrap_err().contains("10.0.0.1"));
        let (state, _, answer) = end(Err(Fault::Write(QueryError::Cancelled)));
        assert_eq!(
            (state, answer),
            (State::Cancelled, Err(CANCELLED_BY_USER.into()))
        );
    }

    #[gpui::test]
    fn cancelling_one_leaves_the_others(cx: &mut TestAppContext) {
        let queries = cx.new(|_| AgentQueries::default());
        let (first, second) = (add(&queries, false, cx), add(&queries, false, cx));
        let waiting = add(&queries, true, cx);
        queries.update(cx, |queries, cx| {
            // The dialog is the one to answer.
            queries.cancel(waiting, cx);
            queries.cancel(first, cx);
        });
        assert_eq!(state(&queries, first, cx), State::Cancelling);
        assert_eq!(state(&queries, second, cx), State::Queued);
        assert_eq!(state(&queries, waiting, cx), State::Approval);
        queries.read_with(cx, |queries, _| assert_eq!(queries.running(), 2));

        let cancelled = Err(QueryError::Cancelled.into());
        let answer = queries.update(cx, |queries, cx| queries.finish(first, cancelled, cx));
        assert_eq!(answer, Err(CANCELLED_BY_USER.into()));
        assert_eq!(state(&queries, first, cx), State::Cancelled);

        queries.update(cx, |queries, cx| queries.cancel_all(cx));
        assert_eq!(state(&queries, second, cx), State::Cancelling);
        assert_eq!(state(&queries, waiting, cx), State::Approval);
    }

    #[gpui::test]
    fn a_query_that_ends_as_it_is_cancelled_is_done(cx: &mut TestAppContext) {
        let queries = cx.new(|_| AgentQueries::default());
        let id = add(&queries, false, cx);
        let answer = queries.update(cx, |queries, cx| {
            queries.cancel(id, cx);
            queries.finish(id, Ok(json!({"rows": []})), cx)
        });
        assert_eq!(answer, Ok(json!({"rows": []})));
        assert_eq!(state(&queries, id, cx), State::Done);
        // Too late now, and it stays as it ended.
        queries.update(cx, |queries, cx| queries.cancel(id, cx));
        assert_eq!(state(&queries, id, cx), State::Done);
    }

    #[gpui::test]
    fn what_a_new_level_forbids_is_kept_from_the_agent(cx: &mut TestAppContext) {
        let queries = cx.new(|_| AgentQueries::default());
        let id = add(&queries, false, cx);
        let answer = queries.update(cx, |queries, cx| {
            let query = queries.live_mut(id).unwrap();
            query
                .execution
                .stop_for(Reason::Level("Not at this level.".into()));
            // Its rows had already arrived.
            queries.finish(id, Ok(json!({"rows": [["secret"]]})), cx)
        });
        assert_eq!(answer, Err("Not at this level.".into()));
        assert_eq!(state(&queries, id, cx), State::Done);
    }

    #[gpui::test]
    fn keeps_the_last_200_finished_and_every_live_one(cx: &mut TestAppContext) {
        let queries = cx.new(|_| AgentQueries::default());
        let live = add(&queries, false, cx);
        let ids: Vec<_> = (0..205).map(|_| add(&queries, false, cx)).collect();
        for id in &ids {
            queries.update(cx, |queries, cx| {
                queries.finish(*id, Ok(json!({})), cx).ok()
            });
        }
        queries.read_with(cx, |queries, _| {
            assert_eq!(queries.finished().len(), 200);
            assert_eq!(queries.finished()[0].id, ids[204]);
            assert!(queries.get(ids[4]).is_none() && queries.get(ids[5]).is_some());
            assert!(queries.get(live).unwrap().is_live());
            assert_eq!(queries.get(live).unwrap().preview, "select 1");
        });
    }

    #[gpui::test]
    fn one_whose_chat_went_away_ends_by_itself(cx: &mut TestAppContext) {
        let queries = cx.new(|_| AgentQueries::default());
        let mut abandon = |by_user: bool| {
            let (id, execution) = queries.update(cx, |queries, cx| queries.add(request(false), cx));
            if by_user {
                queries.update(cx, |queries, cx| queries.cancel(id, cx));
            }
            drop(execution.until_dropped());
            assert_eq!(state(&queries, id, cx), State::Cancelling);
            cx.executor().advance_clock(LOOK * 2);
            cx.run_until_parked();
            assert_eq!(state(&queries, id, cx), State::Cancelled);
            queries.read_with(cx, |queries, _| {
                assert!(queries.live().is_empty() && queries.look.is_none());
                queries.get(id).unwrap().detail.clone()
            })
        };
        assert_eq!(abandon(false).unwrap(), "The chat stopped");
        assert_eq!(abandon(true), None);
    }
}
