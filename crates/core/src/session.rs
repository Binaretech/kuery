//! A SQL session, whichever the database: what it may do, how a query runs,
//! what it reports while it runs, how it fails, and the [`Session`] that
//! drives any driver's [`Adapter`] by the same rules.

use std::cell::Cell;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::activity::{Activity, BackendId, Signal};
use crate::adapter::{Adapter, Discard, RowSink, Rows};
use crate::analysis::{self, StatementKind};
use crate::catalog::{CatalogOverview, FunctionInfo, TableDefinition, TableRef};
use crate::completion;
use crate::diagram::Diagram;
use crate::edit::WriteStatement;
use crate::read_only::{self, Rejection};
use crate::result_set::{Batch, BatchBuilder, ColumnKind, ResultSet};
use crate::script;
use crate::sql::Dialect;
use crate::worker::{Handle, Streamed, Worker};

/// What a connection allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Queries only. The norm in production.
    ReadOnly,
    /// Queries and row changes through the session's `apply`.
    ReadWrite,
}

#[derive(Debug, Clone)]
pub struct RunOptions {
    /// Maximum execution time on the server (`statement_timeout`).
    pub statement_timeout: Duration,
    /// Rows in the first batch: small so something shows up right away.
    pub first_batch_rows: usize,
    /// Maximum batch size; batches grow up to this.
    pub max_batch_rows: usize,
    /// How long a write waits for a lock before giving up (`lock_timeout`),
    /// so a busy table does not leave the script hanging.
    pub lock_timeout: Duration,
    /// Documents a document database's statement returns before its
    /// reading stops and its cursor closes; `None` reads them all. SQL
    /// runs have no use for it.
    pub max_documents: Option<usize>,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            statement_timeout: Duration::from_secs(30),
            first_batch_rows: 500,
            max_batch_rows: 50_000,
            lock_timeout: Duration::from_secs(5),
            max_documents: None,
        }
    }
}

#[derive(Debug)]
pub enum Event {
    Columns(Vec<String>),
    /// The kinds of the columns just announced, when the server reported
    /// them (single-statement reads). Comes right after their `Columns`.
    Types(Vec<ColumnKind>),
    Batch(Batch),
    Finished(Summary),
    Failed(QueryError),
}

/// What one statement of a previewed script did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatementImpact {
    /// Rows changed, or rows returned when `returns_rows`.
    pub rows: u64,
    pub returns_rows: bool,
}

#[derive(Debug, Clone)]
pub struct Summary {
    /// Rows returned (by the last statement that returns rows).
    pub rows: usize,
    /// Rows changed by the statements that do not return rows.
    pub affected: u64,
    /// Statements the server completed.
    pub statements: usize,
    pub elapsed: Duration,
    /// Time until the first batch arrived.
    pub first_batch_after: Option<Duration>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum QueryError {
    #[error("{0}")]
    Rejected(Rejection),
    #[error("{message}")]
    Database { code: String, message: String },
    #[error("Query cancelled")]
    Cancelled,
    #[error("Connection lost: {0}")]
    Connection(String),
    #[error("This connection is read-only: changes cannot be applied")]
    WritesDisabled,
    #[error("A transaction is open: commit it or roll it back first")]
    TransactionOpen,
    #[error("{0}")]
    Explain(String),
    /// What this database cannot do (here, or at all).
    #[error("{0}")]
    Unsupported(String),
    #[error(
        "Expected to change {expected} row but {actual} changed: the row no longer exists or someone modified it. No changes were applied."
    )]
    RowMismatch {
        sql: String,
        expected: u64,
        actual: u64,
    },
}

/// Gathers a run's events into one result: the last result's columns and
/// rows, or its error. A channel closed before the end means cancelled.
pub async fn collect(rx: async_channel::Receiver<Event>) -> Result<ResultSet, QueryError> {
    let mut set = ResultSet::default();
    while let Ok(event) = rx.recv().await {
        match event {
            Event::Columns(names) => set = ResultSet::new(names),
            Event::Types(kinds) => set.set_kinds(kinds),
            Event::Batch(batch) => set.push(batch),
            Event::Finished(_) => return Ok(set),
            Event::Failed(error) => return Err(error),
        }
    }
    Err(QueryError::Cancelled)
}

// The session -----------------------------------------------------------

/// Opens an adapter, on the session's thread: at [`Session::open`] and
/// again for each [`Session::reopen`].
pub type Opener = Arc<dyn Fn(Access) -> Result<Box<dyn Adapter>, String> + Send + Sync>;

