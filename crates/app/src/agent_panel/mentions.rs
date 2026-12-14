//! Only explicit picks resolve context. Never expand @names in pasted SQL or
//! send data as a side effect of completing a mention.
use super::*;
use mcp::Operation;
use std::ops::Range;

#[derive(Clone)]
struct Mention {
    token: String,
    detail: String,
    operation: Operation,
}

fn token(text: &str, cursor: usize) -> Option<Range<usize>> {
    let before = text.get(..cursor)?;
    let start = before.rfind('@')?;
    if start > 0 && !before[..start].ends_with(char::is_whitespace) {
        return None;
    }
    let valid = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '-');
    if !before[start + 1..].chars().all(valid) || text[cursor..].starts_with(valid) {
        return None;
    }
    Some(start..cursor)
}

impl AgentPanel {
    fn mentions(&self, cx: &App) -> Option<(Range<usize>, Vec<Mention>)> {
        let chat = self.conversation.as_ref()?;
        if !chat.tools || chat.name.is_none() || self.attachment.is_some() {
            return None;
        }
        let draft = self.draft.read(cx);
        let text = draft.value();
        let range = token(&text, draft.cursor())?;
        let needle = text[range.start + 1..range.end].to_lowercase();
        let matches = |name: &str| name.to_lowercase().contains(&needle);
        let on = |name: &str| !self.permissions.disabled.contains(name);
        let mut items = Vec::new();
        for (name, detail, enabled, operation) in [
            (
                "editor",
                "Selection or current statement",
                on("read_editor"),
                Operation::ReadEditor {},
            ),
            (
                "results",
                "Visible result sample",
                on("read_results"),
                Operation::ReadResults {},
            ),
            (
                "studio",
                "Fields, sample and view in Visualize",
                on("read_studio"),
                Operation::ReadStudio {},
            ),
            ("plan", "Last plan in this tab", true, Operation::AttachPlan),
            (
                "history",
                "Last 5 queries on shared databases",
                true,
                Operation::AttachHistory,
            ),
        ] {
            if enabled && matches(name) {
                items.push(Mention {
                    token: format!("@{name}"),
                    detail: detail.into(),
                    operation,
                });
            }
        }
        let workspace = self.workspace.upgrade()?;
        let mut schemas = BTreeSet::new();
        for (db, info) in workspace.read(cx).mention_tables(cx) {
            if !chat.allowed.iter().any(|key| key.matches(db)) {
                continue;
            }
            let connection = db.name.to_string();
            let schema = &info.table.schema;
            let table = &info.table.name;
            if on("list_tables")
                && matches(schema)
                && schemas.insert((connection.clone(), schema.clone()))
            {
                items.push(Mention {
                    token: format!("@{schema}"),
                    detail: format!("Schema · {connection}"),
                    operation: Operation::ListTables {
                        connection: connection.clone(),
                        schema: schema.clone(),
                    },
                });
            }
            if on("describe_table") && (matches(table) || matches(&format!("{schema}.{table}"))) {
                items.push(Mention {
                    token: format!("@{table}"),
                    detail: format!("{connection} · {schema}"),
                    operation: Operation::DescribeTable {
                        connection,
                        schema: schema.clone(),
                        table: table.clone(),
                    },
                });
            }
            if items.len() >= 40 {
                break;
            }
        }
        items.sort_by_key(|item| !item.token[1..].eq_ignore_ascii_case(&needle));
        Some((range, items))
    }

    pub(super) fn complete_mention(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((range, mut items)) = self.mentions(cx) else {
            return false;
        };
        if items.is_empty() {
            return false;
        }
        let text = self.draft.read(cx).value();
        let exact = items
            .iter()
            .take_while(|item| item.token.eq_ignore_ascii_case(&text[range.clone()]))
            .count();
        if items.len() == 1 || exact == 1 {
            self.attach_mention(range, items.remove(0), window, cx);
        } else {
            self.error = Some("Choose a context item from the list.".into());
            cx.notify();
        }
        true
    }

    pub(super) fn mention_menu(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (range, items) = self.mentions(cx)?;
        if items.is_empty() {
            return None;
        }
        let rows = items.into_iter().enumerate().map(|(i, item)| {
            let range = range.clone();
            let token = item.token.clone();
            let detail = item.detail.clone();
            h_flex()
                .id(("mention", i))
                .gap_2()
                .px_2()
                .py_1()
                .flex_shrink_0()
                .cursor_pointer()
                .hover(|row| row.bg(color(theme::ACTIVE)))
                .child(div().truncate().child(token))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(color(theme::TEXT_SECONDARY))
                        .child(detail),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.attach_mention(range.clone(), item.clone(), window, cx);
                }))
        });
        Some(
            v_flex()
                .id("mentions")
                .bg(color(theme::GROUND))
                .rounded_md()
                .max_h(px(142.))
                .overflow_y_scroll()
                .children(rows),
        )
    }

    fn attach_mention(
        &mut self,
        range: Range<usize>,
        item: Mention,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.attachment.is_some() {
            return;
        }
        let Some(chat) = &self.conversation else {
            return;
        };
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let before = self.draft.read(cx).value().to_string();
        let job = workspace.update(cx, |view, cx| {
            view.agent_operation(item.operation, &chat.allowed, window, cx)
        });
        self.error = None;
        self.attachment = Some(cx.spawn_in(window, async move |this, cx| {
            let answer = job.await;
            let _ = this.update_in(cx, |panel, window, cx| {
                panel.attachment = None;
                match answer {
                    Err(error) => panel.error = Some(error),
                    Ok(value) => {
                        let data = serde_json::to_string_pretty(&value).unwrap_or_default();
                        if data.len() > 128 * 1024 {
                            panel.error =
                                Some("Context exceeds 128 KiB. Choose a smaller sample.".into());
                        } else if panel.draft.read(cx).value().as_ref() != before {
                            panel.error = Some("Draft changed. Select the context again.".into());
                        } else {
                            panel.draft.update(cx, |draft, cx| {
                                draft.set_selected_range(range, cx);
                                draft.replace(
                                    format!(
                                        "{} ({})\n```json\n{data}\n```\n",
                                        item.token, item.detail
                                    ),
                                    window,
                                    cx,
                                );
                                draft.focus(window, cx);
                            });
                        }
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mention_at_cursor_ignores_emails_and_matches_qualified_tables() {
        for value in ["@", "@orders", "@public.orders", "@órdenes"] {
            let draft = format!("Check {value} next");
            assert_eq!(token(&draft, 6 + value.len()), Some(6..6 + value.len()));
        }
        assert!(token("a@site", 6).is_none());
        assert!(token("SQL @editor now", 15).is_none());
        assert!(token("@editor", 3).is_none());
    }
}
