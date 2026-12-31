//! The database sessions of one agent conversation: a read-only one for
//! each connection it uses, apart from the sidebar's and the tabs', so a
//! slow agent query blocks nobody and stopping it stops nothing else.

use std::cell::RefCell;
use std::ops::Deref;
use std::pin::pin;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures::FutureExt as _;
use futures::future::{BoxFuture, Either, Shared, select};
use kuery_core::session::{Access, QueryError, Session};

use crate::agent_queries::{Execution, Fault};
use crate::connection::{Db, SessionKey};

type Opening = Shared<BoxFuture<'static, Result<Session, ()>>>;

/// Clones share the same sessions.
#[derive(Clone, Default)]
pub(crate) struct AgentSessions(Rc<RefCell<Vec<Entry>>>);

/// Holds neither the connection it was opened from nor its SSH tunnel.
struct Entry {
    key: SessionKey,
    opening: Opening,
    closed: Arc<AtomicBool>,
}

impl Entry {
    fn close(self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Some(Ok(session)) = self.opening.peek() {
            session.cancel();
        }
    }
}

impl AgentSessions {
    /// The conversation's session on `db`, which starts opening the first
    /// time and again after it could not open.
    pub(super) fn on(&self, db: &Db) -> Connecting {
        let mut entries = self.0.borrow_mut();
        entries.retain(|entry| {
            !(entry.key.matches(db) && matches!(entry.opening.peek(), Some(Err(()))))
        });
        let index = entries
            .iter()
            .position(|entry| entry.key.matches(db))
            .unwrap_or_else(|| {
                // The driver's reason may name addresses, paths or credentials.
                let opening = db.session.reopen(Access::ReadOnly);
                entries.push(Entry {
                    key: db.session_key(),
                    opening: opening.map(|opened| opened.map_err(drop)).boxed().shared(),
                    closed: Arc::default(),
                });
                entries.len() - 1
            });
        Connecting {
            db: db.clone(),
            opening: entries[index].opening.clone(),
            closed: entries[index].closed.clone(),
        }
    }

    /// Closes the sessions of connections no longer in `open`, stopping what
    /// they run.
    pub(crate) fn keep(&self, open: &[Db]) {
        self.close_where(|key| !open.iter().any(|db| key.matches(db)));
    }

    /// Closes the session on `db`, stopping what it runs.
    pub(crate) fn close_on(&self, db: &Db) {
        self.close_where(|key| key.matches(db));
    }

    fn close_where(&self, close: impl Fn(&SessionKey) -> bool) {
        let closed: Vec<_> = self
            .0
            .borrow_mut()
            .extract_if(.., |entry| close(&entry.key))
            .collect();
        closed.into_iter().for_each(Entry::close);
    }

    pub(crate) fn close(&self) {
        self.keep(&[]);
    }
}

/// A session on its way, for one operation.
pub(super) struct Connecting {
    /// Keeps the SSH tunnel open while the operation needs it.
    db: Db,
    opening: Opening,
    closed: Arc<AtomicBool>,
}

impl Connecting {
    /// The session, for `execution` alone.
    pub(super) async fn ready(self, execution: &Execution) -> Result<AgentDb, Fault> {
        let Self {
            mut db,
            opening,
            closed,
        } = self;
        let opened = match select(opening, pin!(execution.stopped())).await {
            Either::Left((opened, _)) => opened,
            Either::Right(_) => return Err(QueryError::Cancelled.into()),
        };
        let opened = opened.map_err(
            |()| "Could not open a session for the agent. Check the connection in Kuery.",
        )?;
        db.session = execution.open(&opened);
        if closed.load(Ordering::SeqCst) {
            return Err("The connection was closed. List the connections again.".into());
        }
        Ok(AgentDb {
            db,
            execution: execution.clone(),
        })
    }
}

/// The connection as one operation uses it. Dropping it, at the end or
/// halfway because the chat stopped, cancels what the operation still runs
/// or has waiting, and nothing else: an operation that ended has neither.
pub(super) struct AgentDb {
    db: Db,
    execution: Execution,
}

impl AgentDb {
    /// How many rows it has received so far.
    pub(super) fn received(&self, rows: usize) {
        self.execution.received(rows);
    }
}

impl Deref for AgentDb {
    type Target = Db;

    fn deref(&self) -> &Db {
        &self.db
    }
}

impl Drop for AgentDb {
    fn drop(&mut self) {
        self.db.session.cancel();
    }
}

#[cfg(test)]
impl AgentSessions {
    pub(crate) fn len(&self) -> usize {
        self.0.borrow().len()
    }

    /// The session already open on `db`.
    pub(crate) fn opened(&self, db: &Db) -> Session {
        let entries = self.0.borrow();
        let entry = entries.iter().find(|entry| entry.key.matches(db));
        entry.unwrap().opening.peek().unwrap().clone().unwrap()
    }
}
