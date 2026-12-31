//! The thread toolbar and the controls at the foot of the message editor.
use super::*;
use crate::context_menus::item;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::{Anchor, ElementId};

fn picker(
    id: impl Into<ElementId>,
    icon: Option<Icon>,
    value: &str,
    label: &str,
    width: f32,
) -> Button {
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
                .children(icon.map(|icon| icon.size(px(12.))))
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
        let title = match self.view() {
            View::Chat => None,
            View::Review => Some("Review SQL"),
            View::Permissions => Some("Permissions"),
            View::Settings => Some("Agent settings"),
            View::History => Some("Past chats"),
        };
        let row = h_flex()
            .h(px(38.))
            .flex_shrink_0()
            .pl_1()
            .pr_2()
            .gap_1()
            .border_b_1()
            .border_color(color(theme::HAIRLINE));
        let Some(title) = title else {
            return row
                .child(h_flex().flex_1().min_w_0().child(self.provider_picker(cx)))
                .child(self.history_button(cx))
                .child(
                    quiet_button("new-agent-chat", IconName::Plus, "New chat")
                        .disabled(self.pending.is_some())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.turns.clear();
                            this.leave(window, cx);
                        })),
                )
                .child(self.more_button(cx));
        };
        row.map(|row| {
            if self.review.is_some() {
                row.pl_3()
            } else {
                row.child(
                    quiet_button("agent-back", IconName::ArrowLeft, "Back to chat")
                        .on_click(cx.listener(|this, _, window, cx| this.go_back(window, cx))),
                )
            }
        })
        .child(
            div()
                .flex_1()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .when(self.pending.is_some(), |row| {
            row.child(self.stop_button(cx))
        })
    }

    fn history_button(&self, cx: &Context<Self>) -> impl IntoElement {
        let panel = cx.weak_entity();
        quiet_button(
            "agent-history-button",
            AppIcon::History,
            "Resume from history",
        )
        .disabled(self.busy() || self.command.is_empty())
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            menu.label("Resume from history")
                .item(item("Chat only", &panel, |this, window, cx| {
                    this.connect(false, true, window, cx)
                }))
                .item(item("With Kuery tools", &panel, |this, window, cx| {
                    this.connect(true, true, window, cx)
                }))
        })
    }

    fn more_button(&self, cx: &Context<Self>) -> impl IntoElement {
        let panel = cx.weak_entity();
        let connected = self.conversation.is_some();
        quiet_button("agent-more", IconName::Ellipsis, "More").dropdown_menu_with_anchor(
            Anchor::TopRight,
            move |menu, _, _| {
                let menu = menu
                    .item(item("Permissions…", &panel, |this, _, cx| {
                        this.open_permissions(cx)
                    }))
                    .item(item("Agent settings…", &panel, Self::open_settings));
                if connected {
                    menu.separator()
                        .item(item("Disconnect", &panel, Self::leave))
                } else {
                    menu
                }
            },
        )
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

    /// The agent of the chat, as the panel's title.
    fn provider_picker(&self, cx: &Context<Self>) -> impl IntoElement {
        let panel = cx.weak_entity();
        let current = self.command.clone();
        let searching = self.agents.is_none();
        let available = self.available();
        let connected = self.conversation.is_some();
        let busy = self.busy();
        let name = self.provider_name();
        let (dot, label) = match &self.conversation {
            None => (None, "Choose an agent"),
            Some(chat) if chat.name.is_some() => (
                Some(theme::GREEN),
                "Connected. Switch agent and start a new chat",
            ),
            Some(_) => (Some(theme::TEXT_TERTIARY), "Connecting…"),
        };
        Button::new("agent-provider")
            .ghost()
            .small()
            .compact()
            .px_2()
            .accessibility_label(format!("{name}. {label}"))
            .tooltip(label)
            .child(
                h_flex()
                    .gap_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .children(dot.map(chrome::dot))
                    .child(div().max_w(px(200.)).truncate().child(name))
                    .child(
                        Icon::new(IconName::ChevronDown)
                            .size(px(12.))
                            .text_color(color(theme::TEXT_SECONDARY)),
                    ),
            )
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |mut menu, _, _| {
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
                            if this.busy() {
                                return;
                            }
                            if this.conversation.is_none() {
                                this.use_provider(launch.clone(), cx);
                                this.focus(window, cx);
                            } else if !selected {
                                this.command = launch.clone();
                                this.connect(false, false, window, cx);
                            }
                        })
                        .checked(selected)
                        .disabled(busy),
                    );
                }
                menu.separator()
                    .item(item("Agent settings…", &panel, Self::open_settings))
            })
    }

    /// What the agent reaches through Kuery, always in view: the levels in
    /// force, which can change while it responds, and how to start a chat.
    fn access_picker(&self, cx: &Context<Self>) -> impl IntoElement {
        let panel = cx.weak_entity();
        let with_tools = self.conversation.as_ref().filter(|chat| chat.tools);
        let shared: Vec<_> = with_tools.map_or_else(Vec::new, |chat| {
            self.databases(cx)
                .into_iter()
                .filter_map(|db| Some((chat.grants.level(&db)?, db)))
                .collect()
        });
        let levels: Vec<_> = shared.iter().map(|(level, _)| *level).collect();
        let tools = with_tools.is_some();
        let connected = self.conversation.is_some();
        let can_start = !self.command.is_empty() && !self.busy();
        let inline = self.inline_enabled;
        let allow_inline = self.inline_permissions();
        let (icon, value) = if tools {
            let icon = Icon::new(AppIcon::Database);
            let icon = if levels.contains(&Level::Write) {
                icon.text_color(color(theme::AMBER))
            } else {
                icon
            };
            (icon, parts::level_summary(&levels))
        } else {
            (Icon::new(IconName::MessageSquareText), "Chat only")
        };
        let hint = match with_tools {
            Some(chat) if chat.mcp_connected => "Kuery tools · MCP connected",
            Some(_) => "Kuery tools · MCP pending",
            None => "Tools and permissions",
        };
        picker("agent-access", Some(icon), value, hint, 130.).dropdown_menu_with_anchor(
            Anchor::BottomLeft,
            move |mut menu, _, _| {
                menu = menu.max_h(px(320.)).scrollable(true);
                for (level, db) in &shared {
                    menu = menu.label(format!("{} · {}", db.name, db.environment.short_label()));
                    menu = level_items(menu, db, *level, &panel);
                }
                if !shared.is_empty() {
                    menu = menu.separator();
                }
                if tools {
                    menu = menu.item(
                        item("AI SQL completions", &panel, move |this, _, cx| {
                            this.set_inline(!inline, cx);
                        })
                        .checked(inline && allow_inline)
                        .disabled(!allow_inline),
                    );
                }
                menu.item(item("Permissions…", &panel, |this, _, cx| {
                    this.open_permissions(cx)
                }))
                .separator()
                .label("Start a chat")
                .item(
                    item("Chat only", &panel, |this, window, cx| {
                        this.connect(false, false, window, cx);
                    })
                    .checked(connected && !tools)
                    .disabled(!can_start || connected && !tools),
                )
                .item(
                    item("Connect with Kuery tools", &panel, |this, window, cx| {
                        this.connect(true, false, window, cx);
                    })
                    .checked(tools)
                    .disabled(!can_start || tools),
                )
            },
        )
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
        picker(("agent-level", index), None, current.label(), &label, 140.)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                level_items(menu, &db, current, &panel)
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
        let width = if label == "Model" { 120. } else { 74. };
        picker(label, None, current, &format!("{label} · {current}"), width)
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
        quiet_button("stop-agent", IconName::Square, "Stop")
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
        let action = if self.pending.is_some() {
            self.stop_button(cx).primary()
        } else {
            quiet_button(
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
        // What goes into the message, and sending it.
        let actions = h_flex()
            .gap_1()
            .child(
                quiet_button(
                    "attach-sql",
                    IconName::Paperclip,
                    "Attach SQL from the editor",
                )
                .on_click(cx.listener(|this, _, window, cx| this.attach_sql(window, cx))),
            )
            .when(ready.is_some_and(|chat| chat.tools), |row| {
                row.child(
                    quiet_button("mention", IconName::AtSign, "Add context")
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
            .child(div().flex_1())
            .child(action);
        // How the whole chat runs.
        let settings = h_flex()
            .flex_wrap()
            .gap_1()
            .child(self.access_picker(cx))
            .when_some(ready, |row, chat| {
                let legacy = chat
                    .legacy
                    .iter()
                    .filter(|_| !chat.selectors.iter().any(|s| s.label == "Mode"));
                let (model, others): (Vec<_>, Vec<_>) = chat
                    .selectors
                    .iter()
                    .chain(legacy)
                    .partition(|s| s.label == "Model");
                row.children(
                    model
                        .into_iter()
                        .chain(others)
                        .map(|s| self.session_picker(s, cx)),
                )
            });
        v_flex()
            .flex_shrink_0()
            .p_2()
            .gap_1()
            .when_some(status, |col, text| col.child(note(text).px_1()))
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
                    .child(actions),
            )
            .child(settings)
            .into_any_element()
    }
}