/// An open connection to a SQL database, whichever its driver. Cheap to
/// clone; runs one job at a time on a thread of its own, which ends (and
/// closes the connection) when the last clone is dropped.
///
/// Every query is read-only in two layers: the SQL is analysed first
/// ([`read_only::check_in`]), then it runs in the dialect's read-only
/// transaction. Writes need a read-write session and come in four kinds:
/// row changes ([`Self::apply`]), scripts in a transaction that stays open
/// until [`Self::commit`] or [`Self::rollback`] ([`Self::run_in_transaction`],
/// each script under a savepoint so a failure undoes only itself), scripts
/// kept as soon as they end ([`Self::run_autocommit`], all of a script or
/// none of it), and previews that undo everything ([`Self::preview`]).
/// Where the dialect commits schema changes by itself, they are refused
/// wherever an undo is promised.
#[derive(Clone)]
pub struct Session {
    handle: Handle<dyn Adapter>,
    shared: Arc<Shared>,
}

/// What the adapter said about itself when it opened, with the access it
/// was opened for and the way to open it again.
struct Shared {
    dialect: &'static Dialect,
    server: String,
    access: Access,
    has_activity: bool,
    notice: Option<String>,
    opener: Opener,
}

impl Session {
    /// Opens a session: `opener` runs on the session's own thread.
    pub fn open(
        opener: Opener,
        access: Access,
    ) -> impl Future<Output = Result<Session, String>> + Send + 'static {
        let reopen = opener.clone();
        let opened = Handle::open(
            access,
            move || opener(access),
            move |adapter: &dyn Adapter| Shared {
                dialect: adapter.dialect(),
                server: adapter.server(),
                access,
                has_activity: adapter.has_activity(),
                notice: adapter.notice(),
                opener: reopen,
            },
        );
        async move {
            let (handle, shared) = opened.await?;
            Ok(Session {
                handle,
                shared: Arc::new(shared),
            })
        }
    }

    /// Another session to the same database, with `access`.
    pub fn reopen(
        &self,
        access: Access,
    ) -> impl Future<Output = Result<Session, String>> + Send + 'static {
        Session::open(self.shared.opener.clone(), access)
    }

    /// The same session for one piece of work that may be abandoned:
    /// [`Self::cancel`] on what this returns (or its clones) stops only the
    /// reads started through it, catalog reads too, whether they run or
    /// wait, and it starts no more. Other work on the session goes on.
    pub fn scoped(&self) -> Session {
        Session {
            handle: self.handle.scoped(),
            shared: self.shared.clone(),
        }
    }

    /// When the first read of a [`Self::scoped`] session left the queue and
    /// began; `None` before that, or when it is not one.
    pub fn began(&self) -> Option<Instant> {
        self.handle.began()
    }

    /// Whether a read of a [`Self::scoped`] session runs now. After a cancel
    /// it goes false once the database stopped.
    pub fn is_running(&self) -> bool {
        self.handle.is_running()
    }

    pub fn dialect(&self) -> &'static Dialect {
        self.shared.dialect
    }

    /// `PostgreSQL 16.4`, for the status bar.
    pub fn server_label(&self) -> &str {
        &self.shared.server
    }

    pub fn access(&self) -> Access {
        self.shared.access
    }

    /// Whether the Plan tab can draw this database's plans.
    pub fn has_plans(&self) -> bool {
        self.shared.dialect.explain.is_some()
    }

    /// Whether the server's sessions can be watched (Server Activity).
    pub fn has_activity(&self) -> bool {
        self.shared.has_activity
    }

    /// What the driver said the user should know about this connection
    /// (see [`Adapter::notice`]).
    pub fn notice(&self) -> Option<&str> {
        self.shared.notice.as_deref()
    }

    pub fn in_transaction(&self) -> bool {
        self.handle.in_transaction()
    }

    /// Runs `job` on the session's thread.
    fn call<T, F>(
        &self,
        job: F,
    ) -> impl Future<Output = Result<T, QueryError>> + Send + 'static + use<T, F>
    where
        T: Send + 'static,
        F: FnOnce(&mut Worker<dyn Adapter>) -> Result<T, QueryError> + Send + 'static,
    {
        self.handle.call(job)
    }

    /// Runs `job` on the session's thread, streaming its events.
    fn stream<F>(&self, job: F) -> async_channel::Receiver<Event>
    where
        F: FnOnce(
                &mut Worker<dyn Adapter>,
                &async_channel::Sender<Event>,
            ) -> Result<Summary, QueryError>
            + Send
            + 'static,
    {
        self.handle.stream(job)
    }

    /// Runs one read-only statement and returns its events. Dropping the
    /// receiver stops it.
    pub fn run_read_only(
        &self,
        sql: String,
        options: RunOptions,
    ) -> async_channel::Receiver<Event> {
        if let Err(rejection) = read_only::check_in(self.dialect(), &sql) {
            let (tx, rx) = async_channel::bounded(1);
            let _ = tx.try_send(Event::Failed(QueryError::Rejected(rejection)));
            return rx;
        }
        self.stream(move |worker, tx| worker.read(&sql, &options, tx, true))
    }

    pub fn fetch_all(
        &self,
        sql: String,
        options: RunOptions,
    ) -> impl Future<Output = Result<ResultSet, QueryError>> + use<> {
        collect(self.run_read_only(sql, options))
    }

    /// Applies row changes in a transaction of their own: each must change
    /// exactly the rows it expects, or nothing is kept
    /// ([`QueryError::RowMismatch`]).
    pub fn apply(
        &self,
        statements: Vec<WriteStatement>,
    ) -> impl Future<Output = Result<u64, QueryError>> + Send + use<> {
        self.call(move |worker| worker.apply(&statements))
    }

    /// Runs a script inside the session's open transaction (opening one),
    /// under a savepoint: a failing script undoes only itself.
    pub fn run_in_transaction(
        &self,
        sql: String,
        options: RunOptions,
    ) -> async_channel::Receiver<Event> {
        self.stream(move |worker, tx| worker.write_in_transaction(&sql, &options, tx))
    }

    /// Runs a script and keeps its changes when it ends: all of it, or none
    /// of it if a statement fails. A single statement runs as is, so one
    /// that refuses to run in a transaction (`VACUUM`) works.
    pub fn run_autocommit(
        &self,
        sql: String,
        options: RunOptions,
    ) -> async_channel::Receiver<Event> {
        self.stream(move |worker, tx| worker.write_autocommit(&sql, &options, tx))
    }

    /// Runs a script, counts what each statement changes or returns, and
    /// undoes it all.
    pub fn preview(
        &self,
        sql: String,
        options: RunOptions,
    ) -> impl Future<Output = Result<Vec<StatementImpact>, QueryError>> + Send + use<> {
        self.call(move |worker| worker.preview(&sql, &options))
    }

    /// The plan of `statement` (see [`Dialect::explain`]): estimated, or
    /// with `analyze` measured by running it, which only reads may do here
    /// (for the others, [`Self::explain_and_undo`]).
    pub fn explain(
        &self,
        statement: String,
        analyze: bool,
        options: RunOptions,
    ) -> impl Future<Output = Result<String, QueryError>> + Send + use<> {
        self.call(move |worker| worker.explain(&statement, analyze, &options))
    }

    /// The measured plan of a statement that may write: run, then undone
    /// like a preview. Needs a read-write session.
    pub fn explain_and_undo(
        &self,
        statement: String,
        options: RunOptions,
    ) -> impl Future<Output = Result<String, QueryError>> + Send + use<> {
        self.call(move |worker| worker.explain_and_undo(&statement, &options))
    }

    pub fn commit(&self) -> impl Future<Output = Result<(), QueryError>> + Send + use<> {
        self.call(|worker| worker.end_transaction("commit"))
    }

    pub fn rollback(&self) -> impl Future<Output = Result<(), QueryError>> + Send + use<> {
        self.call(|worker| worker.end_transaction("rollback"))
    }

    /// Stops the running statement, if any: now, and again every quarter
    /// second while it goes on. Catalog reads go on, as the sidebar may be
    /// waiting for them, unless they came from a [`Self::scoped`] session.
    pub fn cancel(&self) {
        self.handle.cancel();
    }

    pub fn overview(
        &self,
    ) -> impl Future<Output = Result<CatalogOverview, QueryError>> + Send + use<> {
        self.call(|worker| worker.catalog(|adapter| adapter.overview()))
    }

    pub fn definition(
        &self,
        table: TableRef,
    ) -> impl Future<Output = Result<TableDefinition, QueryError>> + Send + use<> {
        self.call(move |worker| worker.catalog(|adapter| adapter.definition(&table)))
    }

    pub fn routine_source(
        &self,
        routine: FunctionInfo,
    ) -> impl Future<Output = Result<String, QueryError>> + Send + use<> {
        self.call(move |worker| worker.catalog(|adapter| adapter.routine_source(&routine)))
    }

    /// What completion knows: schemas, tables and their columns.
    pub fn completion_catalog(
        &self,
    ) -> impl Future<Output = Result<completion::Catalog, QueryError>> + Send + use<> {
        self.call(|worker| {
            worker.catalog(|adapter| {
                let search_path = adapter.search_path()?;
                let overview = adapter.overview()?;
                let columns = adapter.columns(None)?;
                Ok(completion::Catalog::compose(
                    search_path,
                    &overview,
                    columns,
                    adapter.dialect(),
                ))
            })
        })
    }

    /// A schema's tables with their columns and the foreign keys between
    /// them, to draw.
    pub fn diagram(
        &self,
        schema: String,
    ) -> impl Future<Output = Result<Diagram, QueryError>> + Send + use<> {
        self.call(move |worker| {
            worker.catalog(|adapter| {
                let overview = adapter.overview()?;
                let columns = adapter.columns(Some(&schema))?;
                let keys = adapter.foreign_keys(&schema)?;
                Ok(Diagram::compose(&schema, &overview.tables, columns, keys))
            })
        })
    }

    pub fn activity(&self) -> impl Future<Output = Result<Activity, QueryError>> + Send + use<> {
        self.call(|worker| worker.catalog(|adapter| adapter.activity()))
    }

    pub fn signal(
        &self,
        id: BackendId,
        signal: Signal,
    ) -> impl Future<Output = Result<bool, QueryError>> + Send + use<> {
        self.call(move |worker| {
            worker.ensure_connected()?;
            if let Err(error) = worker.adapter.limit(&RunOptions::default()) {
                if matches!(error, QueryError::Connection(_)) {
                    worker.reconnect()?;
                    worker.adapter.limit(&RunOptions::default())?;
                } else {
                    return Err(error);
                }
            }
            let outcome = worker.adapter.signal(&id, signal);
            if matches!(outcome, Err(QueryError::Connection(_))) {
                worker.mark_disconnected();
            }
            outcome
        })
    }
}

