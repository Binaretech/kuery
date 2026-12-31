//! What the transcript shows when there is no chat to show: the agents on
//! this computer, the first-time setup, and why an agent failed.
use super::*;
use std::time::Duration;

/// Longer than any agent needs to start, short enough not to look frozen.
const START_LIMIT: Duration = Duration::from_secs(90);

/// A failed connection and how to try it again.
pub(super) struct Failed {
    failure: acp::Failure,
    agent: String,
    command: String,
    tools: bool,
    history: bool,
    /// The person had pressed Send, so a new attempt sends the draft.
    send: bool,
    details: bool,
}

impl AgentPanel {
    /// Gives up on an agent that never finishes starting.
    pub(super) fn start_deadline(window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(START_LIMIT).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.fail(acp::Problem::Timeout.into(), window, cx);
                cx.notify();
            });
        })
    }

    pub(super) fn fail(
        &mut self,
        failure: acp::Failure,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(chat) = &self.conversation else {
            return;
        };
        self.failed = Some(Failed {
            failure,
            agent: self.agent_name(),
            command: chat.command.clone(),
            tools: chat.tools,
            history: chat.history.is_some(),
            send: chat.first_message.is_some(),
            details: false,
        });
        // A message the agent never touched goes back to the draft.
        if self.pending.is_some()
            && self.draft.read(cx).value().is_empty()
            && self.turns.last().is_some_and(|turn| {
                turn.reply.is_empty()
                    && turn.tools.is_empty()
                    && turn.plan.is_none()
                    && turn.context.is_empty()
            })
            && let Some(turn) = self.turns.pop()
        {
            self.draft
                .update(cx, |draft, cx| draft.set_value(turn.question, window, cx));
        }
        self.disconnect();
        self.scroll.scroll_to_bottom();
    }

    fn try_again(&mut self, command: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(failed) = self.failed.take() else {
            return;
        };
        if failed.failure.repairs()
            && command == failed.command
            && let Err(error) = acp::forget(&command)
        {
            self.error = Some(format!("Could not remove the damaged files: {error}"));
            self.failed = Some(failed);
            cx.notify();
            return;
        }
        // An agent without past chats to list can only start a new one.
        let history = failed.history && failed.failure.problem != acp::Problem::NoHistory;
        self.command = command;
        self.connect(failed.tools, history, window, cx);
        let draft = self.draft.read(cx).value().trim().to_owned();
        if failed.send
            && !draft.is_empty()
            && let Some(chat) = &mut self.conversation
        {
            chat.first_message = Some(draft);
        }
    }

    pub(super) fn failure_view(&self, failed: &Failed, cx: &Context<Self>) -> impl IntoElement {
        let same = failed.command.clone();
        let other = self
            .available()
            .into_iter()
            .find(|provider| provider.launch().is_some_and(|l| l != failed.command))
            .and_then(|provider| Some((provider.launch()?, provider.name)));
        let retry = match failed.failure.problem {
            acp::Problem::NoHistory => "Start a new chat",
            _ if failed.failure.repairs() => "Repair and retry",
            _ => "Try again",
        };
        let kept = !self.draft.read(cx).value().trim().is_empty();
        let detail = failed.failure.detail.clone();
        let copy = detail.clone().unwrap_or_default();
        v_flex()
            .flex_shrink_0()
            .gap_2()
            .p_3()
            .rounded(px(8.))
            .border_1()
            .border_color(color(theme::HAIRLINE))
            .bg(color(theme::GROUND))
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(color(theme::AMBER))
                    .child(failed.failure.title(&failed.agent)),
            )
            .child(
                div()
                    .text_color(color(theme::TEXT_SECONDARY))
                    .child(failed.failure.hint(&failed.agent)),
            )
            .when(kept, |col| {
                col.child(
                    div()
                        .text_color(color(theme::TEXT_SECONDARY))
                        .child("Your message is still below."),
                )
            })
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        Button::new("retry-agent")
                            .primary()
                            .small()
                            .label(retry)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.try_again(same.clone(), window, cx)
                            })),
                    )
                    .when_some(other, |row, (launch, name)| {
                        row.child(
                            Button::new("use-other-agent")
                                .ghost()
                                .small()
                                .label(format!("Use {name} instead"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.try_again(launch.clone(), window, cx)
                                })),
                        )
                    }),
            )
            .when_some(detail, |col, detail| {
                col.child(
                    h_flex()
                        .gap_1()
                        .child(
                            Button::new("agent-error-details")
                                .ghost()
                                .small()
                                .icon(
                                    Icon::new(if failed.details {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    })
                                    .size(px(12.)),
                                )
                                .label("Technical details")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(failed) = &mut this.failed {
                                        failed.details = !failed.details;
                                    }
                                    cx.notify();
                                })),
                        )
                        .when(failed.details, |row| {
                            row.child(
                                Button::new("copy-agent-error")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Copy)
                                    .tooltip("Copy details")
                                    .accessibility_label("Copy details")
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy.clone(),
                                        ))
                                    }),
                            )
                        }),
                )
                .when(failed.details, |col| {
                    col.child(
                        div()
                            .id("agent-error-text")
                            .max_h(px(220.))
                            .overflow_y_scroll()
                            .text_size(px(11.))
                            .font_family(crate::assets::MONO_FAMILY)
                            .text_color(color(theme::TEXT_TERTIARY))
                            .child(detail),
                    )
                })
            })
    }

    pub(super) fn empty_view(&self, cx: &Context<Self>) -> impl IntoElement {
        let center = v_flex()
            .flex_1()
            .justify_center()
            .gap_2()
            .px_2()
            .text_color(color(theme::TEXT_SECONDARY));
        if let Some(chat) = &self.conversation {
            if chat.preparing {
                let waiting = chat.first_message.is_some();
                return center
                    .child(heading(format!("Preparing {}", self.agent_name())))
                    .child(if waiting {
                        "Only needed the first time. Your message is sent when it’s ready."
                    } else {
                        "Only needed the first time."
                    })
                    .child(
                        h_flex().child(
                            Button::new("cancel-prepare")
                                .small()
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.disconnect();
                                    this.focus(window, cx);
                                    cx.notify();
                                })),
                        ),
                    );
            }
            return center.child(heading("New chat")).child(if chat.tools {
                "Type @ to add context from your project."
            } else {
                "Attach a query or ask a question about SQL."
            });
        }
        if self.available().is_empty() {
            if self.agents.is_none() {
                return center.child("Looking for agents on this computer…");
            }
            return center
                .child(heading("No agents found"))
                .child("Kuery uses the agents already on this computer, such as Claude Code, Codex or OpenCode.")
                .child(
                    h_flex()
                        .gap_1()
                        .child(
                            Button::new("find-agents")
                                .small()
                                .label("Look again")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.look_again(window, cx)
                                })),
                        )
                        .child(
                            Button::new("set-up-agent")
                                .ghost()
                                .small()
                                .label("Agent settings")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_settings(window, cx)
                                })),
                        ),
                );
        }
        let shared: Vec<_> = self
            .databases(cx)
            .iter()
            .filter(|db| self.permissions.allows(db))
            .map(|db| (db.name.to_string(), self.permissions.level(db)))
            .collect();
        let title = match self.agent_name() {
            name if name == "The agent" => "Start a chat".to_owned(),
            name => format!("Chat with {name}"),
        };
        let option = |id: &'static str, icon: Icon, title: &'static str, detail: String| {
            h_flex()
                .id(id)
                .pressable(format!("{title}. {detail}"))
                .items_start()
                .gap_3()
                .px_3()
                .py_2()
                .cursor_pointer()
                .hover(|row| row.bg(color(theme::ACTIVE)))
                .child(icon.size(px(14.)).mt(px(3.)).flex_shrink_0())
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(heading(title))
                        .child(div().text_size(px(12.)).child(detail)),
                )
        };
        center
            .child(heading(title))
            .child(
                card()
                    .child(
                        option(
                            "start-with-tools",
                            Icon::new(AppIcon::Database),
                            "With Kuery tools",
                            parts::reach(&shared),
                        )
                        .on_click(
                            cx.listener(|this, _, window, cx| {
                                this.connect(true, false, window, cx)
                            }),
                        ),
                    )
                    .child(
                        option(
                            "start-chat-only",
                            Icon::new(IconName::MessageSquareText),
                            "Chat only",
                            "Kuery shares only what you attach".into(),
                        )
                        .border_t_1()
                        .border_color(color(theme::HAIRLINE))
                        .on_click(
                            cx.listener(|this, _, window, cx| {
                                this.connect(false, false, window, cx)
                            }),
                        ),
                    ),
            )
            .child(
                h_flex().child(
                    Button::new("start-permissions")
                        .ghost()
                        .small()
                        .label("Permissions…")
                        .on_click(cx.listener(|this, _, _, cx| this.open_permissions(cx))),
                ),
            )
    }
}

