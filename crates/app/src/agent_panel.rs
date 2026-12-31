//! ACP chat. Only a prompt in a tools-enabled conversation has a route
//! back to this window, through the MCP request queue.

mod activity;
mod composer;
mod mentions;
mod parts;
mod providers;
mod review;
mod status;
mod wording;
use activity::Activity;
use parts::{card, heading, note, quiet_button, section_title};
pub(crate) use review::Target;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use wording::Wording;

use agent_client_protocol::schema::v1::{SessionInfo, StopReason};
use futures::channel::oneshot;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, ClipboardItem, Context, Entity, Focusable as _, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, WeakEntity, Window, div, px, relative,
};

use crate::acp::{self, Command, Event, Prompt};
use crate::agent_discovery::{self, Found};
use crate::agent_levels::{Grants, Level, Need, Rule};
use crate::agent_queries::{AgentQueries, State};
use crate::assets::AppIcon;
use crate::chrome::{self, Pressable as _};
use crate::connection::{Db, Environment, SessionKey};
use crate::mcp;
use crate::settings;
use crate::theme::{self, color};
use crate::workspace::{AgentSessions, WorkspaceView};

struct Conversation {
    command: String,
    inline: Option<crate::completion::InlineClient>,
    _task: Task<()>,
    prompts: async_channel::Sender<Command>,
    grants: Grants,
    sessions: AgentSessions,
    selectors: Vec<acp::Selector>,
    legacy: Option<acp::Selector>,
    changing: bool,
    // Only an explicit send may submit a draft after the handshake.
    first_message: Option<String>,
    history: Option<History>,
    replaying: bool,
    /// Kuery is installing this agent's adapter.
    preparing: bool,
    deadline: Option<Task<()>>,
    name: Option<String>,
    tools: bool,
    mcp_connected: bool,
}

impl Drop for Conversation {
    fn drop(&mut self) {
        // Now, as its tasks may only be dropped later or, when Kuery quits,
        // never.
        self.sessions.close();
    }
}

#[derive(Default)]
struct History {
    sessions: Vec<SessionInfo>,
    more: bool,
    loading: bool,
}

#[derive(Default)]
struct Permissions {
    overrides: Vec<(SessionKey, bool)>,
    /// Levels remembered for this project, by connection. None of them is
    /// for a production one.
    saved: BTreeMap<String, Level>,
    /// Levels of production connections, for the next chat only.
    once: Vec<(SessionKey, Level)>,
    disabled: BTreeSet<String>,
    /// The individual tools are in view.
    advanced: bool,
}

impl Permissions {
    fn allows(&self, db: &Db) -> bool {
        self.overrides
            .iter()
            .find(|(key, _)| key.matches(db))
            .map_or(db.environment != Environment::Production, |(_, on)| *on)
    }

    /// The level the next chat starts with.
    fn level(&self, db: &Db) -> Level {
        if db.environment == Environment::Production {
            let once = self.once.iter().find(|(key, _)| key.matches(db));
            once.map_or(Level::default(), |(_, level)| *level)
        } else {
            self.saved
                .get(db.name.as_str())
                .copied()
                .unwrap_or_default()
        }
    }
}

#[derive(Default)]
struct Turn {
    question: String,
    context: Vec<String>,
    /// What `context` names, to send it again. Only the last turn keeps it.
    attached: mentions::Attachments,
    reply: String,
    denied: bool,
    tools: Vec<Activity>,
    calls: u64,
    plan: Option<agent_client_protocol::schema::v1::Plan>,
    note: Option<&'static str>,
    /// The list of its many tool calls is in view after it ended.
    steps_open: bool,
}

/// What fills the panel below its header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum View {
    Review,
    Permissions,
    Settings,
    History,
    Chat,
}

enum Pending {
    Waiting {
        stop: oneshot::Sender<()>,
        _calls: Task<()>,
    },
    Stopping,
}

pub struct AgentPanel {
    inline_enabled: bool,
    root: PathBuf,
    workspace: WeakEntity<WorkspaceView>,
    queries: Entity<AgentQueries>,
    command: String,
    /// Changes to known agents and the agents added by hand, from settings.
    provider_config: std::collections::BTreeMap<String, settings::AgentConfig>,
    custom_agents: Vec<settings::CustomAgent>,
    settings: Option<providers::SettingsView>,
    /// Agents found on this computer; `None` while Kuery looks.
    agents: Option<Vec<Found>>,
    _discovery: Task<()>,
    draft: Entity<TextareaState>,
    conversation: Option<Conversation>,
    permissions: Permissions,
    attachment: Option<Task<()>>,
    context: mentions::Attachments,
    picker: mentions::Picker,
    review: Option<review::Review>,
    editing_permissions: bool,
    turns: Vec<Turn>,
    scroll: ScrollHandle,
    pending: Option<Pending>,
    error: Option<String>,
    failed: Option<status::Failed>,
}