/// The name Kuery gives the savepoint of each kind of run.
const READ: &str = "kuery_read";
const RUN: &str = "kuery_run";
const PREVIEW: &str = "kuery_preview";

/// The rules a SQL adapter is driven by, on the session's thread.
impl Worker<dyn Adapter> {
    fn dialect(&self) -> &'static Dialect {
        self.adapter.dialect()
    }

    fn exec(&mut self, sql: &str) -> Result<(), QueryError> {
        self.adapter.execute(sql, &mut Discard).map(|_| ())
    }

    /// Frees a savepoint where the database can; elsewhere it stays until the
    /// transaction ends.
    fn release(&mut self, name: &str) -> Result<(), QueryError> {
        match self.dialect().release(name) {
            Some(sql) => self.exec(&sql),
            None => Ok(()),
        }
    }

    fn exec_all(&mut self, statements: &[&str]) -> Result<(), QueryError> {
        statements.iter().try_for_each(|sql| self.exec(sql))
    }

    /// Statements the dialect commits by itself, which nothing could undo.
    fn refuse_implicit_commits(&self, sql: &str, place: &str) -> Result<(), QueryError> {
        let dialect = self.dialect();
        if !dialect.implicit_commits {
            return Ok(());
        }
        // What cannot be read may commit by itself too.
        let Ok(analysis) = analysis::analyze_in(dialect, sql) else {
            return Err(QueryError::Unsupported(format!(
                "Kuery cannot read this statement to tell whether {} commits it by itself, \
                 so it cannot run {place}",
                dialect.name
            )));
        };
        const COMMITTING: [&str; 7] = [
            "TRUNCATE", "RENAME", "LOCK", "UNLOCK", "ANALYZE", "OPTIMIZE", "REPAIR",
        ];
        let commits = |summary: &str| {
            let first = summary.split_whitespace().next().unwrap_or_default();
            COMMITTING.contains(&first.to_uppercase().as_str())
        };
        match analysis
            .statements
            .iter()
            .find(|s| s.kind == StatementKind::Schema || commits(&s.summary))
        {
            Some(statement) => Err(QueryError::Unsupported(format!(
                "{} commits {} by itself, so it cannot run {place}",
                dialect.name, statement.summary
            ))),
            None => Ok(()),
        }
    }

    /// Runs `job` in a read-only transaction (or, inside the open write
    /// transaction, under a savepoint undone afterwards).
    fn read_with<T>(
        &mut self,
        options: &RunOptions,
        job: impl FnOnce(&mut Self) -> Result<T, QueryError>,
    ) -> Result<T, QueryError> {
        self.ensure_connected()?;
        let outcome = self.read_with_once(options, job);
        if matches!(outcome, Err(QueryError::Connection(_))) {
            self.mark_disconnected();
        }
        outcome
    }

    fn read_with_once<T>(
        &mut self,
        options: &RunOptions,
        job: impl FnOnce(&mut Self) -> Result<T, QueryError>,
    ) -> Result<T, QueryError> {
        self.adapter.limit(options)?;
        let transactions = &self.dialect().transactions;
        if self.state.in_transaction.load(Ordering::SeqCst) {
            self.exec(&self.dialect().savepoint(READ))?;
            let outcome = job(self);
            let undone = self.exec(&self.dialect().rollback_to(READ));
            let _ = self.release(READ);
            // A dropped connection, or a savepoint that cannot be rolled back to, means the write transaction is gone
            // (SQL Server rolls it all back on a deadlock or a snapshot conflict).
            if matches!(outcome, Err(QueryError::Connection(_))) || undone.is_err() {
                self.lose_transaction();
            }
            return outcome;
        }
        if let Err(error) = self.exec_all(transactions.begin_read_only) {
            // What did begin must not outlive it: an aborted transaction,
            // SQLite's query_only.
            self.end_read_only();
            return Err(error);
        }
        let outcome = job(self);
        self.end_read_only();
        outcome
    }

    /// Runs a read-only `job`, reconnecting and retrying once when an idle
    /// connection dropped before any user transaction was open.
    fn read_with_retry<T>(
        &mut self,
        options: &RunOptions,
        mut job: impl FnMut(&mut Self) -> Result<T, QueryError>,
    ) -> Result<T, QueryError> {
        let in_tx = self.state.in_transaction.load(Ordering::SeqCst);
        match self.read_with(options, |worker| job(worker)) {
            Err(QueryError::Connection(_))
                if !in_tx && !self.state.cancelled.load(Ordering::SeqCst) =>
            {
                self.reconnect()?;
                self.read_with(options, |worker| job(worker))
            }
            outcome => outcome,
        }
    }

    /// Every step, even after one fails: there is never anything to keep.
    fn end_read_only(&mut self) {
        for sql in self.dialect().transactions.end_read_only {
            let _ = self.exec(sql);
        }
    }

    fn catalog<T>(
        &mut self,
        mut job: impl FnMut(&mut dyn Adapter) -> Result<T, QueryError>,
    ) -> Result<T, QueryError> {
        // Not a run otherwise: a cancel meant for a query waiting behind it
        // would stop the sidebar's catalog and let the query go.
        let cancellable = self.is_scoped();
        if cancellable {
            self.begin_run()?;
        }
        let outcome = self.read_with_retry(&RunOptions::default(), |worker| {
            job(worker.adapter.as_mut())
        });
        if !cancellable {
            return outcome;
        }
        // Some drivers report a stopped catalog query as any other failure.
        let stopped = self.state.cancelled.load(Ordering::SeqCst)
            && !matches!(outcome, Err(QueryError::Connection(_)));
        let outcome = self.end_run(outcome);
        if stopped {
            return Err(QueryError::Cancelled);
        }
        outcome
    }

    fn read(
        &mut self,
        sql: &str,
        options: &RunOptions,
        tx: &async_channel::Sender<Event>,
        typed: bool,
    ) -> Result<Summary, QueryError> {
        let started = Instant::now();
        self.begin_run()?;
        let in_tx = self.state.in_transaction.load(Ordering::SeqCst);
        let emitted = Cell::new(false);
        let mut outcome = self.read_with(options, |worker| {
            worker.run_script(sql, options, tx, typed, started, Some(&emitted))
        });
        if matches!(outcome, Err(QueryError::Connection(_)))
            && !in_tx
            && !emitted.get()
            && !self.state.cancelled.load(Ordering::SeqCst)
        {
            outcome = self.reconnect().and_then(|()| {
                self.read_with(options, |worker| {
                    worker.run_script(sql, options, tx, typed, started, None)
                })
            });
        }
        self.end_run(outcome)
    }

    fn write_in_transaction(
        &mut self,
        sql: &str,
        options: &RunOptions,
        tx: &async_channel::Sender<Event>,
    ) -> Result<Summary, QueryError> {
        self.writable()?;
        self.refuse_implicit_commits(sql, "inside a transaction; run it in Full write")?;
        // The savepoint is set up outside the run, where a cancel cannot
        // break it and the transaction with it: a run already cancelled
        // sets up nothing.
        self.may_run()?;
        self.ensure_connected()?;
        let started = Instant::now();
        let opened = !self.state.in_transaction.load(Ordering::SeqCst);
        let setup = |worker: &mut Self| -> Result<(), QueryError> {
            worker.adapter.limit(options)?;
            let dialect = worker.dialect();
            if opened {
                worker.exec(dialect.transactions.begin)?;
                worker.state.in_transaction.store(true, Ordering::SeqCst);
            }
            if let Err(error) = worker.exec(&dialect.savepoint(RUN)) {
                worker.lose_transaction();
                return Err(error);
            }
            Ok(())
        };
        if let Err(error) = setup(self) {
            if matches!(error, QueryError::Connection(_)) {
                if opened {
                    self.reconnect()?;
                    setup(self)?;
                } else {
                    self.mark_disconnected();
                    return Err(error);
                }
            } else {
                return Err(error);
            }
        }
        let dialect = self.dialect();
        if let Err(cancelled) = self.begin_run() {
            // Cancelled while it was set up: nothing ran, and the
            // transaction is left as it was.
            let undone = self
                .exec(&dialect.rollback_to(RUN))
                .and_then(|()| self.release(RUN));
            if opened || undone.is_err() {
                self.lose_transaction();
            }
            return Err(cancelled);
        }
        let outcome = self.run_script(sql, options, tx, false, started, None);
        // Cancelled: undone, like any failure.
        let outcome = self.end_run(outcome);
        if matches!(outcome, Err(QueryError::Connection(_))) {
            self.mark_disconnected();
            return outcome;
        }
        let closed = if outcome.is_ok() {
            self.release(RUN)
        } else {
            self.exec(&dialect.rollback_to(RUN))
                .and_then(|()| self.release(RUN))
        };
        if let Err(error) = closed {
            // The savepoint is gone only if the transaction is (the script
            // ended it itself, or the connection dropped).
            if matches!(error, QueryError::Connection(_)) {
                self.mark_disconnected();
            } else {
                self.lose_transaction();
            }
            return Err(outcome.err().unwrap_or(error));
        }
        outcome
    }

    /// The transaction is no longer what Kuery opened: roll back whatever is
    /// left and forget it.
    fn lose_transaction(&mut self) {
        let _ = self.exec("rollback");
        self.state.in_transaction.store(false, Ordering::SeqCst);
    }

    fn write_autocommit(
        &mut self,
        sql: &str,
        options: &RunOptions,
        tx: &async_channel::Sender<Event>,
    ) -> Result<Summary, QueryError> {
        self.writable()?;
        if self.state.in_transaction.load(Ordering::SeqCst) {
            return Err(QueryError::TransactionOpen);
        }
        let started = Instant::now();
        let single = statements(self.dialect(), sql).len() <= 1;
        self.begin_run()?;
        if let Err(error) = self.ensure_connected() {
            return self.end_run(Err(error));
        }
        let mut limited = self.adapter.limit(options);
        if matches!(limited, Err(QueryError::Connection(_)))
            && !self.state.cancelled.load(Ordering::SeqCst)
        {
            limited = self.reconnect().and_then(|()| self.adapter.limit(options));
        }
        if single {
            let outcome =
                limited.and_then(|()| self.run_script(sql, options, tx, false, started, None));
            if matches!(outcome, Err(QueryError::Connection(_))) {
                self.mark_disconnected();
            }
            // Kept or not, it ran: a late cancel does not undo it.
            self.state.running.store(false, Ordering::SeqCst);
            self.state.cancelled.store(false, Ordering::SeqCst);
            return outcome;
        }
        let mut began = limited.and_then(|()| self.exec(self.dialect().transactions.begin));
        if matches!(began, Err(QueryError::Connection(_)))
            && !self.state.cancelled.load(Ordering::SeqCst)
        {
            began = self
                .reconnect()
                .and_then(|()| self.adapter.limit(options))
                .and_then(|()| self.exec(self.dialect().transactions.begin));
        }
        if let Err(error) = began {
            if matches!(error, QueryError::Connection(_)) {
                self.mark_disconnected();
            }
            return self.end_run(Err(error));
        }
        let outcome = self.run_script(sql, options, tx, false, started, None);
        let outcome = self.end_run(outcome);
        if matches!(outcome, Err(QueryError::Connection(_))) {
            self.mark_disconnected();
            return outcome;
        }
        let close = if outcome.is_ok() {
            "commit"
        } else {
            "rollback"
        };
        if let Err(error) = self.exec(close) {
            if matches!(error, QueryError::Connection(_)) {
                self.mark_disconnected();
            }
            return Err(error);
        }
        outcome
    }

    /// Runs `job` and undoes whatever it did: under a savepoint inside the
    /// open transaction, or in a transaction of its own rolled back.
    fn undone<T>(
        &mut self,
        options: &RunOptions,
        job: impl FnOnce(&mut Self) -> Result<T, QueryError>,
    ) -> Result<T, QueryError> {
        self.ensure_connected()?;
        let in_transaction = self.state.in_transaction.load(Ordering::SeqCst);
        let begin = |worker: &mut Self| -> Result<(), QueryError> {
            worker.adapter.limit(options)?;
            let dialect = worker.dialect();
            if in_transaction {
                worker.exec(&dialect.savepoint(PREVIEW))
            } else {
                worker.exec(dialect.transactions.begin)
            }
        };
        if let Err(error) = begin(self) {
            if matches!(error, QueryError::Connection(_)) {
                if !in_transaction {
                    self.reconnect()?;
                    begin(self)?;
                } else {
                    self.mark_disconnected();
                    return Err(error);
                }
            } else {
                return Err(error);
            }
        }
        let dialect = self.dialect();
        let outcome = job(self);
        if matches!(outcome, Err(QueryError::Connection(_))) {
            self.mark_disconnected();
            return outcome;
        }
        // Even halfway.
        let undone = if in_transaction {
            self.exec(&dialect.rollback_to(PREVIEW))
                .and_then(|()| self.release(PREVIEW))
        } else {
            self.exec("rollback")
        };
        if let Err(error) = &undone {
            if matches!(error, QueryError::Connection(_)) {
                self.mark_disconnected();
            } else if in_transaction {
                self.lose_transaction();
            }
        }
        let value = outcome?;
        undone?;
        Ok(value)
    }

    fn preview(
        &mut self,
        sql: &str,
        options: &RunOptions,
    ) -> Result<Vec<StatementImpact>, QueryError> {
        self.writable()?;
        self.refuse_implicit_commits(sql, "in a preview, which must undo everything")?;
        let statements = statements(self.dialect(), sql);
        self.undone(options, |worker| {
            statements
                .iter()
                .map(|statement| {
                    let mut counter = Counter::default();
                    let changed = worker.adapter.execute(statement, &mut counter)?;
                    Ok(match counter.columns {
                        true => StatementImpact {
                            rows: counter.rows,
                            returns_rows: true,
                        },
                        false => StatementImpact {
                            rows: changed,
                            returns_rows: false,
                        },
                    })
                })
                .collect()
        })
    }

    fn explain(
        &mut self,
        statement: &str,
        analyze: bool,
        options: &RunOptions,
    ) -> Result<String, QueryError> {
        let dialect = self.dialect();
        let explain = dialect.explain.ok_or_else(|| {
            QueryError::Unsupported(format!("Plans are not drawn for {} yet", dialect.name))
        })?;
        let sql = explain(statement, analyze).map_err(QueryError::Explain)?;
        if analyze {
            read_only::check_in(dialect, statement).map_err(QueryError::Rejected)?;
        }
        self.begin_run()?;
        let outcome = self.read_with_retry(options, |worker| worker.first_value(&sql));
        self.end_run(outcome)
    }

    fn explain_and_undo(
        &mut self,
        statement: &str,
        options: &RunOptions,
    ) -> Result<String, QueryError> {
        self.writable()?;
        let dialect = self.dialect();
        let explain = dialect.explain.ok_or_else(|| {
            QueryError::Unsupported(format!("Plans are not drawn for {} yet", dialect.name))
        })?;
        let sql = explain(statement, true).map_err(QueryError::Explain)?;
        self.refuse_implicit_commits(statement, "while measuring its plan")?;
        self.begin_run()?;
        let outcome = self.undone(options, |worker| worker.first_value(&sql));
        self.end_run(outcome)
    }

    fn first_value(&mut self, sql: &str) -> Result<String, QueryError> {
        let mut rows = Rows::default();
        self.adapter.execute(sql, &mut rows)?;
        rows.get(0, 0)
            .map(str::to_string)
            .ok_or_else(|| QueryError::Explain("The database returned no plan".into()))
    }

    fn end_transaction(&mut self, command: &str) -> Result<(), QueryError> {
        if !self.state.in_transaction.load(Ordering::SeqCst) {
            return Ok(());
        }
        let result = self.exec(command);
        // Whatever happened, the transaction is over: a failed COMMIT ends
        // it too, and so does a lost connection.
        if matches!(result, Err(QueryError::Connection(_))) {
            self.mark_disconnected();
        } else {
            self.state.in_transaction.store(false, Ordering::SeqCst);
        }
        result
    }

    fn apply(&mut self, statements: &[WriteStatement]) -> Result<u64, QueryError> {
        self.writable()?;
        if statements.is_empty() {
            return Ok(0);
        }
        if self.state.in_transaction.load(Ordering::SeqCst) {
            return Err(QueryError::TransactionOpen);
        }
        self.ensure_connected()?;
        let begin = |worker: &mut Self| -> Result<(), QueryError> {
            worker.adapter.limit(&RunOptions {
                statement_timeout: Duration::from_secs(15),
                ..RunOptions::default()
            })?;
            worker.exec(worker.dialect().transactions.begin)
        };
        if let Err(error) = begin(self) {
            if matches!(error, QueryError::Connection(_)) {
                self.reconnect()?;
                begin(self)?;
            } else {
                return Err(error);
            }
        }
        let mut total = 0;
        for statement in statements {
            let failure = match self.adapter.execute(statement.sql(), &mut Discard) {
                Err(error) => Some(error),
                Ok(actual) if actual != statement.expected_rows() => {
                    Some(QueryError::RowMismatch {
                        sql: statement.sql().to_string(),
                        expected: statement.expected_rows(),
                        actual,
                    })
                }
                Ok(actual) => {
                    total += actual;
                    None
                }
            };
            if let Some(error) = failure {
                if matches!(error, QueryError::Connection(_)) {
                    self.mark_disconnected();
                } else {
                    let _ = self.exec("rollback");
                }
                return Err(error);
            }
        }
        if let Err(error) = self.exec("commit") {
            if matches!(error, QueryError::Connection(_)) {
                self.mark_disconnected();
            }
            return Err(error);
        }
        Ok(total)
    }

    /// Runs each statement of `sql` in turn, streaming the rows of those
    /// that return any.
    fn run_script(
        &mut self,
        sql: &str,
        options: &RunOptions,
        tx: &async_channel::Sender<Event>,
        typed: bool,
        started: Instant,
        emitted: Option<&Cell<bool>>,
    ) -> Result<Summary, QueryError> {
        let mut stream = Stream {
            tx,
            typed,
            options,
            started,
            builder: None,
            batch_rows: options.first_batch_rows.max(1),
            rows: 0,
            first_batch_after: None,
            reader_gone: Cell::new(false),
            emitted,
        };
        let mut summary = Summary {
            rows: 0,
            affected: 0,
            statements: 0,
            elapsed: Duration::ZERO,
            first_batch_after: None,
        };
        for statement in statements(self.dialect(), sql) {
            match self.adapter.execute(&statement, &mut stream) {
                Ok(changed) => {
                    // The statement is over: with the reader gone there is
                    // nothing left to stop.
                    stream.flush()?;
                    summary.affected += changed;
                }
                Err(error) => {
                    // The reader went away and the statement stopped for it:
                    // stop it on the server too. Not when the server reported
                    // the cancel itself, nor after another error ended it: a
                    // cancel that arrives after the statement ended stops the
                    // next one (Postgres cancels whatever the connection runs).
                    if stream.reader_gone.get() && matches!(error, QueryError::Cancelled) {
                        self.stop_statement();
                    }
                    return Err(error);
                }
            }
            summary.statements += 1;
            if stream.builder.is_some() {
                summary.rows = stream.rows;
            }
        }
        summary.first_batch_after = stream.first_batch_after;
        summary.elapsed = started.elapsed();
        Ok(summary)
    }
}

