//! ACP chat. Only a prompt in a tools-enabled conversation has a route
//! back to this window, through the MCP request queue.

use std::path::PathBuf;

use agent_client_protocol::schema::v1::StopReason;
use futures::channel::oneshot;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, ClipboardItem, Context, Entity, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, ScrollHandle, StatefulInteractiveElement as _,
    Styled as _, Task, WeakEntity, Window, div, px, relative,
};

use crate::acp::{self, Event, Prompt};
use crate::mcp;
use crate::settings;
use crate::theme::{self, color};
use crate::workspace::WorkspaceView;

struct Conversation {
    _task: Task<()>,
    prompts: async_channel::Sender<Prompt>,
    name: Option<String>,
    tools: bool,
    mcp_connected: bool,
}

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
        if self.conversation.is_some() {
            return;
        }
        let command = self.command.read(cx).value().trim().to_owned();
        if command.is_empty() {
            self.error = Some("Enter the command for an installed ACP agent.".into());
            cx.notify();
            return;
        }
        let (prompts, requests) = async_channel::bounded(1);
        let (output, events) = async_channel::bounded(128);
        let worker = cx.background_spawn(acp::run(
            command,
            self.root.clone(),
            requests,
            output,
            tools,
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
            Event::Ready(name) => {
                chat.name = Some(name);
                self.turns.clear();
            }
            Event::Failed(message) => {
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
        let Some(chat) = &self.conversation else {
            return;
        };
        let text = self.draft.read(cx).value().trim().to_string();
        if chat.name.is_none() || self.pending.is_some() || text.is_empty() {
            return;
        }
        let (stop, cancel) = oneshot::channel();
        let (calls, incoming) = async_channel::bounded::<mcp::Call>(4);
        if chat
            .prompts
            .try_send(Prompt {
                text: text.clone(),
                cancel,
                calls,
            })
            .is_err()
        {
            self.error = Some("Could not send the message. Reconnect the agent.".into());
        } else {
            let workspace = self.workspace.clone();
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
                        workspace.agent_operation(operation, window, cx)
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
                div()
                    .text_color(color(theme::TEXT_SECONDARY))
                    .child(if ready {
                        "Enter to send · Shift+Enter for a new line"
                    } else {
                        "Connecting to agent…"
                    }),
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

    fn setup(&self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .p_3()
            .gap_2()
            .flex_shrink_0()
            .child("Run a trusted ACP agent")
            .child(Input::new(&self.command).aria_label("ACP command"))
            .child(
                div()
                    .text_color(color(theme::TEXT_SECONDARY))
                    .child("The agent runs with your permissions and receives the project path. Kuery tools also let it read open SQL databases, editor text and results. Writes need your approval."),
            )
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
                self.conversation.as_ref().filter(|chat| chat.tools),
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
            .when(!connected, |column| column.child(self.setup(cx)))
            .child(self.transcript(cx))
            .when(connected, |column| {
                column.child(self.composer(name.is_some(), cx))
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
    cx.update_window(window, |_, window, cx| {
        panel.update(cx, |panel, cx| {
            assert!(panel.conversation.is_none());
            panel.conversation = Some(Conversation {
                _task: Task::ready(()),
                prompts,
                name: None,
                tools: true,
                mcp_connected: true,
            });
            panel.receive(Event::Ready("test".into()));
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
    let prompt = requests.try_recv().unwrap();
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