impl AgentPanel {
    pub fn new(
        root: PathBuf,
        workspace: WeakEntity<WorkspaceView>,
        queries: Entity<AgentQueries>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&queries, |_, _, cx| cx.notify()).detach();
        let draft = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 9)
                .submit_on_enter(true)
                .placeholder("Ask about SQL…")
        });
        cx.subscribe_in(&draft, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::Change) {
                this.picker = Default::default();
            }
            if matches!(event, InputEvent::PressEnter { shift: false, .. })
                && this.review.is_none()
                && !this.complete_mention(window, cx)
            {
                this.send(window, cx);
            }
            cx.notify();
        })
        .detach();
        let discovery = Self::discover_agents(window, cx);
        // Tests must not depend on this user's agents.
        let (provider_config, custom_agents) = if cfg!(test) {
            Default::default()
        } else {
            settings::agent_providers()
        };
        let saved = if cfg!(test) {
            Default::default()
        } else {
            settings::agent_levels(&root)
        };
        Self {
            inline_enabled: settings::inline_enabled(&root),
            root,
            workspace,
            queries,
            command: settings::agent_command(),
            provider_config,
            custom_agents,
            settings: None,
            agents: None,
            _discovery: discovery,
            draft,
            conversation: None,
            permissions: Permissions {
                saved,
                ..Default::default()
            },
            attachment: None,
            context: Default::default(),
            picker: Default::default(),
            review: None,
            editing_permissions: false,
            turns: Vec::new(),
            scroll: ScrollHandle::new(),
            pending: None,
            error: None,
            failed: None,
        }
    }

    /// Looks for installed agents and, when no command is set yet, picks the
    /// first one, so connecting needs no typing.
    fn discover_agents(window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn_in(window, async move |this, cx| {
            let found = cx
                .background_spawn(async { agent_discovery::discover() })
                .await;
            let _ = this.update(cx, |this, cx| this.found_agents(found, cx));
        })
    }

    fn found_agents(&mut self, found: Vec<Found>, cx: &mut Context<Self>) {
        if let Some(command) = agent_discovery::modernize(&self.command, &found) {
            self.command = command;
        }
        self.agents = Some(found);
        if self.command.is_empty()
            && let Some(first) = self
                .available()
                .iter()
                .find_map(providers::Provider::launch)
        {
            self.command = first;
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn test_draft(&self, cx: &App) -> String {
        assert!(self.conversation.is_none());
        self.draft.read(cx).value().to_string()
    }

    pub(crate) fn add_draft(
        &mut self,
        content: Result<String, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editing_permissions = false;
        self.settings = None;
        self.error = match content {
            Err(error) => Some(error),
            Ok(text) if text.len() > 128 * 1024 => {
                Some("Context exceeds 128 KiB. Choose a smaller selection.".into())
            }
            Ok(text) => {
                self.draft.update(cx, |draft, cx| {
                    let before = draft.value();
                    let next = if before.is_empty() {
                        text
                    } else {
                        format!("{before}\n\n{text}")
                    };
                    draft.replace_all(next, window, cx);
                });
                None
            }
        };
        self.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn table_draft(
        &mut self,
        db: &Db,
        table: &kuery_core::catalog::TableRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.attachment.is_some() {
            return;
        }
        let dialect = db.session.dialect();
        let name = dialect.quote_qualified(&table.schema, &table.name);
        let connection = db.name.clone();
        let definition = db.session.definition(table.clone());
        self.error = None;
        self.attachment = Some(cx.spawn_in(window, async move |this, cx| {
            let draft = definition
                .await
                .map_err(crate::query_tab::describe_error)
                .map(|definition| {
                    let columns: Vec<_> = definition
                        .columns
                        .iter()
                        .map(|col| {
                            serde_json::json!({
                                "name":col.name, "type":col.data_type, "primary_key":col.primary_key
                            })
                        })
                        .collect();
                    format!(
                        "Generate a read-only {} query for {name} on {connection}. \
                     Return SQL without running it.\n\nColumns: {}\n\nGoal: ",
                        dialect.name,
                        serde_json::Value::Array(columns)
                    )
                });
            let _ = this.update_in(cx, |this, window, cx| {
                this.attachment = None;
                this.add_draft(draft, window, cx);
            });
        }));
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        if self.settings.is_none() {
            self.draft.update(cx, |input, cx| input.focus(window, cx));
        }
    }

    /// Whether the message box has the keyboard.
    pub(crate) fn is_typing(&self, window: &Window, cx: &App) -> bool {
        self.draft.read(cx).focus_handle(cx).is_focused(window)
    }

    pub(crate) fn is_working(&self) -> bool {
        matches!(self.pending, Some(Pending::Waiting { .. }))
    }

    fn view(&self) -> View {
        if self.review.is_some() {
            View::Review
        } else if self.editing_permissions {
            View::Permissions
        } else if self.settings.is_some() {
            View::Settings
        } else if self
            .conversation
            .as_ref()
            .is_some_and(|chat| chat.history.is_some())
        {
            View::History
        } else {
            View::Chat
        }
    }

    /// Returns to the chat. A review ends with its own buttons.
    fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.view() {
            View::Permissions => {
                self.editing_permissions = false;
                self.focus(window, cx);
                cx.notify();
            }
            View::Settings => self.close_settings(window, cx),
            View::History => self.leave(window, cx),
            View::Review | View::Chat => {}
        }
    }

    fn open_permissions(&mut self, cx: &mut Context<Self>) {
        self.settings = None;
        self.editing_permissions = true;
        cx.notify();
    }

    /// Ends the chat and leaves its messages in view.
    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.disconnect();
        self.error = None;
        self.failed = None;
        self.focus(window, cx);
        cx.notify();
    }

    fn busy(&self) -> bool {
        self.pending.is_some()
            || self.review.is_some()
            || self
                .conversation
                .as_ref()
                .is_some_and(|chat| chat.changing || chat.name.is_none())
    }

    fn connect(&mut self, tools: bool, history: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() || self.editing_permissions || self.settings.is_some() {
            return;
        }
        let command = self.command.clone();
        if command.is_empty() {
            self.error = Some("Choose an agent first.".into());
            cx.notify();
            return;
        }
        if self.conversation.is_some() {
            self.disconnect();
        }
        let grants = if tools {
            self.take_grants(cx)
        } else {
            Grants::default()
        };
        let (prompts, requests) = async_channel::bounded(1);
        let (output, events) = async_channel::bounded(128);
        let worker = cx.background_spawn(acp::run(
            command.clone(),
            self.root.clone(),
            requests,
            output,
            acp::Options {
                tools,
                history,
                disabled: self.permissions.disabled.clone(),
            },
        ));
        let task = cx.spawn_in(window, async move |this, cx| {
            // Cancelling the UI task must also drop the transport.
            let _worker = worker;
            while let Ok(event) = events.recv().await {
                if this
                    .update_in(cx, |this, window, cx| {
                        this.receive(event, window, cx);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        self.conversation = Some(Conversation {
            command,
            inline: None,
            _task: task,
            prompts,
            grants,
            sessions: Default::default(),
            selectors: Vec::new(),
            legacy: None,
            changing: false,
            first_message: None,
            history: history.then(|| History {
                loading: true,
                ..Default::default()
            }),
            replaying: false,
            preparing: false,
            deadline: Some(Self::start_deadline(window, cx)),
            name: None,
            mcp_connected: false,
            tools,
        });
        self.error = None;
        self.failed = None;
        self.focus(window, cx);
        cx.notify();
    }

    /// What a chat with tools that starts now shares, and at which level.
    fn take_grants(&mut self, cx: &App) -> Grants {
        let databases = self.databases(cx);
        let shared = databases.iter().filter(|db| self.permissions.allows(db));
        let grants = Grants::new(shared.map(|db| (db.session_key(), self.permissions.level(db))));
        // An explicit production grant applies only to this conversation.
        self.permissions.overrides.retain(|(_, on)| !on);
        self.permissions.once.clear();
        grants
    }

    fn disconnect(&mut self) {
        self.attachment = None;
        self.context = Default::default();
        self.picker = Default::default();
        self.conversation = None;
        self.pending = None;
        self.review = None;
        if let Some(turn) = self.turns.last_mut() {
            turn.stop_tools();
        }
    }

    /// Closes the chat's sessions on connections that are no longer open.
    pub(crate) fn connections_changed(&self, open: &[Db]) {
        if let Some(chat) = &self.conversation {
            chat.sessions.keep(open);
        }
    }

    /// Stops what the agent runs, as Kuery quits. Whether anything might.
    pub(crate) fn quit(&self) -> bool {
        self.connections_changed(&[]);
        self.pending.is_some()
    }

    fn receive(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat) = self.conversation.as_mut() else {
            return;
        };
        if self.scroll.max_offset().y + self.scroll.offset().y < px(24.) {
            self.scroll.scroll_to_bottom();
        }
        match event {
            Event::McpConnected(connected) => chat.mcp_connected = connected,
            Event::Preparing(preparing) => {
                chat.preparing = preparing;
                // Installing has its own, longer limit.
                chat.deadline = (!preparing).then(|| Self::start_deadline(window, cx));
            }
            Event::History(sessions, more) => {
                chat.deadline = None;
                if let Some(history) = chat.history.as_mut() {
                    history.sessions.extend(sessions);
                    history.more = more;
                    history.loading = false;
                }
            }
            Event::Selectors(selectors) => {
                chat.selectors = selectors;
            }
            Event::Configured(result) => {
                chat.changing = false;
                match result {
                    Ok(settings) => chat.selectors = settings,
                    Err(message) => self.error = Some(message),
                }
            }
            Event::LegacyMode(mode) => chat.legacy = Some(mode),
            Event::ModeChanged(mode) => {
                if let Some(selector) = &mut chat.legacy {
                    selector.current = mode.0.to_string().into();
                }
            }
            Event::LegacyConfigured(result) => {
                chat.changing = false;
                match result {
                    Ok(mode) => {
                        if let Some(selector) = &mut chat.legacy {
                            selector.current = mode.0.to_string().into();
                        }
                    }
                    Err(message) => self.error = Some(message),
                }
            }
            Event::Tool(_) | Event::Plan(_) if !chat.replaying && self.pending.is_none() => {}
            Event::Tool(call) => {
                if self.turns.is_empty() {
                    self.turns.push(Turn::default());
                }
                self.turns.last_mut().unwrap().update_tool(*call);
            }
            Event::Plan(plan) => {
                if self.turns.is_empty() {
                    self.turns.push(Turn::default());
                }
                self.turns.last_mut().unwrap().plan = Some(plan);
            }
            Event::UserText(text) if chat.replaying => {
                if self.turns.last().is_none_or(|turn| {
                    !turn.reply.is_empty() || !turn.tools.is_empty() || turn.plan.is_some()
                }) {
                    self.turns.push(Turn::default());
                }
                self.turns.last_mut().unwrap().question.push_str(&text);
            }
            Event::UserText(_) => {}
            Event::Text(text) if chat.replaying => {
                if self.turns.is_empty() {
                    self.turns.push(Turn::default());
                }
                self.turns.last_mut().unwrap().reply.push_str(&text);
            }
            Event::Ready(name) => {
                chat.deadline = None;
                chat.name = Some(name);
                // The agent that connected becomes the one to prefill.
                // Tests never touch the user's settings file.
                if !cfg!(test)
                    && !chat.command.is_empty()
                    && chat.command != settings::agent_command()
                    && let Err(error) = settings::set_agent_command(&chat.command)
                {
                    eprintln!("kuery: could not remember the agent command: {error}");
                }
                if !chat.replaying {
                    self.turns.clear();
                }
                chat.replaying = false;
                self.scroll.scroll_to_bottom();
                if let Some(message) = chat.first_message.take()
                    && self.draft.read(cx).value().trim() == message
                {
                    self.send(window, cx);
                }
            }
            Event::Failed(failure) => self.fail(failure, window, cx),
            _ if self.pending.is_none() => {}
            Event::Text(chunk) => self.turns.last_mut().unwrap().reply.push_str(&chunk),
            Event::PermissionDenied => self.turns.last_mut().unwrap().denied = true,
            Event::Finished(reason) => {
                self.pending = None;
                let turn = self.turns.last_mut().expect("active prompt");
                turn.stop_tools();
                turn.note = match reason {
                    StopReason::EndTurn if turn.reply.is_empty() => Some("No text returned."),
                    StopReason::EndTurn => None,
                    StopReason::Cancelled => Some("Cancelled."),
                    StopReason::Refusal => Some("The agent declined this request."),
                    _ => Some("The agent stopped before finishing."),
                };
            }
        }
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.draft.read(cx).value().trim().to_string();
        if self.busy()
            || self.editing_permissions
            || self.settings.is_some()
            || self.attachment.is_some()
            || (text.is_empty() && self.context.is_empty())
        {
            return;
        }
        let Some(chat) = &self.conversation else {
            self.connect(false, false, window, cx);
            if let Some(chat) = &mut self.conversation {
                chat.first_message = Some(text);
            }
            return;
        };
        let prompt = match self
            .context
            .prompt(&text, &self.workspace, &chat.grants, cx)
        {
            Ok(prompt) => prompt,
            Err(message) => {
                self.error = Some(message);
                cx.notify();
                return;
            }
        };
        if self.deliver(prompt, window, cx) {
            let attached = std::mem::take(&mut self.context);
            self.start_turn(text, attached);
            self.picker = Default::default();
            self.draft
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.focus(window, cx);
        }
    }

    /// Whether the last message can be sent again to the agent that got it.
    fn can_retry(&self) -> bool {
        self.conversation.is_some()
            && !self.busy()
            && self
                .turns
                .last()
                .is_some_and(|turn| !turn.question.is_empty() || !turn.context.is_empty())
    }

    /// Sends the last message again, as a new turn: the agent remembers the
    /// first attempt, and what that one ran stays in view. The draft stays.
    fn retry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_retry() {
            return;
        }
        let (Some(chat), Some(turn)) = (&self.conversation, self.turns.last()) else {
            return;
        };
        let Ok(prompt) = turn
            .attached
            .prompt(&turn.question, &self.workspace, &chat.grants, cx)
        else {
            self.error = Some(
                "The context of this message changed or is no longer shared. Attach it again in a new message."
                    .into(),
            );
            cx.notify();
            return;
        };
        if self.deliver(prompt, window, cx)
            && let Some(turn) = self.turns.last_mut()
        {
            let question = turn.question.clone();
            let attached = std::mem::take(&mut turn.attached);
            self.start_turn(question, attached);
            self.focus(window, cx);
        }
    }

    fn start_turn(&mut self, question: String, attached: mentions::Attachments) {
        if let Some(turn) = self.turns.last_mut() {
            turn.attached = Default::default();
        }
        self.turns.push(Turn {
            question,
            context: attached.labels(),
            attached,
            ..Default::default()
        });
        self.scroll.scroll_to_bottom();
    }

    /// Gives `prompt` to the agent and answers its tool calls, each one under
    /// the permissions of that moment. Whether it was sent.
    fn deliver(&mut self, prompt: String, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let agent: SharedString = match self.agent_name() {
            name if name == "The agent" => "Agent".into(),
            name => name.into(),
        };
        let Some(chat) = &self.conversation else {
            return false;
        };
        let (stop, cancel) = oneshot::channel();
        let (calls, incoming) = async_channel::bounded::<mcp::Call>(4);
        let sent = chat
            .prompts
            .try_send(Command::Prompt(Prompt {
                text: prompt,
                cancel,
                calls,
            }))
            .is_ok();
        if !sent {
            self.error = Some("Could not send the message. Reconnect the agent.".into());
        } else {
            let workspace = self.workspace.clone();
            let grants = chat.grants.clone();
            let sessions = chat.sessions.clone();
            let task = cx.spawn_in(window, async move |panel, cx| {
                while let Ok(mcp::Call {
                    operation,
                    tool,
                    mut reply,
                }) = incoming.recv().await
                {
                    if reply.is_canceled() {
                        continue;
                    }
                    let call = tool.and_then(|name| {
                        panel
                            .update(cx, |panel, cx| {
                                let workspace = panel.workspace.upgrade()?;
                                let tab = operation
                                    .tab()
                                    .and_then(|tab| workspace.read(cx).agent_tab_title(tab, cx));
                                let turn = panel.turns.last_mut()?;
                                let call = turn.start_call(name, &operation, tab.as_deref());
                                cx.notify();
                                Some(call)
                            })
                            .ok()
                            .flatten()
                    });
                    let Ok((job, query)) = workspace.update_in(cx, |workspace, window, cx| {
                        workspace.agent_call(operation, &agent, &grants, &sessions, window, cx)
                    }) else {
                        break;
                    };
                    if let Some(call) = call {
                        let _ = panel.update(cx, |panel, cx| {
                            let turn = panel.turns.last_mut();
                            if let Some(call) = turn.and_then(|turn| turn.call_mut(call)) {
                                call.query = query;
                                cx.notify();
                            }
                        });
                    }
                    // Dropping this task, or a request the agent cancels, stops
                    // outstanding approvals and reads, on the server too.
                    if let futures::future::Either::Left((answer, _)) =
                        futures::future::select(job, reply.cancellation()).await
                    {
                        if let Some(call) = call {
                            let _ = panel.update(cx, |panel, cx| {
                                if let Some(call) =
                                    panel.turns.last_mut().and_then(|turn| turn.call_mut(call))
                                {
                                    let query =
                                        call.query.and_then(|id| panel.queries.read(cx).get(id));
                                    let cancelled = query
                                        .is_some_and(|query| query.state() == State::Cancelled);
                                    call.finish(&answer, cancelled);
                                    cx.notify();
                                }
                            });
                        }
                        let _ = reply.send(answer);
                    }
                }
            });
            self.pending = Some(Pending::Waiting { stop, _calls: task });
            self.error = None;
        }
        cx.notify();
        sent
    }

    fn attach_sql(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sql = self
            .workspace
            .upgrade()
            .and_then(|workspace| workspace.read(cx).agent_sql(cx));
        if let Some((dialect, sql)) = sql.filter(|(_, sql)| !sql.trim().is_empty()) {
            self.draft.update(cx, |input, cx| {
                let draft = input.value();
                let text = format!("{draft}\n\n{dialect}\n```sql\n{sql}\n```");
                input.replace_all(text, window, cx);
                input.focus(window, cx);
            });
            self.error = None;
        } else {
            self.error = Some("Open a query or File SQL tab with SQL to attach.".into());
        }
        cx.notify();
    }

    fn transcript(&self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("agent-transcript")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .p_3()
            .gap_5()
            .when(self.turns.is_empty() && self.failed.is_none(), |col| {
                col.child(self.empty_view(cx))
            })
            .children(self.turns.iter().enumerate().map(|(index, turn)| {
                let last = index + 1 == self.turns.len();
                v_flex()
                    .flex_shrink_0()
                    .gap_2()
                    .when(
                        !turn.question.is_empty() || !turn.context.is_empty(),
                        |col| col.child(self.question(index, turn, cx)),
                    )
                    .when(turn.plan.is_some() || !turn.tools.is_empty(), |col| {
                        let running = last && self.pending.is_some();
                        col.child(turn.activity(index, running, &self.queries, cx))
                    })
                    .when(!turn.reply.is_empty(), |column| {
                        column.child(
                            self.markdown(index, turn.reply.clone(), cx)
                                .selectable(true)
                                .image_source(|_| {
                                    gpui_kit::ImageSource::Custom(std::sync::Arc::new(|_, _| None))
                                })
                                .on_link_click(|url, _, _, cx| {
                                    if url.starts_with("https://") || url.starts_with("http://") {
                                        cx.open_url(url);
                                    }
                                }),
                        )
                    })
                    .when(turn.denied, |column| {
                        column.child(
                            div()
                                .text_size(px(12.))
                                .text_color(color(theme::AMBER))
                                .child("Tool permission declined by Kuery."),
                        )
                    })
                    .children(turn.note.map(note))
                    .children(self.reply_actions(index, turn, cx))
            }))
            .children(
                self.pending
                    .as_ref()
                    .map(|pending| self.working_line(pending, cx)),
            )
            .children(
                self.failed
                    .as_ref()
                    .map(|failed| self.failure_view(failed, cx)),
            )
    }

    /// The person's message, the only thing in the chat with a fill.
    fn question(&self, index: usize, turn: &Turn, cx: &Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_1()
            .rounded(px(8.))
            .bg(color(theme::ACTIVE))
            .pl_3()
            .pr_1()
            .py_1()
            .when(!turn.context.is_empty(), |col| {
                col.child(
                    h_flex()
                        .gap_1()
                        .pt_1()
                        .flex_wrap()
                        .children(turn.context.iter().map(|label| {
                            div()
                                .rounded_md()
                                .bg(color(theme::GROUND))
                                .px_1()
                                .text_size(px(12.))
                                .text_color(color(theme::TEXT_SECONDARY))
                                .child(label.clone())
                        })),
                )
            })
            .when(!turn.question.is_empty(), |col| {
                col.child(
                    h_flex()
                        .items_start()
                        .gap_1()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .py(px(3.))
                                .child(turn.question.clone()),
                        )
                        .child(
                            quiet_button(("copy-message", index), IconName::Copy, "Copy message")
                                .debug_selector(move || format!("copy-message-{index}"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(turn) = this.turns.get(index) {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            turn.question.clone(),
                                        ));
                                    }
                                })),
                        ),
                )
            })
    }

    /// What can be done with an answer, below it, once it is complete.
    fn reply_actions(
        &self,
        index: usize,
        turn: &Turn,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        let last = index + 1 == self.turns.len();
        let copy = !turn.reply.is_empty() && !(last && self.pending.is_some());
        let retry = last && self.can_retry();
        (copy || retry).then(|| {
            h_flex()
                .gap_1()
                .when(copy, |row| {
                    row.child(
                        quiet_button(("copy-reply", index), IconName::Copy, "Copy reply").on_click(
                            cx.listener(move |this, _, _, cx| {
                                if let Some(turn) = this.turns.get(index) {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        turn.reply.clone(),
                                    ));
                                }
                            }),
                        ),
                    )
                })
                .when(retry, |row| {
                    row.child(
                        quiet_button("retry-message", AppIcon::Reload, "Try again")
                            .debug_selector(|| "retry-message".into())
                            .on_click(cx.listener(|this, _, window, cx| this.retry(window, cx))),
                    )
                })
        })
    }

    /// That the agent works, and the way to the tab it works in.
    fn working_line(&self, pending: &Pending, cx: &Context<Self>) -> impl IntoElement {
        let tab = self
            .workspace
            .upgrade()
            .and_then(|workspace| workspace.read(cx).agent_works_in(cx));
        let status = h_flex()
            .flex_shrink_0()
            .gap_2()
            .text_color(color(theme::TEXT_SECONDARY))
            .child(chrome::dot(theme::ACCENT));
        match (pending, tab) {
            (Pending::Stopping, _) => status.child("Stopping…").into_any_element(),
            (_, None) => status.child("Responding…").into_any_element(),
            (_, Some(title)) => status
                .id("agent-tab")
                .pressable(title.clone())
                .cursor_pointer()
                .hover(|line| line.text_color(color(theme::TEXT)))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(format!("Working in “{title}”…")),
                )
                .on_click(cx.listener(|panel, _, window, cx| {
                    let _ = panel.workspace.update(cx, |workspace, cx| {
                        workspace.show_agent_tab(window, cx);
                    });
                }))
                .into_any_element(),
        }
    }

    /// What went wrong, in view whatever the scroll position.
    fn error_notice(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let error = self.error.clone()?;
        Some(
            h_flex()
                .flex_shrink_0()
                .items_start()
                .gap_2()
                .mx_2()
                .mt_2()
                .pl_2()
                .pr_1()
                .py_1()
                .rounded(px(8.))
                .border_1()
                .border_color(color(theme::CONTROL_BORDER))
                .bg(color(theme::CONTROL))
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .size(px(14.))
                        .mt(px(5.))
                        .flex_shrink_0()
                        .text_color(color(theme::AMBER)),
                )
                .child(
                    div()
                        .id("agent-error")
                        .flex_1()
                        .min_w_0()
                        .max_h(px(120.))
                        .overflow_y_scroll()
                        .py(px(3.))
                        .child(error),
                )
                .child(
                    quiet_button("dismiss-error", IconName::Close, "Dismiss").on_click(
                        cx.listener(|this, _, _, cx| {
                            this.error = None;
                            cx.notify();
                        }),
                    ),
                ),
        )
    }

    fn databases(&self, cx: &App) -> Vec<Db> {
        self.workspace
            .upgrade()
            .map(|workspace| workspace.read(cx).agent_databases(cx))
            .unwrap_or_default()
    }

    fn inline_permissions(&self) -> bool {
        [
            "read_editor",
            "list_schemas",
            "list_tables",
            "describe_table",
        ]
        .iter()
        .all(|name| !self.permissions.disabled.contains(*name))
    }

    pub(crate) fn allows_inline(&self, db: &Db) -> bool {
        self.inline_enabled
            && self.inline_permissions()
            && self.conversation.as_ref().is_some_and(|chat| {
                chat.tools
                    && chat.name.is_some()
                    // It sends SQL from the editor.
                    && chat
                        .grants
                        .level(db)
                        .is_some_and(|level| level.rule(Need::Shown) != Rule::Refuse)
            })
    }

    pub(crate) fn request_inline(
        &mut self,
        db: &Db,
        prompt: String,
        cx: &mut Context<Self>,
    ) -> Option<oneshot::Receiver<String>> {
        if !self.allows_inline(db) {
            return None;
        }
        let chat = self.conversation.as_mut()?;
        if chat
            .inline
            .as_ref()
            .is_none_or(|client| !client.matches(db))
        {
            chat.inline = Some(crate::completion::InlineClient::start(
                db,
                chat.command.clone(),
                self.root.clone(),
                cx,
            ));
        }
        chat.inline.as_ref()?.request(prompt)
    }

    fn inline_switch(&self, cx: &Context<Self>) -> impl IntoElement {
        let available = self.inline_permissions();
        Checkbox::new("inline-sql")
            .label("AI SQL completions for this project")
            .checked(self.inline_enabled && available)
            .disabled(!available)
            .on_click(cx.listener(|this, on: &bool, _, cx| {
                this.set_inline(*on, cx);
            }))
    }

    fn set_inline(&mut self, on: bool, cx: &mut Context<Self>) {
        match settings::set_inline_enabled(&self.root, on) {
            Ok(()) => {
                self.inline_enabled = on;
                self.error = None;
                if !on && let Some(chat) = &mut self.conversation {
                    chat.inline = None;
                }
            }
            Err(err) => {
                self.error = Some(format!("Could not save AI completion preference: {err}"))
            }
        }
        cx.notify();
    }

    /// The level of a connection now: the chat's if it shares it, or what
    /// the next one starts with.
    fn level(&self, db: &Db) -> Level {
        self.conversation
            .as_ref()
            .and_then(|chat| chat.grants.level(db))
            .unwrap_or_else(|| self.permissions.level(db))
    }

    /// Applies at once, without reconnecting: what the new level does not
    /// allow stops, whether it runs or waits for a yes.
    fn set_level(&mut self, db: &Db, level: Level, cx: &mut Context<Self>) {
        self.error = None;
        let shared = self
            .conversation
            .as_ref()
            .is_some_and(|chat| chat.grants.shares(db));
        if db.environment != Environment::Production {
            self.permissions.saved.insert(db.name.to_string(), level);
            // Tests never touch the user's settings file.
            if !cfg!(test)
                && let Err(error) = settings::set_agent_level(&self.root, &db.name, level)
            {
                self.error = Some(format!("Could not save the level: {error}"));
            }
        } else if !shared {
            self.permissions.once.retain(|(key, _)| !key.matches(db));
            self.permissions.once.push((db.session_key(), level));
        }
        if let Some(chat) = self.conversation.as_ref().filter(|_| shared) {
            chat.grants.set(db, level);
            self.grants_changed(db, cx);
        }
        cx.notify();
    }

    /// Shares a connection or stops sharing it: at once with a chat that has
    /// tools, or with the next one. Production is only ever shared with one.
    fn set_shared(&mut self, db: &Db, on: bool, cx: &mut Context<Self>) {
        let databases = self.databases(cx);
        self.permissions
            .overrides
            .retain(|(key, _)| !key.matches(db) && databases.iter().any(|open| key.matches(open)));
        let level = self.permissions.level(db);
        match self.conversation.as_ref().filter(|chat| chat.tools) {
            Some(chat) if on => chat.grants.share(db, level),
            Some(chat) => {
                chat.grants.unshare(db);
                self.permissions.overrides.push((db.session_key(), false));
                self.grants_changed(db, cx);
            }
            None => self.permissions.overrides.push((db.session_key(), on)),
        }
        cx.notify();
    }

    /// Stops what the chat may no longer do on `db`.
    fn grants_changed(&mut self, db: &Db, cx: &mut Context<Self>) {
        if let Some(chat) = self.conversation.as_mut() {
            let grants = chat.grants.clone();
            let level = grants.level(db);
            if level.is_none_or(|level| level.rule(Need::Shown) == Rule::Refuse) {
                chat.inline = None;
                let agent = self
                    .review
                    .as_ref()
                    .and_then(|review| review.agent.as_ref());
                if agent.is_some_and(|key| key.matches(db)) {
                    self.review = None;
                }
            }
            self.queries
                .update(cx, |queries, cx| queries.enforce(&grants, cx));
            if level.is_none()
                && let Some(chat) = &self.conversation
            {
                chat.sessions.close_on(db);
            }
        }
    }

    fn permission_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let databases = self.databases(cx);
        let connected = self.conversation.as_ref().filter(|chat| chat.tools);
        let connections = databases.iter().enumerate().map(|(i, db)| {
            let shared = match connected {
                Some(chat) => chat.grants.shares(db),
                None => self.permissions.allows(db),
            };
            let share = Checkbox::new(("agent-db", i))
                .label(format!("{} · {}", db.name, db.environment.short_label()))
                .checked(shared)
                .on_click(cx.listener({
                    let db = db.clone();
                    move |this, checked: &bool, _, cx| this.set_shared(&db, *checked, cx)
                }));
            v_flex()
                .px_3()
                .py_2()
                .gap_1()
                .when(i > 0, |row| {
                    row.border_t_1().border_color(color(theme::HAIRLINE))
                })
                .child(
                    h_flex()
                        .min_h(px(24.))
                        .gap_2()
                        .justify_between()
                        .child(div().min_w_0().child(share))
                        .when(shared, |row| row.child(self.level_picker(i, db, cx))),
                )
                .when(shared, |row| {
                    row.child(note(self.level(db).explanation()).pl_6())
                })
        });
        let tools = mcp::tools().into_iter().enumerate().map(|(i, tool)| {
            let name = tool.name.to_string();
            let blocked =
                name == "propose_edit" && self.permissions.disabled.contains("read_editor");
            Checkbox::new(("agent-tool", i))
                .label(name.clone())
                .disabled(blocked || connected.is_some())
                .checked(!blocked && !self.permissions.disabled.contains(&name))
                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                    if *checked {
                        this.permissions.disabled.remove(&name);
                    } else {
                        this.permissions.disabled.insert(name.clone());
                    }
                    cx.notify();
                }))
        });
        v_flex()
            .id("agent-access-list")
            .overflow_y_scroll()
            .min_h_0()
            .flex_1()
            .p_3()
            .gap_5()
            .child(
                v_flex()
                    .gap_2()
                    .child(section_title("Open SQL connections", None))
                    .map(|col| {
                        if databases.is_empty() {
                            col.child("No open SQL connections.")
                        } else {
                            col.child(card().children(connections))
                        }
                    })
                    .child(note(if connected.is_some() {
                        "Changes apply to this chat at once. Production is shared for this chat only."
                    } else {
                        "Production is shared for one chat, and so is its level. Other levels are remembered for this project."
                    }))
                    .child(note(
                        "Levels cover only Kuery's tools. The agent runs with your system permissions and could reach a database by itself. A read-only database user is the strong guarantee.",
                    )),
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(section_title("Completions", None))
                    .child(self.inline_switch(cx))
                    .child(note(
                        "After a pause, sends SQL context and schema names to a separate agent session on shared connections, except those at Structure only. Requires read_editor, list_schemas, list_tables and describe_table. May incur usage charges.",
                    )),
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        h_flex().child(
                            Button::new("agent-advanced")
                                .ghost()
                                .small()
                                .icon(if self.permissions.advanced {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .label("Advanced: individual tools")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.permissions.advanced = !this.permissions.advanced;
                                    cx.notify();
                                })),
                        ),
                    )
                    .when(self.permissions.advanced, |list| {
                        list.when(connected.is_some(), |list| {
                            list.child(note("Reconnect the agent to change tools."))
                        })
                        .child(note(
                            "A tool that is off stays off at every level. Editor and result access includes File SQL. Proposing edits requires read_editor.",
                        ))
                        .children(tools)
                    }),
            )
    }

    fn session_list(&self, history: &History, cx: &mut Context<Self>) -> impl IntoElement {
        let sessions = history.sessions.iter().enumerate().map(|(i, session)| {
            let id = session.session_id.clone();
            let title = session
                .title
                .clone()
                .unwrap_or_else(|| format!("Session {}", i + 1));
            v_flex()
                .id(("resume-session", i))
                .pressable(title.clone())
                .gap_1()
                .p_2()
                .flex_shrink_0()
                .rounded_md()
                .cursor_pointer()
                .hover(|row| row.bg(color(theme::HAIRLINE)))
                .child(div().truncate().child(title))
                .when_some(session.updated_at.clone(), |row, date| {
                    row.child(note(parts::session_date(&date)))
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    let Some(chat) = &mut this.conversation else {
                        return;
                    };
                    if chat.history.as_ref().is_none_or(|history| history.loading) {
                        return;
                    }
                    if chat.prompts.try_send(Command::Resume(id.clone())).is_ok() {
                        chat.history = None;
                        chat.replaying = true;
                        this.turns.clear();
                        this.focus(window, cx);
                        cx.notify();
                    }
                }))
        });
        let more = Button::new("more-sessions")
            .small()
            .label("Load more")
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(chat) = &mut this.conversation
                    && let Some(history) = &mut chat.history
                    && chat.prompts.try_send(Command::More).is_ok()
                {
                    history.loading = true;
                    cx.notify();
                }
            }));
        v_flex().id("agent-history").overflow_y_scroll().min_h_0().flex_1().p_3().gap_2()
            .child(note(
                "Choose a session stored by the agent. Kuery restores the messages the agent returns."))
            .when(!history.loading && history.sessions.is_empty(), |list| {
                list.child("No conversations found for this project.")
            })
            .children(sessions)
            .when(history.loading, |list| list.child("Loading conversations…"))
            .when(history.more && !history.loading, |list| list.child(more))
    }
}