impl Streamed for Event {
    type Summary = Summary;

    fn finished(summary: Summary) -> Self {
        Event::Finished(summary)
    }

    fn failed(error: QueryError) -> Self {
        Event::Failed(error)
    }
}

/// The statements of a script, in order; the whole text when it cannot be
/// split.
fn statements(dialect: &Dialect, sql: &str) -> Vec<String> {
    match script::statements_in(dialect, sql) {
        Some(ranges) if !ranges.is_empty() => ranges
            .into_iter()
            .map(|range| sql[range].to_string())
            .collect(),
        _ => vec![sql.to_string()],
    }
}

/// Streams a script's rows as batches that grow, as events.
struct Stream<'a> {
    tx: &'a async_channel::Sender<Event>,
    typed: bool,
    options: &'a RunOptions,
    started: Instant,
    /// The current result's, once it announced its columns.
    builder: Option<BatchBuilder>,
    batch_rows: usize,
    /// Rows of the current result.
    rows: usize,
    first_batch_after: Option<Duration>,
    /// Whether a send failed because the receiver was dropped.
    reader_gone: Cell<bool>,
    /// Marked once any event is sent to the receiver, so a dropped connection
    /// mid-stream is not retried transparently.
    emitted: Option<&'a Cell<bool>>,
}

