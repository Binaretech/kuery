//! Keep the exact snapshot shown in the preview until the message is queued.
//! In particular, switching editors never substitutes a different query.
use super::*;

struct Chip {
    item: Mention,
    data: String,
    /// The connections its data came from.
    from: Vec<SessionKey>,
}

#[derive(Default)]
pub(in crate::agent_panel) struct Attachments {
    chips: Vec<Chip>,
    pub(super) preview: Option<usize>,
}

impl Attachments {
    pub(super) fn add(&mut self, item: Mention, data: String, from: Vec<SessionKey>) {
        let existing = self
            .chips
            .iter()
            .position(|chip| match (&chip.item.source, &item.source) {
                (Source::Console(a), Source::Console(b)) => a == b,
                (Source::Result(a, _), Source::Result(b, _)) => a == b,
                (Source::Tool(_), Source::Tool(_)) => {
                    chip.item.group == item.group
                        && chip.item.name == item.name
                        && chip.item.detail == item.detail
                        && chip.data == data
                }
                _ => false,
            });
        let chip = Chip { item, data, from };
        if let Some(index) = existing {
            self.chips[index] = chip;
        } else {
            self.chips.push(chip);
        }
        self.preview = None;
    }

    pub(in crate::agent_panel) fn is_empty(&self) -> bool {
        self.chips.is_empty()
    }

    pub(in crate::agent_panel) fn labels(&self) -> Vec<String> {
        self.chips.iter().map(|chip| chip.item.label()).collect()
    }

    pub(in crate::agent_panel) fn prompt(
        &self,
        message: &str,
        workspace: &WeakEntity<WorkspaceView>,
        grants: &Grants,
        cx: &App,
    ) -> Result<String, String> {
        use std::fmt::Write as _;
        let mut prompt = message.to_owned();
        for chip in &self.chips {
            // Attached before the permissions changed.
            if chip.from.iter().any(|key| grants.level_of(key).is_none()) {
                return Err(format!(
                    "{} has data from a connection you no longer share. Remove the chip or share the connection.",
                    chip.item.label()
                ));
            }
            let refused = |key| {
                let level = grants.level_of(key);
                level.is_some_and(|level| level.rule(chip.item.source.need()) == Rule::Refuse)
            };
            if chip.from.iter().any(refused) {
                return Err(format!(
                    "{} has data from a connection you set to \"{}\". Remove the chip or change the level.",
                    chip.item.label(),
                    Level::Structure.label()
                ));
            }
            if let Source::Result(id, generation) = chip.item.source {
                let current = workspace.upgrade().and_then(|ws| {
                    ws.read(cx)
                        .mention_tabs(grants, cx)
                        .find(|tab| tab.id == id)
                        .and_then(|tab| tab.result(cx))
                });
                if current.is_none_or(|(now, _)| now != generation) {
                    return Err(format!(
                        "Results for {} changed or closed. Remove the chip or select the result again.",
                        chip.item.name
                    ));
                }
            }
            write!(
                prompt,
                "\n\n{} ({})\n```json\n{}\n```",
                chip.item.label(),
                chip.item.detail,
                chip.data
            )
            .unwrap();
        }
        Ok(prompt)
    }
}

impl AgentPanel {
    pub(in crate::agent_panel) fn toggle_preview(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.context.preview = (self.context.preview != Some(index)).then_some(index);
        self.focus(window, cx);
        cx.notify();
    }

    pub(in crate::agent_panel) fn remove_chip(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.context.chips.remove(index);
        self.context.preview = None;
        self.error = None;
        self.focus(window, cx);
        cx.notify();
    }

    pub(in crate::agent_panel) fn context_chips(&self, cx: &Context<Self>) -> impl IntoElement {
        let chips = self.context.chips.iter().enumerate().map(|(index, chip)| {
            let selected = self.context.preview == Some(index);
            let label = chip.item.label();
            let detail = format!(
                "{} · {} · {} bytes",
                label,
                chip.item.detail,
                chip.data.len()
            );
            h_flex()
                .rounded_md()
                .bg(color(theme::CONTROL))
                .border_1()
                .border_color(color(if selected {
                    theme::ACCENT
                } else {
                    theme::ACTIVE_STRONG
                }))
                .child(
                    Button::new(("preview-context", index))
                        .ghost()
                        .small()
                        .compact()
                        .px_1()
                        .accessibility_label(format!("Preview {label}"))
                        .tooltip(detail)
                        .child(
                            h_flex()
                                .gap_1()
                                .child(
                                    Icon::new(chip.item.group.icon())
                                        .size(px(13.))
                                        .text_color(color(theme::ACCENT)),
                                )
                                .child(
                                    div()
                                        .max_w(px(172.))
                                        .truncate()
                                        .text_size(px(12.))
                                        .child(label.clone()),
                                ),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.toggle_preview(index, window, cx)
                        })),
                )
                .child(
                    Button::new(("remove-context", index))
                        .ghost()
                        .small()
                        .compact()
                        .icon(Icon::new(IconName::Close).size(px(12.)))
                        .accessibility_label(format!("Remove {label}"))
                        .tooltip("Remove context")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.remove_chip(index, window, cx)
                        })),
                )
        });
        v_flex()
            .gap_1()
            .when_some(self.context.preview, |col, index| {
                let chip = &self.context.chips[index];
                col.child(
                    v_flex()
                        .bg(color(theme::SIDEBAR))
                        .rounded_md()
                        .p_2()
                        .gap_1()
                        .child(
                            h_flex()
                                .gap_1()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(12.))
                                        .text_color(color(theme::TEXT_SECONDARY))
                                        .child(format!(
                                            "{} · {}",
                                            chip.item.label(),
                                            chip.item.detail
                                        )),
                                )
                                .child(
                                    Button::new("close-context-preview")
                                        .ghost()
                                        .small()
                                        .compact()
                                        .icon(IconName::Close)
                                        .accessibility_label("Close preview")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.toggle_preview(index, window, cx)
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .id(("context-data", index))
                                .max_h(px(180.))
                                .overflow_scroll()
                                .font_family(crate::assets::MONO_FAMILY)
                                .text_size(px(12.))
                                .child(div().whitespace_nowrap().child(chip.data.clone())),
                        ),
                )
            })
            .child(
                h_flex()
                    .id("context-chips")
                    .flex_wrap()
                    .gap_1()
                    .max_h(px(84.))
                    .overflow_y_scroll()
                    .children(chips),
            )
    }
}