impl Render for AgentPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let column = v_flex()
            .h_full()
            .w(px(380.))
            .max_w(relative(0.45))
            .flex_shrink_0()
            .border_l_1()
            .border_color(color(theme::HAIRLINE))
            .bg(color(theme::SIDEBAR))
            .child(self.header(cx));
        let view = self.view();
        if view == View::Chat {
            return column
                .child(self.transcript(cx))
                .children(self.error_notice(cx))
                .child(self.composer(cx));
        }
        let history = self
            .conversation
            .as_ref()
            .and_then(|chat| chat.history.as_ref());
        let column = column.children(self.error_notice(cx));
        match (view, &self.review, &self.settings, history) {
            (View::Review, Some(review), _, _) => column.child(self.review_view(review, cx)),
            (View::Settings, _, Some(settings), _) => {
                column.child(self.settings_view(settings, cx))
            }
            (View::History, _, _, Some(history)) => column.child(self.session_list(history, cx)),
            _ => column.child(self.permission_list(cx)),
        }
    }
}

#[cfg(test)]
pub(crate) fn check_draft(
    panel: &Entity<AgentPanel>,
    window: gpui_kit::AnyWindowHandle,
    cx: &mut gpui::TestAppContext,
) {
    // Found agents prefill an empty command and never replace a typed one.
    cx.run_until_parked();
    cx.update_window(window, |_, _, cx| {
        panel.update(cx, |panel, cx| {
            assert_eq!(panel.agents, Some(Vec::new()));
            let found = vec![
                Found {
                    name: "OpenCode",
                    command: "opencode acp".into(),
                },
                Found {
                    name: "Codex",
                    command: "codex-acp".into(),
                },
            ];
            panel.command.clear();
            panel.found_agents(found.clone(), cx);
            assert_eq!(panel.command, "codex-acp", "the first known agent found");
            panel.command = "opencode acp".into();
            panel.found_agents(found, cx);
            assert_eq!(panel.command, "opencode acp");
            let names: Vec<_> = panel.available().into_iter().map(|p| p.name).collect();
            assert_eq!(names, ["Codex", "OpenCode"]);
        })
    })
    .unwrap();
    let (prompts, requests) = async_channel::bounded(1);
    panel.update(cx, |panel, cx| {
        panel.editing_permissions = true;
        cx.notify();
    });
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        panel.update(cx, |panel, cx| {
            panel.editing_permissions = false;
            assert!(panel.conversation.is_none());
            let mut db = panel.databases(cx).remove(0);
            assert!(panel.permissions.allows(&db));
            db.environment = Environment::Production;
            assert!(!panel.permissions.allows(&db));
            panel.permissions.overrides.push((db.session_key(), true));
            assert!(panel.permissions.allows(&db));
            panel.mock_tools(&db, prompts);
            panel.conversation.as_mut().unwrap().replaying = true;
            panel.receive(Event::UserText("Which ".into()), window, cx);
            panel.receive(Event::UserText("rows?".into()), window, cx);
            panel.receive(Event::Text("Two.".into()), window, cx);
            panel.receive(Event::Ready("test".into()), window, cx);
            assert_eq!(panel.turns[0].question, "Which rows?");
            assert_eq!(panel.turns[0].reply, "Two.");
            panel.turns.clear();
            panel.draft.update(cx, |draft, cx| {
                draft.set_value("@editor", window, cx);
                draft.set_selected_range(7..7, cx);
            });
            assert!(panel.complete_mention(window, cx));
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        panel.update(cx, |panel, cx| {
            assert!(panel.draft.read(cx).value().is_empty());
            assert_eq!(panel.context.labels(), ["@editor"]);
            panel.toggle_preview(0, window, cx);
            assert!(requests.is_empty());
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        panel.update(cx, |panel, cx| {
            panel.remove_chip(0, window, cx);
            assert!(panel.context.is_empty());
        });
    })
    .unwrap();
    cx.update_window(window, |_, window, cx| {
        panel.update(cx, |panel, cx| {
            let chat = panel.conversation.take();
            let db = panel.databases(cx).remove(0);
            panel.mock_tools(&db, async_channel::bounded(1).0);
            status::check_failure(panel, window, cx);
            panel.conversation = chat;
        });
    })
    .unwrap();
    status::check_states(panel, window, cx);
    let label = panel.read_with(cx, |panel, cx| {
        let ws = panel.workspace.upgrade().unwrap();
        let target = ws.read(cx).agent_target(cx).unwrap();
        format!("SQL · {}", target.title)
    });
    cx.run_until_parked();
    cx.simulate_keystrokes(window, "@ t a b escape");
    panel.read_with(cx, |panel, cx| {
        assert_eq!(panel.draft.read(cx).value().as_ref(), "@tab");
        assert!(panel.context.is_empty());
    });
    cx.simulate_keystrokes(window, "backspace backspace backspace down enter");
    cx.update_window(window, |_, window, cx| {
        panel.update(cx, |panel, cx| {
            assert!(requests.is_empty());
            assert_eq!(panel.context.labels(), [label.as_str()]);
            assert!(panel.draft.read(cx).value().is_empty());
            panel
                .draft
                .update(cx, |draft, cx| draft.set_value("Explain", window, cx));
            panel.attach_sql(window, cx);
            assert!(requests.is_empty());
            assert!(panel.turns.is_empty());
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_keystrokes(window, "enter");
    let Command::Prompt(prompt) = requests.try_recv().unwrap() else {
        panic!()
    };
    assert!(
        prompt
            .text
            .starts_with("Explain\n\nSQLite\n```sql\nselect 2;\n\n```")
    );
    assert!(prompt.text.contains(&label));
    assert!(prompt.text.contains(r#""sql": "select 2;\n""#));
    assert!(!prompt.text.contains("@editor"));
    panel.read_with(cx, |panel, _| {
        assert!(panel.context.is_empty());
        assert_eq!(panel.turns[0].context, [label.as_str()]);
        assert!(!panel.turns[0].question.contains("json"));
    });
    let (reply, mut response) = oneshot::channel();
    prompt
        .calls
        .try_send(mcp::Call {
            operation: mcp::Operation::ReadEditor {},
            tool: Some("read_editor".into()),
            reply,
        })
        .unwrap();
    cx.run_until_parked();
    let answer = response.try_recv().unwrap().unwrap().unwrap();
    assert_eq!(answer["sql"], "select 2;\n");
    cx.update_window(window, |_, window, cx| {
        panel.update(cx, |panel, cx| {
            assert_eq!(
                panel.turns[0].tools[0].label(),
                "Read the SQL in your editor"
            );
            assert_eq!(panel.turns[0].tools[0].status, "Done");
            assert!(panel.draft.read(cx).value().is_empty());
            panel.receive(Event::Text("One ".into()), window, cx);
            panel.receive(Event::Text("row.".into()), window, cx);
            panel.receive(Event::Finished(StopReason::EndTurn), window, cx);
            assert_eq!(panel.turns[0].reply, "One row.");
            panel.turns[0].reply.push_str("\n\n```sql\nSELECT 2;\n```");
            assert!(panel.pending.is_none());
            cx.notify();
        })
    })
    .unwrap();
    cx.run_until_parked();
    check_copy_message(panel, window, cx);
    check_retry(panel, &requests, &prompt.text, window, cx);
}

#[cfg(test)]
fn check_copy_message(
    panel: &Entity<AgentPanel>,
    window: gpui_kit::AnyWindowHandle,
    cx: &mut gpui::TestAppContext,
) {
    let question = panel.update(cx, |panel, cx| {
        // The message may be above the visible part of the chat.
        panel.scroll.set_offset(Default::default());
        cx.notify();
        panel.turns[0].question.clone()
    });
    cx.run_until_parked();
    let mut visual = gpui::VisualTestContext::from_window(window, cx);
    let copy = visual.debug_bounds("copy-message-0").unwrap().center();
    visual.simulate_click(copy, Default::default());
    let copied = visual.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied, Some(question));
}

#[cfg(test)]
fn check_retry(
    panel: &Entity<AgentPanel>,
    requests: &async_channel::Receiver<Command>,
    sent: &str,
    window: gpui_kit::AnyWindowHandle,
    cx: &mut gpui::TestAppContext,
) {
    cx.update_window(window, |_, window, cx| {
        panel.update(cx, |panel, cx| {
            panel
                .draft
                .update(cx, |draft, cx| draft.set_value("Later", window, cx));
            // It is below the reply.
            panel.scroll.scroll_to_bottom();
            cx.notify();
        })
    })
    .unwrap();
    cx.run_until_parked();
    let mut visual = gpui::VisualTestContext::from_window(window, cx);
    let retry = visual.debug_bounds("retry-message").unwrap().center();
    visual.simulate_click(retry, Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("retry-message").is_none());
    let Ok(Command::Prompt(again)) = requests.try_recv() else {
        panic!("the message was not sent again")
    };
    assert_eq!(again.text, sent, "with the same context");
    cx.update_window(window, |_, window, cx| {
        panel.update(cx, |panel, cx| {
            assert_eq!(panel.turns.len(), 2);
            assert!(panel.turns[0].reply.starts_with("One row."));
            assert!(panel.turns[0].attached.is_empty());
            assert_eq!(panel.turns[1].question, panel.turns[0].question);
            assert_eq!(panel.turns[1].context, panel.turns[0].context);
            assert!(panel.turns[1].reply.is_empty());
            assert_eq!(panel.draft.read(cx).value().as_ref(), "Later");

            // Not while the agent responds.
            panel.retry(window, cx);
            assert!(requests.is_empty());
            panel.receive(Event::Finished(StopReason::Cancelled), window, cx);
            assert!(panel.can_retry());
            panel
                .draft
                .update(cx, |draft, cx| draft.set_value("", window, cx));
            cx.notify();
        })
    })
    .unwrap();
    cx.run_until_parked();
}

#[cfg(test)]
impl AgentPanel {
    pub(crate) fn mock_tools(&mut self, db: &Db, prompts: async_channel::Sender<Command>) {
        self.conversation = Some(Conversation {
            command: String::new(),
            inline: None,
            _task: Task::ready(()),
            prompts,
            grants: Grants::new([(db.session_key(), Level::default())]),
            sessions: Default::default(),
            selectors: Vec::new(),
            legacy: None,
            changing: false,
            first_message: None,
            history: None,
            replaying: false,
            preparing: false,
            deadline: None,
            name: Some("test".into()),
            tools: true,
            mcp_connected: true,
        });
    }

    pub(crate) fn test_sessions(&self) -> AgentSessions {
        self.conversation.as_ref().unwrap().sessions.clone()
    }

    /// Ends the turn of [`Self::test_turn`] and sends its message again.
    pub(crate) fn test_retry(
        &mut self,
        requests: &async_channel::Receiver<Command>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> async_channel::Sender<mcp::Call> {
        self.receive(Event::Finished(StopReason::EndTurn), window, cx);
        self.retry(window, cx);
        let Ok(Command::Prompt(prompt)) = requests.try_recv() else {
            panic!("no prompt was sent")
        };
        assert_eq!(prompt.text, "go");
        prompt.calls
    }

    /// Sends a message, for the agent of [`Self::mock_tools`] to answer with
    /// tool calls through what this returns.
    pub(crate) fn test_turn(
        &mut self,
        requests: &async_channel::Receiver<Command>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> async_channel::Sender<mcp::Call> {
        self.draft
            .update(cx, |draft, cx| draft.set_value("go", window, cx));
        self.send(window, cx);
        let Ok(Command::Prompt(prompt)) = requests.try_recv() else {
            panic!("no prompt was sent")
        };
        prompt.calls
    }

    /// Clicks Stop, and the agent confirms it.
    pub(crate) fn test_stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stop(cx);
        self.receive(Event::Finished(StopReason::Cancelled), window, cx);
    }

    /// Clicks Cancel on the first tool call of the last turn.
    pub(crate) fn test_cancel_call(&mut self, cx: &mut Context<Self>) {
        let id = self.turns.last().unwrap().tools[0].query.unwrap();
        self.queries
            .update(cx, |queries, cx| queries.cancel(id, cx));
    }

    /// Picks a level in the chat or in Permissions.
    pub(crate) fn test_level(&mut self, db: &Db, level: Level, cx: &mut Context<Self>) {
        self.set_level(db, level, cx);
        assert_eq!(self.level(db), level);
    }

    /// Shares `db` by hand in Permissions, as production needs.
    pub(crate) fn test_share(&mut self, db: &Db) {
        self.permissions.overrides.push((db.session_key(), true));
    }

    /// Ticks or clears a connection in Permissions.
    pub(crate) fn test_set_shared(&mut self, db: &Db, on: bool, cx: &mut Context<Self>) {
        self.set_shared(db, on, cx);
    }

    pub(crate) fn test_grants(&mut self, cx: &App) -> Grants {
        self.take_grants(cx)
    }

    /// Attaches the editor's SQL as `@editor` does.
    pub(crate) fn test_mention_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.draft.update(cx, |draft, cx| {
            draft.set_value("@editor", window, cx);
            draft.set_selected_range(7..7, cx);
        });
        assert!(self.complete_mention(window, cx));
    }

    /// Tries to send, and gives what the panel says instead.
    pub(crate) fn test_send_error(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String {
        self.send(window, cx);
        assert!(self.pending.is_none(), "it was sent");
        self.error.clone().unwrap()
    }

    pub(crate) fn test_disconnect(&mut self) {
        self.disconnect();
    }

    pub(crate) fn context_count(&self) -> usize {
        self.context.labels().len()
    }

    pub(crate) fn mock_inline(
        &mut self,
        db: &Db,
        cx: &mut Context<Self>,
    ) -> (
        async_channel::Receiver<Command>,
        async_channel::Sender<Event>,
    ) {
        self.inline_enabled = false;
        assert!(!self.allows_inline(db));
        self.inline_enabled = true;
        for tool in [
            "describe_table",
            "list_tables",
            "read_editor",
            "list_schemas",
        ] {
            self.permissions.disabled.insert(tool.into());
            assert!(!self.allows_inline(db));
            self.permissions.disabled.clear();
        }
        self.conversation.as_mut().unwrap().tools = false;
        assert!(!self.allows_inline(db));
        self.conversation.as_mut().unwrap().tools = true;
        let allowed = std::mem::take(&mut self.conversation.as_mut().unwrap().grants);
        assert!(!self.allows_inline(db));
        self.conversation.as_mut().unwrap().grants = allowed;
        assert!(self.allows_inline(db));
        let (client, requests, output) = crate::completion::InlineClient::mock(db, cx);
        self.conversation.as_mut().unwrap().inline = Some(client);
        (requests, output)
    }
}
