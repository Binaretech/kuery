//! The thread toolbar and the controls at the foot of the message editor.
use super::*;
use crate::context_menus::item;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::{Anchor, ElementId};

fn icon_button(id: &'static str, icon: IconName, label: &'static str) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .icon(Icon::new(icon).size(px(14.)))
        .accessibility_label(label)
        .tooltip(label)
}

fn picker(id: impl Into<ElementId>, value: &str, label: &str, width: f32) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .compact()
        .px_1()
        .accessibility_label(format!("{label}: {value}"))
        .tooltip(label.to_owned())
        .child(
            h_flex()
                .gap_1()
                .text_size(px(12.))
                .text_color(color(theme::TEXT_SECONDARY))
                .child(div().max_w(px(width)).truncate().child(value.to_owned()))
                .child(Icon::new(IconName::ChevronDown).size(px(11.))),
        )
}

fn level_items(
    mut menu: PopupMenu,
    db: &Db,
    current: Level,
    panel: &WeakEntity<AgentPanel>,
) -> PopupMenu {
    for level in Level::ALL {
        let db = db.clone();
        menu = menu.item(
            item(level.label(), panel, move |this, _, cx| {
                this.set_level(&db, level, cx)
            })
            .checked(level == current),
        );
    }
    menu
}

impl AgentPanel {
    pub(super) fn header(&self, cx: &Context<Self>) -> impl IntoElement {
        let panel = cx.weak_entity();
        let editing = self.settings.is_some() || self.editing_permissions;
        h_flex()
            .h(px(38.))
            .flex_shrink_0()
            .pl_3()
            .pr_2()
            .gap_1()
            .border_b_1()
            .border_color(color(theme::HAIRLINE))
            .map(|row| {
                if self.settings.is_some() {
                    row.pl_1().child(self.settings_header(cx))
                } else {
                    row.child(
                        h_flex()
                            .flex_1()
                            .gap_2()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(
                                Icon::new(IconName::Sparkles)
                                    .size(px(14.))
                                    .text_color(color(theme::ACCENT)),
                            )
                            .child("Agent"),
                    )
                }
            })
            .when(
                (self.review.is_some() || self.editing_permissions) && self.pending.is_some(),
                |row| row.child(self.stop_button(cx)),
            )
            .when(!editing, |row| {
                row.child(
                    icon_button(
                        "agent-history-button",
                        IconName::Clock,
                        "Resume from history",
                    )
                    .disabled(self.busy() || self.command.is_empty())
                    .dropdown_menu_with_anchor(
                        Anchor::TopRight,
                        move |menu, _, _| {
                            menu.label("Resume from history")
                                .item(item("Chat only", &panel, |this, window, cx| {
                                    this.connect(false, true, window, cx)
                                }))
                                .item(item("With Kuery tools", &panel, |this, window, cx| {
                                    this.connect(true, true, window, cx)
                                }))
                        },
                    ),
                )
                .child(
                    icon_button("new-agent-chat", IconName::Plus, "New chat")
                        .disabled(self.pending.is_some() || self.review.is_some())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.disconnect();
                            this.turns.clear();
                            this.error = None;
                            this.failed = None;
                            this.focus(window, cx);
                            cx.notify();
                        })),
                )
                .when(self.conversation.is_some(), |row| {
                    row.child(
                        icon_button("disconnect-agent", IconName::Unplug, "Disconnect").on_click(
                            cx.listener(|this, _, window, cx| {
                                this.disconnect();
                                this.error = None;
                                this.failed = None;
                                this.focus(window, cx);
                                cx.notify();
                            }),
                        ),
                    )
                })
                .child(
                    icon_button("agent-settings", IconName::Settings2, "Agent settings").on_click(
                        cx.listener(|this, _, window, cx| this.open_settings(window, cx)),
                    ),
                )
            })
    }

    /// The chosen agent's name, for sentences about it.
    pub(super) fn agent_name(&self) -> String {
        match self.provider_name() {
            name if name == "Custom" || self.command.is_empty() => "The agent".into(),
            name => name,
        }
    }

    fn provider_name(&self) -> String {
        if let Some(provider) = self
            .available()
            .into_iter()
            .find(|provider| provider.launch().as_deref() == Some(&self.command))
        {
            return provider.name;
        }
        if self.command.is_empty() {
            return if self.agents.is_none() {
                "Searching…"
            } else {
                "Choose agent"
            }
            .into();
        }
        self.conversation
            .as_ref()
            .and_then(|chat| chat.name.clone())
            .unwrap_or_else(|| "Custom".into())
    }

    fn provider_picker(&self, cx: &Context<Self>) -> impl IntoElement {
        let panel = cx.weak_entity();
        let current = self.command.clone();
        let searching = self.agents.is_none();
        let available = self.available();
        let connected = self.conversation.is_some();
        let label = if connected {
            "Switch agent and start a new chat"
        } else {
            "Choose an agent"
        };
        picker("agent-provider", &self.provider_name(), label, 116.)
            .disabled(self.busy())
            .dropdown_menu_with_anchor(Anchor::BottomLeft, move |mut menu, _, _| {
                menu = menu.label(if connected { "New chat with" } else { "Agent" });
                if available.is_empty() {
                    let text = if searching {
                        "Searching…"
                    } else {
                        "No agents found"
                    };
                    menu = menu.item(PopupMenuItem::new(text).disabled(true));
                }
                for provider in &available {
                    let Some(launch) = provider.launch() else {
                        continue;
                    };
                    let selected = current == launch;
                    menu = menu.item(
                        item(provider.name.clone(), &panel, move |this, window, cx| {
                            if this.busy() || (selected && this.conversation.is_some()) {
                                return;
                            }
                            this.command = launch.clone();
                            this.connect(false, false, window, cx);
                        })
                        .checked(selected),
                    );
                }
                menu.separator()
                    .item(item("Agent settings…", &panel, Self::open_settings))
            })
    }

    fn access_picker(&self, cx: &Context<Self>) -> impl IntoElement {
        let panel = cx.weak_entity();
        let tools = self.conversation.as_ref().is_some_and(|chat| chat.tools);
        let available = !self.command.is_empty();
        let connected = self.conversation.is_some();
        let inline = self.inline_enabled;
        let allow_inline = self.inline_permissions();
        let label = if tools { "Kuery tools" } else { "Chat only" };
        let hint = match self.conversation.as_ref() {
            Some(chat) if chat.tools && chat.mcp_connected => "Kuery tools · MCP connected",
            Some(chat) if chat.tools => "Kuery tools · MCP pending",
            _ => "Tools and permissions",
        };
        picker("agent-access", label, hint, 82.)
            .disabled(self.busy())
            .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, _| {
                let menu = menu
                    .label("Start a chat")
                    .item(
                        item("Chat only", &panel, |this, window, cx| {
                            this.connect(false, false, window, cx);
                        })
                        .checked(!tools)
                        .disabled(!available || !tools && connected),
                    )
                    .item(
                        item("Connect with Kuery tools", &panel, |this, window, cx| {
                            this.connect(true, false, window, cx);
                        })
                        .checked(tools)
                        .disabled(!available || tools),
                    )
                    .separator();
                let menu = if tools {
                    menu.item(
                        item("AI SQL completions", &panel, move |this, _, cx| {
                            this.set_inline(!inline, cx);
                        })
                        .checked(inline && allow_inline)
                        .disabled(!allow_inline),
                    )
                } else {
                    menu
                };
                menu.item(item("Permissions…", &panel, |this, _, cx| {
                    this.editing_permissions = true;
                    cx.notify();
                }))
            })
    }

    /// Picks the level of one connection. Works while the agent responds.
    pub(super) fn level_picker(
        &self,
        index: usize,
        db: &Db,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let panel = cx.weak_entity();
        let current = self.level(db);
        let db = db.clone();
        let label = format!("Level for {}", db.name);
        picker(("agent-level", index), current.label(), &label, 140.)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                level_items(menu, &db, current, &panel)
            })
    }

    /// The levels in force, always in view while the chat has tools, and the
    /// way to Permissions while the agent responds.
    fn levels_picker(&self, chat: &Conversation, cx: &Context<Self>) -> impl IntoElement {
        let shared: Vec<_> = self
            .databases(cx)
            .into_iter()
            .filter_map(|db| Some((chat.grants.level(&db)?, db)))
            .collect();
        let value = match shared.as_slice() {
            [] => "Nothing shared",
            [(first, _), rest @ ..] if rest.iter().all(|(level, _)| level == first) => {
                first.label()
            }
            _ => "Mixed levels",
        };
        let panel = cx.weak_entity();
        picker(
            "agent-levels",
            value,
            "What the agent may do on each connection",
            130.,
        )
        .dropdown_menu_with_anchor(Anchor::BottomLeft, move |mut menu, _, _| {
            menu = menu.max_h(px(320.)).scrollable(true);
            for (level, db) in &shared {
                menu = menu.label(format!("{} · {}", db.name, db.environment.short_label()));
                menu = level_items(menu, db, *level, &panel);
            }
            menu.separator()
                .item(item("Permissions…", &panel, |this, _, cx| {
                    this.editing_permissions = true;
                    cx.notify();
                }))
        })
    }

    fn session_picker(&self, select: &acp::Selector, cx: &Context<Self>) -> impl IntoElement {
        let panel = cx.weak_entity();
        let current = select
            .choices
            .iter()
            .find(|(value, _)| *value == select.current)
            .map(|(_, name)| name.as_str())
            .unwrap_or(&select.current.0);
        let label = select.label;
        let config = select.config.clone();
        let width = if label == "Model" { 150. } else { 74. };
        picker(label, current, &format!("{label} · {current}"), width)
            .disabled(self.busy())
            .dropdown_menu_with_anchor(Anchor::BottomLeft, move |mut menu, _, cx| {
                let Some(view) = panel.upgrade() else {
                    return menu;
                };
                let Some(chat) = &view.read(cx).conversation else {
                    return menu;
                };
                let Some(select) = chat
                    .selectors
                    .iter()
                    .chain(&chat.legacy)
                    .find(|s| s.config == config)
                else {
                    return menu;
                };
                menu = menu.label(label).max_h(px(280.)).scrollable(true);
                for (value, name) in &select.choices {
                    let selected = value == &select.current;
                    let value = value.clone();
                    let config = config.clone();
                    menu = menu.item(
                        item(name.clone(), &panel, move |this, window, cx| {
                            if !selected
                                && !this.busy()
                                && let Some(chat) = &mut this.conversation
                            {
                                chat.changing = chat
                                    .prompts
                                    .try_send(Command::Configure(config.clone(), value.clone()))
                                    .is_ok();
                                this.error = (!chat.changing).then(|| {
                                    "Could not change settings. Reconnect the agent.".into()
                                });
                            }
                            this.focus(window, cx);
                            cx.notify();
                        })
                        .checked(selected),
                    );
                }
                menu
            })
    }

    fn stop_button(&self, cx: &Context<Self>) -> Button {
        icon_button("stop-agent", IconName::Square, "Stop")
            .disabled(matches!(self.pending, Some(Pending::Stopping)))
            .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
    }

    /// Asks the agent to stop, and stops what it runs through Kuery.
    pub(super) fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(Pending::Waiting { stop, .. }) = self.pending.replace(Pending::Stopping) {
            let _ = stop.send(());
            cx.notify();
        }
    }

    pub(super) fn composer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let chat = self.conversation.as_ref();
        let ready = chat.filter(|chat| chat.name.is_some());
        let model = ready.and_then(|chat| chat.selectors.iter().find(|s| s.label == "Model"));
        let action = if self.pending.is_some() {
            self.stop_button(cx)
        } else {
            icon_button(
                "send-agent",
                IconName::ArrowUp,
                "Send (Enter) · Shift+Enter for a new line",
            )
            .primary()
            .accessibility_label("Send")
            .disabled(
                self.busy()
                    || self.command.is_empty()
                    || self.attachment.is_some()
                    || (self.draft.read(cx).value().trim().is_empty() && self.context.is_empty()),
            )
            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx)))
        };
        let status = if self.attachment.is_some() {
            Some("Preparing context…")
        } else if chat.is_some_and(|chat| chat.changing) {
            Some("Updating settings…")
        } else if chat.is_some_and(|chat| chat.preparing) {
            Some("Preparing the agent…")
        } else if chat.is_some() && ready.is_none() {
            Some("Connecting…")
        } else {
            None
        };
        let controls = h_flex()
            .flex_wrap()
            .gap_1()
            .child(
                icon_button(
                    "attach-sql",
                    IconName::Paperclip,
                    "Attach SQL from the editor",
                )
                .on_click(cx.listener(|this, _, window, cx| this.attach_sql(window, cx))),
            )
            .when(ready.is_some_and(|chat| chat.tools), |row| {
                row.child(
                    icon_button("mention", IconName::AtSign, "Add context")
                        .disabled(self.attachment.is_some())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.picker = Default::default();
                            this.draft.update(cx, |draft, cx| {
                                let prefix = if draft.cursor() == 0 { "@" } else { " @" };
                                draft.replace(prefix, window, cx);
                                draft.focus(window, cx);
                            });
                            cx.notify();
                        })),
                )
            })
            .child(self.access_picker(cx))
            .children(
                chat.filter(|chat| chat.tools)
                    .map(|chat| self.levels_picker(chat, cx)),
            )
            .when_some(ready, |row, chat| {
                let legacy = chat
                    .legacy
                    .iter()
                    .filter(|_| !chat.selectors.iter().any(|s| s.label == "Mode"));
                row.children(
                    chat.selectors
                        .iter()
                        .chain(legacy)
                        .filter(|s| s.label != "Model")
                        .map(|s| self.session_picker(s, cx)),
                )
            });
        let footer = h_flex()
            .gap_1()
            .child(self.provider_picker(cx))
            .when_some(model, |row, select| {
                row.child(self.session_picker(select, cx))
            })
            .when(chat.is_none() && !self.command.is_empty(), |row| {
                row.child(
                    Button::new("load-models")
                        .ghost()
                        .small()
                        .compact()
                        .tooltip("Connect in chat only mode to load models")
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(color(theme::TEXT_SECONDARY))
                                .child("Load models"),
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.connect(false, false, window, cx)
                        })),
                )
            })
            .when(ready.is_some() && model.is_none(), |row| {
                row.child(
                    div()
                        .text_size(px(12.))
                        .text_color(color(theme::TEXT_TERTIARY))
                        .child("Default model"),
                )
            })
            .child(div().flex_1())
            .child(action);
        v_flex()
            .flex_shrink_0()
            .p_2()
            .gap_1()
            .when_some(status, |col, text| {
                col.child(
                    div()
                        .px_1()
                        .text_size(px(12.))
                        .text_color(color(theme::TEXT_SECONDARY))
                        .child(text),
                )
            })
            .when_some(self.mention_menu(cx), |col, menu| col.child(menu))
            .child(
                v_flex()
                    .bg(color(theme::GROUND))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(color(theme::ACTIVE_STRONG))
                    .p_1()
                    .gap_1()
                    .when(!self.context.is_empty(), |col| {
                        col.child(self.context_chips(cx))
                    })
                    .child(self.message_input(cx))
                    .child(controls)
                    .child(footer),
            )
            .into_any_element()
    }
}
