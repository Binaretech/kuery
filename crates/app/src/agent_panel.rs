//! ACP chat. Only a prompt in a tools-enabled conversation has a route
//! back to this window, through the MCP request queue.

mod activity;
mod mentions;
mod review;
use activity::Activity;
pub(crate) use review::Target;
use std::collections::BTreeSet;
use std::path::PathBuf;

use agent_client_protocol::schema::v1::{SessionInfo, StopReason};
use futures::channel::oneshot;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, ClipboardItem, Context, Entity, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, ScrollHandle, StatefulInteractiveElement as _,
    Styled as _, Task, WeakEntity, Window, div, px, relative,
};

use crate::acp::{self, Command, Event, Prompt};
use crate::agent_discovery::{self, Found};
use crate::connection::{Db, Environment, SessionKey};
use crate::mcp;
use crate::settings;
use crate::theme::{self, color};
use crate::workspace::WorkspaceView;

struct Conversation {
    command: String,
    inline: Option<crate::completion::InlineClient>,
    _task: Task<()>,
    prompts: async_channel::Sender<Command>,
    allowed: Vec<SessionKey>,
    selectors: Vec<acp::Selector>,
    legacy: Option<acp::Selector>,
    changing: bool,
    picker: Option<usize>,
    history: Option<History>,
    replaying: bool,
    name: Option<String>,
    tools: bool,
    mcp_connected: bool,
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
    disabled: BTreeSet<String>,
}

impl Permissions {
    fn allows(&self, db: &Db) -> bool {
        self.overrides
            .iter()
            .find(|(key, _)| key.matches(db))
            .map_or(db.environment != Environment::Production, |(_, on)| *on)
    }
}

#[derive(Default)]
struct Turn {
    question: String,
    reply: String,
    denied: bool,
    tools: Vec<Activity>,
    plan: Option<agent_client_protocol::schema::v1::Plan>,
    note: Option<&'static str>,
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
    command: Entity<InputState>,
    /// Agents found on this computer; `None` while Kuery looks.
    agents: Option<Vec<Found>>,
    _discovery: Task<()>,
    draft: Entity<TextareaState>,
    conversation: Option<Conversation>,
    permissions: Permissions,
    attachment: Option<Task<()>>,
    review: Option<review::Review>,
    editing_permissions: bool,
    history: bool,
    turns: Vec<Turn>,
    scroll: ScrollHandle,
    pending: Option<Pending>,
    error: Option<String>,
}