#[cfg(test)]
pub(super) fn check_failure(
    panel: &mut AgentPanel,
    window: &mut Window,
    cx: &mut Context<AgentPanel>,
) {
    let draft = panel.draft.read(cx).value();
    panel
        .draft
        .update(cx, |d, cx| d.set_value("Which rows?", window, cx));
    let chat = panel.conversation.as_mut().unwrap();
    chat.command = "opencode acp".into();
    chat.first_message = Some("Which rows?".into());
    panel.receive(Event::Failed(acp::Problem::Timeout.into()), window, cx);
    assert!(panel.conversation.is_none());
    let failed = panel.failed.as_ref().unwrap();
    assert!(failed.send && failed.tools && !failed.history);
    assert_eq!(panel.draft.read(cx).value().as_ref(), "Which rows?");
    panel.failed = None;
    panel
        .draft
        .update(cx, |d, cx| d.set_value(draft, window, cx));
}

/// Draws every state the panel can show without a chat.
#[cfg(test)]
pub(super) fn check_states(
    panel: &Entity<AgentPanel>,
    window: gpui_kit::AnyWindowHandle,
    cx: &mut gpui::TestAppContext,
) {
    let mut draw = |change: &mut dyn FnMut(&mut AgentPanel, &mut Context<AgentPanel>)| {
        panel.update(cx, |panel, cx| {
            change(panel, cx);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        })
        .unwrap();
    };
    let mut chat = None;
    let mut before = None;
    draw(&mut |panel, _| {
        chat = panel.conversation.take();
        before = Some((panel.agents.take(), panel.command.clone()));
    });
    draw(&mut |panel, _| panel.agents = Some(Vec::new()));
    draw(&mut |panel, _| {
        panel.command = "codex".into();
        panel.agents = Some(vec![
            Found {
                name: "Codex",
                command: "codex".into(),
            },
            Found {
                name: "OpenCode",
                command: "opencode acp".into(),
            },
        ]);
    });
    draw(&mut |panel, _| panel.error = Some("Could not save the level.".into()));
    draw(&mut |panel, cx| {
        assert_eq!(panel.view(), View::Chat);
        panel.error = None;
        panel.open_permissions(cx);
        assert_eq!(panel.view(), View::Permissions);
    });
    draw(&mut |panel, cx| {
        panel.editing_permissions = false;
        let db = panel.databases(cx).remove(0);
        panel.mock_tools(&db, async_channel::bounded(1).0);
        panel.conversation.as_mut().unwrap().history = Some(History {
            sessions: vec![SessionInfo::new("1", "/tmp")],
            ..Default::default()
        });
        assert_eq!(panel.view(), View::History);
    });
    draw(&mut |panel, cx| {
        let db = panel.databases(cx).remove(0);
        panel.mock_tools(&db, async_channel::bounded(1).0);
        let chat = panel.conversation.as_mut().unwrap();
        chat.name = None;
        chat.preparing = true;
    });
    draw(&mut |panel, _| {
        panel.conversation = None;
        panel.failed = Some(Failed {
            failure: acp::Failure {
                problem: acp::Problem::Broken,
                detail: Some("Error: Cannot find module\n    at run (file.js:1)".into()),
            },
            agent: "Codex".into(),
            command: "codex".into(),
            tools: false,
            history: false,
            send: true,
            details: true,
        });
    });
    for advanced in [false, true] {
        draw(&mut |panel, _| {
            panel.failed = None;
            let mut view = providers::SettingsView::default();
            view.advanced = advanced;
            panel.settings = Some(view);
        });
    }
    draw(&mut |panel, _| {
        panel.settings = None;
        panel.conversation = chat.take();
        (panel.agents, panel.command) = before.take().unwrap();
    });
}
