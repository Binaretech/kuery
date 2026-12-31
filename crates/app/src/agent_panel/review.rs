//! Proposals never execute SQL. Check the tab and the entire editor snapshot
//! before replacing one range in a single native undo transaction.
use super::*;
use gpui_kit::component::input::EditorState;
use similar::{DiffTag, TextDiff};
use std::ops::Range;

pub(crate) struct Target {
    pub editor: WeakEntity<EditorState>,
    pub range: Range<usize>,
    pub text: String,
    pub title: String,
}

impl Target {
    pub fn sql(&self) -> &str {
        &self.text[self.range.clone()]
    }
}

struct Block {
    before: String,
    after: String,
    selected: bool,
}

fn blocks(old: &str, new: &str) -> Vec<Block> {
    let diff = TextDiff::configure()
        .timeout(std::time::Duration::from_millis(50))
        .diff_lines(old, new);
    diff.ops()
        .iter()
        .map(|op| Block {
            before: diff.old_slices()[op.old_range()].concat(),
            after: diff.new_slices()[op.new_range()].concat(),
            selected: op.tag() != DiffTag::Equal,
        })
        .collect()
}

pub(super) struct Review {
    target: Target,
    blocks: Vec<Block>,
    error: Option<String>,
    /// The connection it is for, when the agent proposed it with a tool.
    pub agent: Option<SessionKey>,
}

impl Review {
    fn replacement(&self) -> String {
        self.blocks
            .iter()
            .map(|b| {
                if b.selected {
                    b.after.as_str()
                } else {
                    b.before.as_str()
                }
            })
            .collect()
    }

    fn apply(&self, active: Target, window: &mut Window, cx: &mut App) -> Result<(), String> {
        if active.editor != self.target.editor || active.text != self.target.text {
            return Err(
                "The tab or SQL changed. Return to the original tab or request a new edit.".into(),
            );
        }
        let editor = self.target.editor.upgrade().ok_or("The editor closed.")?;
        let replacement = self.replacement();
        if replacement == self.target.sql() {
            return Err("Choose a change first.".into());
        }
        editor.update(cx, |editor, cx| {
            editor.set_selected_range(self.target.range.clone(), cx);
            editor.replace(replacement, window, cx);
            editor.focus(window, cx);
        });
        Ok(())
    }
}

impl AgentPanel {
    pub(crate) fn propose(
        &mut self,
        target: Target,
        sql: String,
        agent: Option<SessionKey>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.review.is_some() {
            return Err("Finish the current review first.".into());
        }
        if target.sql().len() > 32768
            || sql.len() > 32768
            || sql.trim().is_empty()
            || sql.contains('\0')
        {
            return Err("Choose a nonempty SQL fragment up to 32 KiB.".into());
        }
        // The statement range can end just before its delimiter.
        let sql =
            if target.text[target.range.end..].starts_with(';') && !target.sql().ends_with(';') {
                sql.trim_end().strip_suffix(';').unwrap_or(sql.trim_end())
            } else {
                &sql
            };
        if target.sql() == sql {
            return Err("The proposed SQL matches the editor.".into());
        }
        let blocks = blocks(target.sql(), sql);
        self.review = Some(Review {
            target,
            blocks,
            error: None,
            agent,
        });
        self.error = None;
        cx.notify();
        Ok(())
    }