impl AgentPanel {
    pub fn new(
        root: PathBuf,
        workspace: WeakEntity<WorkspaceView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let command = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Or enter an ACP command and arguments")
                .default_value(settings::agent_command())
        });
        let draft = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 9)
                .submit_on_enter(true)
                .placeholder("Ask about SQL…")
        });
        cx.subscribe_in(
            &command,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.connect(false, window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        )
        .detach();
        cx.subscribe_in(&draft, window, |this, _, event: &InputEvent, window, cx| {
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
        Self {
            inline_enabled: settings::inline_enabled(&root),
            root,
            workspace,
            command,
            agents: None,
            _discovery: discovery,
            draft,
            conversation: None,
            permissions: Permissions::default(),
            attachment: None,
            review: None,
            editing_permissions: false,
            history: false,
            turns: Vec::new(),
            scroll: ScrollHandle::new(),
            pending: None,
            error: None,
        }
    }

    /// Looks for installed agents and, when no command is set yet, picks the
    /// first one, so connecting needs no typing.
    fn discover_agents(window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn_in(window, async move |this, cx| {
            let found = cx
                .background_spawn(async { agent_discovery::discover() })
                .await;
            let _ = this.update_in(cx, |this, window, cx| this.found_agents(found, window, cx));
        })
    }

    fn found_agents(&mut self, found: Vec<Found>, window: &mut Window, cx: &mut Context<Self>) {
        if self.command.read(cx).value().trim().is_empty()
            && let Some(first) = found.first()
        {
            let command = first.command.clone();
            self.command
                .update(cx, |input, cx| input.set_value(command, window, cx));
        }
        self.agents = Some(found);
        cx.notify();
    }

    fn agent_choices(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.command.read(cx).value().trim().to_owned();
        let secondary =
            |text: &'static str| div().text_color(color(theme::TEXT_SECONDARY)).child(text);
        let list = v_flex().gap_1();
        let Some(found) = &self.agents else {
            return list.child(secondary("Looking for installed agents…"));
        };
        if found.is_empty() {
            let again = Button::new("agents-again")
                .small()
                .label("Look Again")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.agents = None;
                    this._discovery = Self::discover_agents(window, cx);
                    cx.notify();
                }));
            return list
                .child(secondary(
                    "No ACP agent found on this computer. Install one, such as Claude Code, Codex, Gemini CLI or OpenCode, then choose Look Again, or enter its command.",
                ))
                .child(h_flex().child(again));
        }
        list.children(found.iter().enumerate().map(|(i, agent)| {
            let selected = agent.command == current;
            let command = agent.command.clone();
            v_flex()
                .id(("agent-choice", i))
                .px_2()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(color(if selected {
                    theme::ACCENT
                } else {
                    theme::CONTROL_BORDER
                }))
                .when(selected, |row| row.bg(color(theme::ACTIVE)))
                .cursor_pointer()
                .hover(|row| row.bg(color(theme::HAIRLINE)))
                .child(div().font_weight(FontWeight::MEDIUM).child(agent.name))
                .child(
                    div()
                        .truncate()
                        .font_family(crate::assets::MONO_FAMILY)
                        .text_color(color(theme::TEXT_SECONDARY))
                        .child(agent.command.clone()),
                )
                .when(agent.downloads, |row| {
                    row.child(
                        div()
                            .text_color(color(theme::TEXT_TERTIARY))
                            .child("npx downloads the adapter the first time."),
                    )
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    let command = command.clone();
                    this.command
                        .update(cx, |input, cx| input.set_value(command, window, cx));
                    this.error = None;
                    cx.notify();
                }))
        }))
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
        if self.conversation.is_some() {
            self.draft.update(cx, |input, cx| input.focus(window, cx));
        } else {
            self.command.update(cx, |input, cx| input.focus(window, cx));
        }
    }

    fn connect(&mut self, tools: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.conversation.is_some() || self.editing_permissions {
            return;
        }
        let command = self.command.read(cx).value().trim().to_owned();
        if command.is_empty() {
            self.error =
                Some("Choose an agent or enter the command of an installed ACP agent.".into());
            cx.notify();
            return;
        }
        let allowed = self
            .databases(cx)
            .iter()
            .filter(|db| tools && self.permissions.allows(db))
            .map(Db::session_key)
            .collect();
        // An explicit production grant applies only to this conversation.
        if tools {
            self.permissions.overrides.retain(|(_, on)| !on);
        }
        let (prompts, requests) = async_channel::bounded(1);
        let (output, events) = async_channel::bounded(128);
        let worker = cx.background_spawn(acp::run(
            command.clone(),
            self.root.clone(),
            requests,
            output,
            acp::Options {
                tools,
                history: self.history,
                disabled: self.permissions.disabled.clone(),
            },
        ));
        let task = cx.spawn(async move |this, cx| {
            // Cancelling the UI task must also drop the transport.
            let _worker = worker;
            while let Ok(event) = events.recv().await {
                if this
                    .update(cx, |this, cx| {
                        this.receive(event);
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
            allowed,
            selectors: Vec::new(),
            legacy: None,
            changing: false,
            picker: None,
            history: self.history.then(|| History {
                loading: true,
                ..Default::default()
            }),
            replaying: false,
            name: None,
            mcp_connected: false,
            tools,
        });
        self.error = None;
        self.focus(window, cx);
        cx.notify();
    }

    fn disconnect(&mut self) {
        self.attachment = None;
        self.conversation = None;
        self.pending = None;
        self.review = None;
        if let Some(turn) = self.turns.last_mut() {
            turn.stop_tools();
        }
    }

    fn receive(&mut self, event: Event) {
        let Some(chat) = self.conversation.as_mut() else {
            return;
        };
        if self.scroll.max_offset().y + self.scroll.offset().y < px(24.) {
            self.scroll.scroll_to_bottom();
        }
        match event {
            Event::McpConnected(connected) => chat.mcp_connected = connected,
            Event::History(sessions, more) => {
                if let Some(history) = chat.history.as_mut() {
                    history.sessions.extend(sessions);
                    history.more = more;
                    history.loading = false;
                }
            }
            Event::Selectors(selectors) => {
                chat.selectors = selectors;
                chat.picker = None;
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
                self.history = false;
                self.scroll.scroll_to_bottom();
            }
            Event::Failed(message) => {
                self.history = false;
                self.error = Some(message);
                self.disconnect();
            }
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
        let Some(chat) = &mut self.conversation else {
            return;
        };
        let text = self.draft.read(cx).value().trim().to_string();
        if chat.name.is_none()
            || chat.changing
            || self.attachment.is_some()
            || self.pending.is_some()
            || text.is_empty()
        {
            return;
        }
        let (stop, cancel) = oneshot::channel();
        let (calls, incoming) = async_channel::bounded::<mcp::Call>(4);
        if chat
            .prompts
            .try_send(Command::Prompt(Prompt {
                text: text.clone(),
                cancel,
                calls,
            }))
            .is_err()
        {
            self.error = Some("Could not send the message. Reconnect the agent.".into());
        } else {
            chat.picker = None;
            let workspace = self.workspace.clone();
            let allowed = chat.allowed.clone();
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
                    let index = tool.and_then(|name| {
                        panel
                            .update(cx, |panel, cx| {
                                let turn = panel.turns.last_mut()?;
                                turn.tools.push(Activity::mcp(name, &operation));
                                cx.notify();
                                Some(turn.tools.len() - 1)
                            })
                            .ok()
                            .flatten()
                    });
                    let Ok(job) = workspace.update_in(cx, |workspace, window, cx| {
                        workspace.agent_operation(operation, &allowed, window, cx)
                    }) else {
                        break;
                    };
                    // Dropping this task cancels outstanding approvals and reads.
                    if let futures::future::Either::Left((answer, _)) =
                        futures::future::select(job, reply.cancellation()).await
                    {
                        if let Some(index) = index {
                            let _ = panel.update(cx, |panel, cx| {
                                if let Some(call) = panel
                                    .turns
                                    .last_mut()
                                    .and_then(|turn| turn.tools.get_mut(index))
                                {
                                    call.finish(&answer);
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
            self.turns.push(Turn {
                question: text,
                ..Default::default()
            });
            self.draft
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.scroll.scroll_to_bottom();
            self.focus(window, cx);
        }
        cx.notify();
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
            .gap_3()
            .children(self.turns.iter().enumerate().map(|(index, turn)| {
                v_flex()
                    .flex_shrink_0()
                    .gap_1()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("You"))
                    .child(turn.question.clone())
                    .child(
                        h_flex()
                            .justify_between()
                            .mt_1()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child("Agent"))
                            .when(!turn.reply.is_empty(), |row| {
                                row.child(
                                    Button::new(("copy-reply", index))
                                        .ghost()
                                        .small()
                                        .label("Copy")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(turn) = this.turns.get(index) {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    turn.reply.clone(),
                                                ));
                                            }
                                        })),
                                )
                            }),
                    )
                    .child(turn.activity(index, cx))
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
                                .text_color(color(theme::AMBER))
                                .child("Tool permission declined by Kuery."),
                        )
                    })
                    .children(
                        turn.note
                            .map(|note| div().text_color(color(theme::TEXT_SECONDARY)).child(note)),
                    )
            }))
            .when_some(self.pending.as_ref(), |column, pending| {
                column.child(
                    div()
                        .text_color(color(theme::TEXT_SECONDARY))
                        .child(match pending {
                            Pending::Waiting { .. } => "Responding…",
                            Pending::Stopping => "Stopping…",
                        }),
                )
            })
            .children(
                self.error
                    .clone()
                    .map(|error| div().text_color(color(theme::AMBER)).child(error)),
            )
    }

    fn stop_button(&self, cx: &Context<Self>) -> Button {
        Button::new("stop-agent")
            .small()
            .label("Stop")
            .disabled(matches!(self.pending, Some(Pending::Stopping)))
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(Pending::Waiting { stop, .. }) = this.pending.replace(Pending::Stopping)
                {
                    let _ = stop.send(());
                    cx.notify();
                }
            }))
    }

    fn composer(&self, ready: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let action = if self.pending.is_some() {
            self.stop_button(cx)
        } else {
            Button::new("send-agent")
                .small()
                .primary()
                .label("Send")
                .disabled(
                    !ready
                        || self.attachment.is_some()
                        || self.draft.read(cx).value().trim().is_empty(),
                )
                .on_click(cx.listener(|this, _, window, cx| this.send(window, cx)))
        };
        v_flex()
            .flex_shrink_0()
            .gap_2()
            .p_3()
            .border_t_1()
            .border_color(color(theme::HAIRLINE))
            .child(div().text_color(color(theme::TEXT_SECONDARY)).child(
                if self.conversation.as_ref().is_some_and(|chat| chat.changing) {
                    "Updating session settings…"
                } else if ready {
                    "Enter to send · Shift+Enter for a new line"
                } else {
                    "Connecting to agent…"
                },
            ))
            .when(self.attachment.is_some(), |column| {
                column.child("Preparing context…")
            })
            .when_some(self.mention_menu(cx), |column, menu| column.child(menu))
            .child(Textarea::new(&self.draft).aria_label("Message to agent"))
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        Button::new("attach-sql")
                            .small()
                            .label("Attach SQL")
                            .tooltip("Add the selection or current statement to your draft")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.attach_sql(window, cx)),
                            ),
                    )
                    .when(
                        self.conversation.as_ref().is_some_and(|chat| chat.tools),
                        |row| {
                            row.child(
                                Button::new("mention")
                                    .small()
                                    .label("@ Context")
                                    .disabled(!ready || self.attachment.is_some())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.draft.update(cx, |draft, cx| {
                                            let prefix =
                                                if draft.cursor() == 0 { "@" } else { " @" };
                                            draft.replace(prefix, window, cx);
                                            draft.focus(window, cx);
                                        });
                                        cx.notify();
                                    })),
                            )
                        },
                    )
                    .child(action),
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
                chat.tools && chat.name.is_some() && chat.allowed.iter().any(|key| key.matches(db))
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
                match settings::set_inline_enabled(&this.root, *on) {
                    Ok(()) => {
                        this.inline_enabled = *on;
                        this.error = None;
                        if !*on && let Some(chat) = &mut this.conversation {
                            chat.inline = None;
                        }
                    }
                    Err(err) => {
                        this.error = Some(format!("Could not save AI completion preference: {err}"))
                    }
                }
                cx.notify();
            }))
    }

    fn permission_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let databases = self.databases(cx);
        let header = h_flex().justify_between().p_3().child("Permissions").child(
            Button::new("done-permissions")
                .small()
                .label("Done")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.editing_permissions = false;
                    this.focus(window, cx);
                    cx.notify();
                })),
        );
        let connections = databases.iter().enumerate().map(|(i, db)| {
            let key = db.session_key();
            Checkbox::new(("agent-db", i))
                .label(format!("{} · {}", db.name, db.environment.short_label()))
                .checked(self.permissions.allows(db))
                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                    let databases = this.databases(cx);
                    let grants = &mut this.permissions.overrides;
                    grants.retain(|(old, _)| {
                        databases
                            .iter()
                            .any(|db| old.matches(db) && !key.matches(db))
                    });
                    grants.push((key.clone(), *checked));
                    cx.notify();
                }))
        });
        let tools = mcp::tools().into_iter().enumerate().map(|(i, tool)| {
            let name = tool.name.to_string();
            let blocked =
                name == "propose_edit" && self.permissions.disabled.contains("read_editor");
            Checkbox::new(("agent-tool", i))
                .label(name.clone())
                .disabled(blocked)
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
        let list = v_flex().id("agent-access-list").overflow_y_scroll()
            .min_h_0().flex_1().px_3().pb_3().gap_3()
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Open SQL connections"))
            .child(div().text_color(color(theme::TEXT_SECONDARY)).child(
                "Production access lasts for one chat. Reconnect the agent to share a newly opened database."))
            .when(databases.is_empty(), |list| list.child("No open SQL connections."))
            .children(connections)
            .child(self.inline_switch(cx))
            .child(div().text_color(color(theme::TEXT_SECONDARY)).child(
                "After a pause, sends SQL context and schema names to a separate agent session on shared connections. Requires read_editor, list_schemas, list_tables and describe_table. May incur usage charges."))
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Allowed tools"))
            .child(div().text_color(color(theme::TEXT_SECONDARY)).child(
                "Editor and result access includes File SQL. Proposing edits requires read_editor. Measured plans and writes still ask for approval."))
            .children(tools);
        v_flex().min_h_0().flex_1().child(header).child(list)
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
                .gap_1()
                .p_2()
                .flex_shrink_0()
                .rounded_md()
                .cursor_pointer()
                .hover(|row| row.bg(color(theme::HAIRLINE)))
                .child(div().truncate().child(title))
                .when_some(session.updated_at.clone(), |row, date| {
                    row.child(div().text_color(color(theme::TEXT_SECONDARY)).child(date))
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
            .child("Project conversations")
            .child(div().text_color(color(theme::TEXT_SECONDARY)).child(
                "Choose a session stored by the agent. Kuery restores the messages the agent returns."))
            .when(!history.loading && history.sessions.is_empty(), |list| {
                list.child("No conversations found for this project.")
            })
            .children(sessions)
            .when(history.loading, |list| list.child("Loading conversations…"))
            .when(history.more && !history.loading, |list| list.child(more))
    }

    fn session_settings(&self, chat: &Conversation, cx: &mut Context<Self>) -> impl IntoElement {
        let legacy = chat
            .legacy
            .iter()
            .filter(|_| !chat.selectors.iter().any(|s| s.label == "Mode"));
        let settings: Vec<_> = chat.selectors.iter().chain(legacy).collect();
        let controls = settings.iter().enumerate().map(|(i, select)| {
            let current = select
                .choices
                .iter()
                .find(|(value, _)| *value == select.current)
                .map(|(_, name)| name.clone())
                .unwrap_or_else(|| select.current.0.to_string());
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    div()
                        .text_color(color(theme::TEXT_SECONDARY))
                        .child(select.label),
                )
                .child(
                    h_flex()
                        .id(("setting", i))
                        .cursor_pointer()
                        .gap_1()
                        .rounded_md()
                        .bg(color(theme::CONTROL))
                        .p_1()
                        .hover(|row| row.bg(color(theme::ACTIVE)))
                        .child(div().flex_1().min_w_0().truncate().child(current))
                        .child(if chat.picker == Some(i) { "▴" } else { "▾" })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(chat) = &mut this.conversation
                                && this.pending.is_none()
                                && !chat.changing
                            {
                                chat.picker = (chat.picker != Some(i)).then_some(i);
                                cx.notify();
                            }
                        })),
                )
        });
        let active = chat.picker.and_then(|index| settings.get(index));
        v_flex()
            .px_3()
            .py_1()
            .gap_1()
            .flex_shrink_0()
            .when(!settings.is_empty(), |col| {
                col.child(h_flex().gap_2().children(controls))
            })
            .when_some(active, |column, select| {
                let choices = select
                    .choices
                    .iter()
                    .enumerate()
                    .map(|(i, (value, label))| {
                        let config = select.config.clone();
                        let value = value.clone();
                        div()
                            .id(("setting-value", i))
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .truncate()
                            .flex_shrink_0()
                            .cursor_pointer()
                            .hover(|row| row.bg(color(theme::HAIRLINE)))
                            .when(value == select.current, |row| {
                                row.font_weight(FontWeight::SEMIBOLD)
                            })
                            .child(label.clone())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let Some(chat) = &mut this.conversation else {
                                    return;
                                };
                                if this.pending.is_some() || chat.changing {
                                    return;
                                }
                                chat.picker = None;
                                chat.changing = chat
                                    .prompts
                                    .try_send(Command::Configure(config.clone(), value.clone()))
                                    .is_ok();
                                this.error = (!chat.changing).then(|| {
                                    "Could not change settings. Reconnect the agent.".into()
                                });
                                cx.notify();
                            }))
                    });
                column.child(
                    v_flex()
                        .id("agent-choices")
                        .max_h(px(160.))
                        .overflow_y_scroll()
                        .children(choices),
                )
            })
    }

    fn setup(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let resume = Checkbox::new("agent-resume")
            .label("Resume from history")
            .checked(self.history)
            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                this.history = *checked;
                cx.notify();
            }));
        let permissions = Button::new("agent-permissions")
            .small()
            .ghost()
            .label("Permissions")
            .on_click(cx.listener(|this, _, _, cx| {
                this.editing_permissions = true;
                cx.notify();
            }));
        v_flex()
            .p_3()
            .gap_2()
            .flex_shrink_0()
            .child("Run a trusted ACP agent")
            .child(self.agent_choices(cx))
            .when(!self.draft.read(cx).value().is_empty(), |col| col.child("Draft ready. Connect to review it before sending."))
            .when(self.attachment.is_some(), |col| col.child("Preparing context…"))
            .child(Input::new(&self.command).aria_label("ACP command"))
            .child(
                div()
                    .text_color(color(theme::TEXT_SECONDARY))
                    .child("The agent runs with your permissions and receives the project path. Kuery tools can read selected databases, SQL and results. Production is off by default."),
            )
            .child(h_flex().justify_between().child(resume).child(permissions))
            .child(
                h_flex().gap_2().child(Button::new("connect-agent")
                    .primary()
                    .small()
                    .label("Connect with Kuery tools")
                    .on_click(cx.listener(|this, _, window, cx| this.connect(true, window, cx))))
                    .child(Button::new("chat-only").small().label("Chat only")
                        .on_click(cx.listener(|this, _, window, cx| this.connect(false, window, cx)))),
            )
    }
}

