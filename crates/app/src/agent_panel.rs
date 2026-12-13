//! ACP chat. Only a prompt in a tools-enabled conversation has a route
//! back to this window, through the MCP request queue.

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
use crate::connection::{Db, Environment, SessionKey};
use crate::mcp;
use crate::settings;
use crate::theme::{self, color};
use crate::workspace::WorkspaceView;

struct Conversation {
    _task: Task<()>,
    prompts: async_channel::Sender<Command>,
    allowed: Vec<SessionKey>,
    models: Option<acp::Models>,
    changing_model: bool,
    choosing_model: bool,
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
    tools: Vec<String>,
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
    root: PathBuf,
    workspace: WeakEntity<WorkspaceView>,
    command: Entity<InputState>,
    draft: Entity<TextareaState>,
    conversation: Option<Conversation>,
    permissions: Permissions,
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
                .placeholder("ACP command and arguments")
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
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.connect(false, window, cx);
                }
            },
        )
        .detach();
        cx.subscribe_in(&draft, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                this.send(window, cx);
            }
            cx.notify();
        })
        .detach();
        Self {
            root,
            workspace,
            command,
            draft,
            conversation: None,
            permissions: Permissions::default(),
            editing_permissions: false,
            history: false,
            turns: Vec::new(),
            scroll: ScrollHandle::new(),
            pending: None,
            error: None,
        }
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
            self.error = Some("Enter the command for an installed ACP agent.".into());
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
            command,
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
            _task: task,
            prompts,
            allowed,
            models: None,
            changing_model: false,
            choosing_model: false,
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
            Event::Models(models) => {
                chat.models = models;
                chat.choosing_model = false;
            }
            Event::ModelChanged(result) => {
                chat.changing_model = false;
                match result {
                    Ok(models) => chat.models = models,
                    Err(message) => self.error = Some(message),
                }
            }
            Event::UserText(text) if chat.replaying => {
                if self.turns.last().is_none_or(|turn| !turn.reply.is_empty()) {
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
                self.conversation = None;
                self.pending = None;
            }
            _ if self.pending.is_none() => {}
            Event::Text(chunk) => self.turns.last_mut().unwrap().reply.push_str(&chunk),
            Event::PermissionDenied => self.turns.last_mut().unwrap().denied = true,
            Event::Finished(reason) => {
                self.pending = None;
                let turn = self.turns.last_mut().expect("active prompt");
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
        if chat.name.is_none() || chat.changing_model || self.pending.is_some() || text.is_empty() {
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
            chat.choosing_model = false;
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
                    if let Some(tool) = tool {
                        let _ = panel.update(cx, |panel, cx| {
                            if let Some(turn) = panel.turns.last_mut() {
                                turn.tools.push(tool);
                                cx.notify();
                            }
                        });
                    }
                    let Ok(job) = workspace.update_in(cx, |workspace, window, cx| {
                        workspace.agent_operation(operation, &allowed, window, cx)
                    }) else {
                        break;
                    };
                    // Dropping this task cancels outstanding approvals and reads.
                    if let futures::future::Either::Left((answer, _)) =
                        futures::future::select(job, reply.cancellation()).await
                    {
                        let _ = reply.send(answer);
                    }
                }
            });
            self.pending = Some(Pending::Waiting { stop, _calls: task });
            self.error = None;
            self.turns.push(Turn {
                question: text,
                reply: String::new(),
                denied: false,
                tools: Vec::new(),
                note: None,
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
                    .when(!turn.tools.is_empty(), |column| {
                        column.child(
                            div()
                                .text_color(color(theme::TEXT_SECONDARY))
                                .child(format!("MCP · {}", turn.tools.join(" · "))),
                        )
                    })
                    .child(turn.reply.clone())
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

    fn composer(&self, ready: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let action = if self.pending.is_some() {
            Button::new("stop-agent")
                .small()
                .label("Stop")
                .disabled(matches!(self.pending, Some(Pending::Stopping)))
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(Pending::Waiting { stop, .. }) =
                        this.pending.replace(Pending::Stopping)
                    {
                        let _ = stop.send(());
                        cx.notify();
                    }
                }))
        } else {
            Button::new("send-agent")
                .small()
                .primary()
                .label("Send")
                .disabled(!ready || self.draft.read(cx).value().trim().is_empty())
                .on_click(cx.listener(|this, _, window, cx| this.send(window, cx)))
        };
        v_flex()
            .flex_shrink_0()
            .gap_2()
            .p_3()
            .border_t_1()
            .border_color(color(theme::HAIRLINE))
            .child(
                div().text_color(color(theme::TEXT_SECONDARY)).child(
                    if self
                        .conversation
                        .as_ref()
                        .is_some_and(|chat| chat.changing_model)
                    {
                        "Waiting for the agent to switch models…"
                    } else if ready {
                        "Enter to send · Shift+Enter for a new line"
                    } else {
                        "Connecting to agent…"
                    },
                ),
            )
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
                    .child(action),
            )
    }

    fn databases(&self, cx: &App) -> Vec<Db> {
        self.workspace
            .upgrade()
            .map(|workspace| workspace.read(cx).agent_databases(cx))
            .unwrap_or_default()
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
            Checkbox::new(("agent-tool", i))
                .label(name.clone())
                .checked(!self.permissions.disabled.contains(&name))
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
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Allowed tools"))
            .child(div().text_color(color(theme::TEXT_SECONDARY)).child(
                "Editor and result access includes File SQL. Measured plans and writes still ask for approval."))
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

    fn model_picker(
        &self,
        models: &acp::Models,
        chat: &Conversation,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let current = models
            .choices
            .iter()
            .find(|(id, _)| *id == models.current)
            .map(|(_, name)| name.clone())
            .unwrap_or_else(|| models.current.0.to_string());
        let toggle = Button::new("agent-model")
            .small()
            .ghost()
            .label(if chat.changing_model {
                "Switching…"
            } else if chat.choosing_model {
                "Close"
            } else {
                "Change model"
            })
            .disabled(self.pending.is_some() || chat.changing_model)
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(chat) = &mut this.conversation {
                    chat.choosing_model = !chat.choosing_model;
                    cx.notify();
                }
            }));
        let choices = models
            .choices
            .iter()
            .enumerate()
            .map(|(i, (value, label))| {
                let value = value.clone();
                let config = models.config.clone();
                div()
                    .id(("agent-model", i))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .truncate()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(|row| row.bg(color(theme::HAIRLINE)))
                    .when(value == models.current, |row| {
                        row.font_weight(FontWeight::SEMIBOLD)
                    })
                    .child(label.clone())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let Some(chat) = &mut this.conversation else {
                            return;
                        };
                        if this.pending.is_some() || chat.changing_model {
                            return;
                        }
                        chat.choosing_model = false;
                        let change = Command::SetModel(config.clone(), value.clone());
                        chat.changing_model = chat.prompts.try_send(change).is_ok();
                        this.error = (!chat.changing_model)
                            .then(|| "Could not switch models. Reconnect the agent.".into());
                        cx.notify();
                    }))
            });
        v_flex()
            .px_3()
            .py_1()
            .gap_1()
            .flex_shrink_0()
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().truncate().child(current))
                    .child(toggle),
            )
            .when(chat.choosing_model, |column| {
                column.child(
                    v_flex()
                        .id("agent-models")
                        .max_h(px(180.))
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
            .when(connected, |row| {
                row.child(
                    Button::new("disconnect-agent")
                        .ghost()
                        .small()
                        .label("Disconnect")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.conversation = None;
                            this.pending = None;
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
                    .when_some(
                        chat.models.as_ref().filter(|_| name.is_some()),
                        |column, models| column.child(self.model_picker(models, chat, cx)),
                    )
                    .child(self.transcript(cx))
                    .child(self.composer(name.is_some() && !chat.changing_model, cx))
            })
    }
}

#[cfg(test)]
pub(crate) fn check_draft(
    panel: &Entity<AgentPanel>,
    window: gpui_kit::AnyWindowHandle,
    cx: &mut gpui::TestAppContext,
) {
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
                _task: Task::ready(()),
                prompts,
                allowed: vec![panel.databases(cx)[0].session_key()],
                models: None,
                changing_model: false,
                choosing_model: false,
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
            assert_eq!(panel.turns[0].tools, ["read_editor"]);
            assert!(panel.draft.read(cx).value().is_empty());
            panel.receive(Event::Text("One ".into()));
            panel.receive(Event::Text("row.".into()));
            panel.receive(Event::Finished(StopReason::EndTurn));
            assert_eq!(panel.turns[0].reply, "One row.");
            assert!(panel.pending.is_none());
            cx.notify();
        })
    });
    cx.run_until_parked();
}