    pub(super) fn markdown(
        &self,
        index: usize,
        text: String,
        cx: &Context<Self>,
    ) -> gpui_kit::base::TextView {
        let complete = self.pending.is_none() || index + 1 < self.turns.len();
        let panel = cx.weak_entity();
        gpui_kit::base::TextView::markdown(("agent-markdown", index), text).code_block_actions(
            move |block, _, _| {
                let sql = block.code();
                let offset = block.span.as_ref().map_or(0, |span| span.start);
                let is_sql = block.lang().is_some_and(|lang| {
                    matches!(
                        lang.to_lowercase().as_str(),
                        "sql" | "postgres" | "postgresql" | "mysql" | "sqlite" | "tsql"
                    )
                });
                let copy = sql.clone();
                let panel = panel.clone();
                h_flex()
                    .id(("code-actions", offset))
                    .gap_1()
                    .child(Button::new("copy-code").small().label("Copy").on_click(
                        move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy.to_string()))
                        },
                    ))
                    .when(is_sql && complete, |row| {
                        row.child(
                            Button::new("review-sql")
                                .small()
                                .label("Review edit")
                                .on_click(move |_, _, cx| {
                                    let _ = panel.update(cx, |panel, cx| {
                                        let result = panel
                                            .workspace
                                            .upgrade()
                                            .and_then(|ws| ws.read(cx).agent_target(cx))
                                            .ok_or_else(|| {
                                                "Open a SQL tab to review this edit.".to_owned()
                                            })
                                            .and_then(|target| {
                                                panel.propose(target, sql.to_string(), None, cx)
                                            });
                                        panel.error = result.err();
                                        cx.notify();
                                    });
                                }),
                        )
                    })
            },
        )
    }

    pub(super) fn review_view(&self, review: &Review, cx: &mut Context<Self>) -> impl IntoElement {
        let changes = review.blocks.iter().enumerate().map(|(i, block)| {
            let code = |text: &str, tone: u32| {
                div()
                    .font_family(crate::assets::MONO_FAMILY)
                    .text_color(color(tone))
                    .px_2()
                    .py_1()
                    .child(text.to_owned())
            };
            let mut row = v_flex().flex_shrink_0().gap_1().text_size(px(12.));
            if block.before == block.after {
                return row.child(code(&block.before, theme::TEXT_SECONDARY));
            }
            row = row.child(
                Checkbox::new(("edit-block", i))
                    .label("Include change")
                    .checked(block.selected)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        if let Some(review) = &mut this.review {
                            review.blocks[i].selected = *checked;
                            review.error = None;
                            cx.notify();
                        }
                    })),
            );
            if !block.before.is_empty() {
                row = row.child(code(&format!("− {}", block.before), 0xffaaa4).bg(color(0x3d2529)));
            }
            if !block.after.is_empty() {
                row = row.child(code(&format!("+ {}", block.after), 0x94e8b4).bg(color(0x19352b)));
            }
            row
        });
        let footer = h_flex()
            .justify_between()
            .child(
                Button::new("reject-edit")
                    .ghost()
                    .small()
                    .label("Reject")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.review = None;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("accept-edit")
                    .small()
                    .primary()
                    .label("Apply selected")
                    .disabled(!review.blocks.iter().any(|block| block.selected))
                    .on_click(cx.listener(|this, _, window, cx| {
                        let Some(review) = &mut this.review else {
                            return;
                        };
                        let result = this
                            .workspace
                            .upgrade()
                            .and_then(|ws| ws.read(cx).agent_target(cx))
                            .ok_or_else(|| "Return to the original SQL tab.".to_owned())
                            .and_then(|active| review.apply(active, window, cx));
                        match result {
                            Ok(()) => this.review = None,
                            Err(error) => review.error = Some(error),
                        }
                        cx.notify();
                    })),
            );
        v_flex()
            .min_h_0()
            .flex_1()
            .p_3()
            .gap_2()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .child(review.target.title.clone()),
            )
            .child(note("Applies to the editor only. Use Undo to revert."))
            .child(
                v_flex()
                    .id("agent-diff")
                    .min_h_0()
                    .flex_1()
                    .overflow_y_scroll()
                    .gap_3()
                    .children(changes),
            )
            .when_some(review.error.clone(), |col, error| {
                col.child(div().text_color(color(theme::AMBER)).child(error))
            })
            .child(footer)
    }
}

#[cfg(test)]
impl AgentPanel {
    pub(crate) fn test_review(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        should_apply: bool,
    ) {
        let mut review = self.review.take().unwrap();
        let active = self
            .workspace
            .upgrade()
            .unwrap()
            .read(cx)
            .agent_target(cx)
            .unwrap();
        assert_eq!(review.blocks.len(), 3);
        assert_eq!(review.replacement(), "SELECT 3\nFROM items\nLIMIT 5");
        review.blocks[2].selected = false;
        assert_eq!(review.apply(active, window, cx).is_ok(), should_apply);
        cx.notify();
    }
}
