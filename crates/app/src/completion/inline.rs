//! Native inline completions. The local menu takes precedence. GPUI drops the
//! provider task on edits, cursor movement, blur or Escape, cancelling its turn.
mod context;

use super::SharedCatalog;
use crate::acp::{self, Command, Event, Prompt};
use crate::agent_panel::AgentPanel;
use crate::connection::{Db, SessionKey};
use crate::workspace::WorkspaceView;
use agent_client_protocol::schema::v1::StopReason;
use async_channel::{Receiver, Sender};
use futures::{FutureExt as _, channel::oneshot, select_biased};
use gpui_kit::component::input::{EditorState, Rope};
use gpui_kit::{
    App, AppContext as _, BackgroundExecutor, Context, Entity, Focusable as _, Task, WeakEntity,
    Window,
};
use lsp_types::{InlineCompletionItem, InlineCompletionResponse};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone)]
pub(crate) struct InlineTarget {
    pub workspace: WeakEntity<WorkspaceView>,
    pub editor: WeakEntity<EditorState>,
}

impl InlineTarget {
    fn active(
        &self,
        rope: &Rope,
        offset: usize,
        window: &Window,
        cx: &App,
    ) -> Option<(Entity<AgentPanel>, Db)> {
        let workspace = self.workspace.upgrade()?;
        let target = workspace.read(cx).inline_agent(&self.editor, cx)?;
        let editor = self.editor.upgrade()?;
        let state = editor.read(cx);
        (state.focus_handle(cx).is_focused(window)
            && state.selected_range() == (offset..offset)
            && state.text() == rope)
            .then_some(target)
    }

    pub(super) fn complete(
        &self,
        rope: &Rope,
        offset: usize,
        catalog: SharedCatalog,
        window: &Window,
        cx: &App,
    ) -> Task<anyhow::Result<InlineCompletionResponse>> {
        let target = self.clone();
        let rope = rope.clone();
        // Defer the snapshot check until the editor has released its update lease.
        window.spawn(cx, async move |cx| {
            let empty = InlineCompletionResponse::Array(Vec::new());
            let request = cx.update(|window, cx| {
                let (panel, db) = target.active(&rope, offset, window, cx)?;
                if rope.len() > 256 * 1024 {
                    return None;
                }
                let context = context::Context::new(
                    &rope.to_string(),
                    offset,
                    db.session.dialect(),
                    &catalog.borrow(),
                )?;
                let response = panel.update(cx, |panel, cx| {
                    panel.request_inline(&db, context.prompt(), cx)
                })?;
                Some((db.session_key(), context, response))
            })?;
            let Some((key, context, response)) = request else {
                return Ok(empty);
            };
            let Ok(raw) = response.await else {
                return Ok(empty);
            };
            let Some(insert_text) = context.insertion(&raw) else {
                return Ok(empty);
            };
            let valid = cx.update(|window, cx| {
                if !target
                    .active(&rope, offset, window, cx)
                    .is_some_and(|(_, db)| key.matches(&db))
                {
                    return false;
                }
                // GPUI normally coalesces Tab with preceding typing. The
                // selection is already empty, so keep the cursor in place
                // and close that undo group before displaying the suggestion.
                target
                    .editor
                    .update(cx, |state, cx| state.unselect(window, cx))
                    .is_ok()
            })?;
            if !valid {
                return Ok(empty);
            }
            Ok(InlineCompletionResponse::Array(vec![
                InlineCompletionItem {
                    insert_text,
                    filter_text: None,
                    range: None,
                    command: None,
                    insert_text_format: None,
                },
            ]))
        })
    }
}

struct Job {
    prompt: String,
    reply: oneshot::Sender<String>,
}

/// Reuse a single, lazy ACP process for this project's current database.
/// Never put automatic prompts in the user's chat or give them an MCP server.
pub(crate) struct InlineClient {
    key: SessionKey,
    jobs: Sender<Job>,
    _worker: Task<()>,
}