impl Render for AgentPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = self
            .conversation
            .as_ref()
            .and_then(|chat| chat.name.as_deref());
        let connected = self.conversation.is_some();
        let header = h_flex()
            .h(px(38.))
            .flex_shrink_0()
            .px_3()
            .gap_2()
            .border_b_1()
            .border_color(color(theme::HAIRLINE))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(name.unwrap_or("Agent Chat (ACP)").to_owned()),
            )
            .when_some(
                self.conversation
                    .as_ref()
                    .filter(|chat| chat.tools && chat.history.is_none()),
                |row, chat| {
                    row.child(div().text_color(color(theme::TEXT_SECONDARY)).child(
                        if chat.mcp_connected {
                            "MCP"
                        } else {
                            "MCP pending"
                        },
                    ))
                },
            )
            .when(self.review.is_some() && self.pending.is_some(), |row| {
                row.child(self.stop_button(cx))
            })
            .when(connected, |row| {
                row.child(
                    Button::new("disconnect-agent")
                        .ghost()
                        .small()
                        .label("Disconnect")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.disconnect();
                            this.error = None;
                            this.focus(window, cx);
                            cx.notify();
                        })),
                )
            });
        v_flex()
            .h_full()
            .w(px(380.))
            .max_w(relative(0.45))
            .flex_shrink_0()
            .border_l_1()
            .border_color(color(theme::HAIRLINE))
            .bg(color(theme::SIDEBAR))
            .child(header)
            .map(|column| {
                if let Some(review) = &self.review {
                    return column.child(self.review_view(review, cx));
                }
                if self.editing_permissions {
                    return column.child(self.permission_list(cx));
                }
                let Some(chat) = &self.conversation else {
                    return column.child(self.setup(cx)).child(self.transcript(cx));
                };
                if let Some(history) = &chat.history {
                    return column.child(self.session_list(history, cx));
                }
                column
                    .when(name.is_some(), |column| {
                        column.child(self.session_settings(chat, cx)).when(
                            chat.tools && self.inline_permissions(),
                            |col| {
                                let hint = if self.inline_enabled {
                                    "Tab accepts · Esc dismisses"
                                } else {
                                    "Sends SQL and schema context as you type."
                                };
                                col.child(
                                    v_flex()
                                        .px_3()
                                        .py_1()
                                        .gap_1()
                                        .child(self.inline_switch(cx))
                                        .child(
                                            div()
                                                .text_color(color(theme::TEXT_SECONDARY))
                                                .child(hint),
                                        ),
                                )
                            },
                        )
                    })
                    .child(self.transcript(cx))
                    .child(self.composer(name.is_some() && !chat.changing, cx))
            })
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
    cx.update_window(window, |_, window, cx| {
        panel.update(cx, |panel, cx| {
            assert_eq!(panel.agents, Some(Vec::new()));
            let found = vec![
                Found {
                    name: "OpenCode",
                    command: "opencode acp".into(),
                    downloads: false,
                },
                Found {
                    name: "Codex",
                    command: "codex-acp".into(),
                    downloads: false,
                },
            ];
            let value = |panel: &AgentPanel, cx: &App| panel.command.read(cx).value().to_string();
            panel
                .command
                .update(cx, |input, cx| input.set_value("", window, cx));
            panel.found_agents(found.clone(), window, cx);
            assert_eq!(value(panel, cx), "opencode acp");
            panel
                .command
                .update(cx, |input, cx| input.set_value("codex-acp", window, cx));
            panel.found_agents(found, window, cx);
            assert_eq!(value(panel, cx), "codex-acp");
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
            panel.conversation = Some(Conversation {
                command: String::new(),
                inline: None,
                _task: Task::ready(()),
                prompts,
                allowed: vec![panel.databases(cx)[0].session_key()],
                selectors: Vec::new(),
                legacy: None,
                changing: false,
                picker: None,
                history: None,
                replaying: true,
                name: None,
                tools: true,
                mcp_connected: true,
            });
            panel.receive(Event::UserText("Which ".into()));
            panel.receive(Event::UserText("rows?".into()));
            panel.receive(Event::Text("Two.".into()));
            panel.receive(Event::Ready("test".into()));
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
            assert!(panel.draft.read(cx).value().contains("select 2;"));
            assert!(requests.is_empty());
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
    assert_eq!(prompt.text, "Explain\n\nSQLite\n```sql\nselect 2;\n\n```");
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
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            assert_eq!(panel.turns[0].tools[0].title, "Kuery · read_editor");
            assert_eq!(panel.turns[0].tools[0].status, "Done");
            assert!(panel.draft.read(cx).value().is_empty());
            panel.receive(Event::Text("One ".into()));
            panel.receive(Event::Text("row.".into()));
            panel.receive(Event::Finished(StopReason::EndTurn));
            assert_eq!(panel.turns[0].reply, "One row.");
            panel.turns[0].reply.push_str("\n\n```sql\nSELECT 2;\n```");
            assert!(panel.pending.is_none());
            cx.notify();
        })
    });
    cx.run_until_parked();
}

#[cfg(test)]
impl AgentPanel {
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
        let allowed = std::mem::take(&mut self.conversation.as_mut().unwrap().allowed);
        assert!(!self.allows_inline(db));
        self.conversation.as_mut().unwrap().allowed = allowed;
        assert!(self.allows_inline(db));
        let (client, requests, output) = crate::completion::InlineClient::mock(db, cx);
        self.conversation.as_mut().unwrap().inline = Some(client);
        (requests, output)
    }
}