impl Stream<'_> {
    fn send(&self, event: Event) -> Result<(), QueryError> {
        if let Some(emitted) = self.emitted {
            emitted.set(true);
        }
        self.tx.send_blocking(event).map_err(|_| {
            self.reader_gone.set(true);
            QueryError::Cancelled
        })
    }

    /// Sends what is left of the current result.
    fn flush(&mut self) -> Result<(), QueryError> {
        let Some(builder) = self.builder.as_mut().filter(|b| b.rows() > 0) else {
            return Ok(());
        };
        let batch = builder.finish();
        self.first_batch_after
            .get_or_insert_with(|| self.started.elapsed());
        self.send(Event::Batch(batch))
    }
}

impl RowSink for Stream<'_> {
    fn wants_kinds(&self) -> bool {
        self.typed
    }

    fn columns(
        &mut self,
        names: Vec<String>,
        kinds: Option<Vec<ColumnKind>>,
    ) -> Result<(), QueryError> {
        self.flush()?;
        let count = names.len();
        self.builder = Some(BatchBuilder::new(count, self.batch_rows));
        self.rows = 0;
        self.send(Event::Columns(names))?;
        if let Some(kinds) = kinds.filter(|kinds| self.typed && kinds.len() == count) {
            self.send(Event::Types(kinds))?;
        }
        Ok(())
    }

    fn row(&mut self, values: &[Option<&str>]) -> Result<(), QueryError> {
        let Some(builder) = self.builder.as_mut() else {
            return Ok(());
        };
        builder.push_row(|index| values.get(index).copied().flatten());
        self.rows += 1;
        if builder.rows() >= self.batch_rows {
            let batch = builder.finish();
            self.first_batch_after
                .get_or_insert_with(|| self.started.elapsed());
            self.batch_rows = (self.batch_rows * 4).min(self.options.max_batch_rows);
            self.send(Event::Batch(batch))?;
        }
        Ok(())
    }
}

/// Counts a statement's rows, for previews.
#[derive(Default)]
struct Counter {
    columns: bool,
    rows: u64,
}

impl RowSink for Counter {
    fn wants_kinds(&self) -> bool {
        false
    }

    fn columns(&mut self, _: Vec<String>, _: Option<Vec<ColumnKind>>) -> Result<(), QueryError> {
        self.columns = true;
        Ok(())
    }

    fn row(&mut self, _: &[Option<&str>]) -> Result<(), QueryError> {
        self.rows += 1;
        Ok(())
    }
}

// The tests' fake adapter reaches these through `super::*`, as it did when
// the session ran its own thread.
#[cfg(test)]
use {crate::adapter::Canceller, std::sync::atomic::AtomicBool};

#[cfg(test)]
mod tests;