impl InlineClient {
    pub fn start(db: &Db, command: String, root: PathBuf, cx: &mut Context<AgentPanel>) -> Self {
        let (jobs, incoming) = async_channel::bounded(1);
        let (commands, requests) = async_channel::bounded(1);
        let (output, events) = async_channel::bounded(32);
        let agent = cx.background_spawn(acp::run(
            command,
            root,
            requests,
            output,
            acp::Options::default(),
        ));
        let executor = cx.background_executor().clone();
        let worker = cx.background_spawn(async move {
            let _agent = agent;
            drive(incoming, commands, events, &executor).await;
        });
        Self {
            key: db.session_key(),
            jobs,
            _worker: worker,
        }
    }

    pub fn matches(&self, db: &Db) -> bool {
        self.key.matches(db) && !self.jobs.is_closed()
    }

    pub fn request(&self, prompt: String) -> Option<oneshot::Receiver<String>> {
        let (reply, response) = oneshot::channel();
        // At most one queued request, always the most recent cursor position.
        self.jobs.force_send(Job { prompt, reply }).ok()?;
        Some(response)
    }
}

async fn drive(
    jobs: Receiver<Job>,
    commands: Sender<Command>,
    events: Receiver<Event>,
    executor: &BackgroundExecutor,
) {
    let startup = executor.timer(Duration::from_secs(15)).fuse();
    futures::pin_mut!(startup);
    loop {
        select_biased! {
            _ = startup => return,
            event = events.recv().fuse() => match event {
                Ok(Event::Ready(_)) => break,
                Err(_) | Ok(Event::Failed(_)) => return,
                _ => {}
            }
        }
    }
    while let Ok(mut job) = jobs.recv().await {
        if job.reply.is_canceled() {
            continue;
        }
        let (stop, cancel) = oneshot::channel();
        let (calls, _) = async_channel::bounded(1);
        if commands
            .try_send(Command::Prompt(Prompt {
                text: job.prompt,
                cancel,
                calls,
            }))
            .is_err()
        {
            return;
        }
        let mut text = String::new();
        let mut deadline = executor.timer(Duration::from_secs(12)).fuse();
        let mut stop = Some(stop);
        loop {
            // Drain the cancelled turn before starting another. An agent that
            // never acknowledges cancellation is dropped with the worker.
            let event = if stop.is_none() {
                select_biased! {
                    _ = deadline => return,
                    event = events.recv().fuse() => event,
                }
            } else {
                select_biased! {
                    _ = deadline => return,
                    _ = job.reply.cancellation().fuse() => {
                        if let Some(stop) = stop.take() { let _ = stop.send(()); }
                        deadline = executor.timer(Duration::from_secs(2)).fuse();
                        continue;
                    }
                    event = events.recv().fuse() => event,
                }
            };
            match event {
                Ok(Event::Text(chunk)) if stop.is_some() => {
                    if text.len() + chunk.len() > 2048 {
                        return;
                    }
                    text.push_str(&chunk);
                }
                Ok(Event::Finished(reason)) => {
                    if stop.is_some() && reason == StopReason::EndTurn {
                        let _ = job.reply.send(text);
                    }
                    break;
                }
                Err(_) | Ok(Event::Failed(_) | Event::Tool(_) | Event::PermissionDenied) => return,
                _ => {}
            }
        }
        drop(stop);
    }
}

#[cfg(test)]
impl InlineClient {
    pub(crate) fn mock(
        db: &Db,
        cx: &mut Context<AgentPanel>,
    ) -> (Self, Receiver<Command>, Sender<Event>) {
        let (jobs, incoming) = async_channel::bounded(1);
        let (commands, requests) = async_channel::bounded(1);
        let (output, events) = async_channel::bounded(32);
        let executor = cx.background_executor().clone();
        let worker = cx.background_spawn(async move {
            drive(incoming, commands, events, &executor).await;
        });
        output.try_send(Event::Ready("test".into())).unwrap();
        (
            Self {
                key: db.session_key(),
                jobs,
                _worker: worker,
            },
            requests,
            output,
        )
    }
}
