//! Resolve context only on an explicit pick. A pasted @name is never expanded
//! on send, and the picker never executes a query or switches tabs.
mod chips;

use super::*;
use crate::assets::AppIcon;
pub(super) use chips::Attachments;
use gpui_kit::EntityId;
use gpui_kit::component::input::{Enter, Escape, MoveDown, MoveUp};
use mcp::Operation;
use std::ops::Range;

#[derive(Default)]
pub(super) struct Picker {
    selected: Option<usize>,
    scroll: ScrollHandle,
    dismissed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    Consoles,
    Results,
    Tables,
    Schemas,
    Shortcuts,
}

impl Group {
    fn label(self) -> &'static str {
        match self {
            Self::Consoles => "SQL consoles",
            Self::Results => "Query results",
            Self::Tables => "Tables",
            Self::Schemas => "Schemas",
            Self::Shortcuts => "Shortcuts",
        }
    }

    fn icon(self) -> AppIcon {
        match self {
            Self::Consoles => AppIcon::Code,
            Self::Results => AppIcon::Pivot,
            Self::Tables => AppIcon::Table,
            Self::Schemas => AppIcon::Database,
            Self::Shortcuts => AppIcon::Link,
        }
    }
}

#[derive(Clone)]
enum Source {
    Tool(Operation),
    Console(EntityId),
    Result(EntityId, u64),
}

impl Source {
    fn need(&self) -> Need {
        match self {
            Self::Tool(operation) => operation.need().1,
            Self::Console(_) | Self::Result(..) => Need::Shown,
        }
    }
}

#[derive(Clone)]
struct Mention {
    group: Group,
    name: String,
    detail: String,
    source: Source,
}

impl Mention {
    fn label(&self) -> String {
        match self.group {
            Group::Consoles => format!("SQL · {}", self.name),
            Group::Results => format!("Results · {}", self.name),
            _ => format!("@{}", self.name),
        }
    }
}

impl WorkspaceView {
    /// The shared connections `source` takes its data from.
    fn mention_origin(&self, source: &Source, grants: &Grants, cx: &App) -> Vec<SessionKey> {
        let dbs = match source {
            Source::Tool(Operation::AttachHistory) => self.agent_databases(cx),
            Source::Tool(operation) if operation.need().1 == Need::Shown => {
                self.shown_dbs(operation, cx)
            }
            Source::Tool(operation) => {
                let names = operation.connections();
                let mut dbs = self.agent_databases(cx);
                dbs.retain(|db| names.contains(&db.name.as_str()));
                dbs
            }
            Source::Console(id) | Source::Result(id, _) => {
                self.tab_db(*id, cx).into_iter().collect()
            }
        };
        let dbs = dbs.iter().filter(|db| {
            let level = grants.level(db);
            level.is_some_and(|level| level.rule(source.need()) != Rule::Refuse)
        });
        dbs.map(Db::session_key).collect()
    }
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
        if !chat.tools || chat.name.is_none() || self.attachment.is_some() || self.picker.dismissed
        {
            return None;
        }
        let draft = self.draft.read(cx);
        let text = draft.value();
        let range = token(&text, draft.cursor())?;
        let needle = text[range.start + 1..range.end].to_lowercase();
        let matches = |name: &str| name.to_lowercase().contains(&needle);
        let on = |name: &str| !self.permissions.disabled.contains(name);
        let workspace = self.workspace.upgrade()?;
        let view = workspace.read(cx);
        let mut items = Vec::new();
        for tab in view.mention_tabs(&chat.grants, cx) {
            let found = matches(&tab.title)
                || matches(&tab.connection)
                || matches(&tab.title.replace(' ', ""));
            let detail = if tab.active {
                format!("{} · active", tab.connection)
            } else {
                tab.connection.to_string()
            };
            if on("read_editor") && (found || matches!(needle.as_str(), "tab" | "console")) {
                items.push(Mention {
                    group: Group::Consoles,
                    name: tab.title.to_string(),
                    detail: detail.clone(),
                    source: Source::Console(tab.id),
                });
            }
            if on("read_results")
                && let Some((generation, rows)) = tab.result(cx)
            {
                if found || needle == "result" {
                    items.push(Mention {
                        group: Group::Results,
                        name: tab.title.to_string(),
                        detail: format!("{detail} · {rows} rows"),
                        source: Source::Result(tab.id, generation),
                    });
                }
                if tab.active && needle != "result" && matches("results") {
                    items.push(Mention {
                        group: Group::Shortcuts,
                        name: "results".into(),
                        detail: format!("{} · {detail} · {rows} rows", tab.title),
                        source: Source::Result(tab.id, generation),
                    });
                }
            }
        }
        for (name, detail, enabled, operation) in [
            (
                "editor",
                "Selection or current statement",
                on("read_editor"),
                Operation::ReadEditor {},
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
                    group: Group::Shortcuts,
                    name: name.into(),
                    detail: detail.into(),
                    source: Source::Tool(operation),
                });
            }
        }
        let mut schemas = BTreeSet::new();
        let mut tables = 0;
        for (db, info) in view.mention_tables(cx) {
            if !chat.grants.shares(db) {
                continue;
            }
            let connection = db.name.to_string();
            let schema = &info.table.schema;
            let table = &info.table.name;
            if on("list_tables")
                && (matches(schema) || needle == "schema")
                && schemas.insert((connection.clone(), schema.clone()))
            {
                items.push(Mention {
                    group: Group::Schemas,
                    name: schema.clone(),
                    detail: connection.clone(),
                    source: Source::Tool(Operation::ListTables {
                        connection: connection.clone(),
                        schema: schema.clone(),
                    }),
                });
            }
            if on("describe_table")
                && (needle == "table" || matches(table) || matches(&format!("{schema}.{table}")))
            {
                items.push(Mention {
                    group: Group::Tables,
                    name: table.clone(),
                    detail: format!("{connection} · {schema}"),
                    source: Source::Tool(Operation::DescribeTable {
                        connection,
                        schema: schema.clone(),
                        table: table.clone(),
                    }),
                });
                tables += 1;
            }
            if tables + schemas.len() >= 40 {
                break;
            }
        }
        let category = match needle.as_str() {
            "tab" | "console" => Some(Group::Consoles),
            "result" => Some(Group::Results),
            "table" => Some(Group::Tables),
            "schema" => Some(Group::Schemas),
            _ => None,
        };
        if let Some(category) = category {
            items.retain(|item| item.group == category);
        }
        items.sort_by_key(|item| item.group);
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
        let mut exact = items
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                item.name
                    .eq_ignore_ascii_case(&text[range.start + 1..range.end])
            })
            .map(|(i, _)| i);
        let pick = self
            .picker
            .selected
            .filter(|&i| i < items.len())
            .or_else(|| (items.len() == 1).then_some(0))
            .or_else(|| exact.next().filter(|_| exact.next().is_none()));
        if let Some(i) = pick {
            self.attach_mention(range, items.remove(i), window, cx);
        } else {
            self.error = Some("Choose a context item with ↑ or ↓, then press Enter.".into());
            cx.notify();
        }
        true
    }

    fn move_mention(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some((_, items)) = self.mentions(cx).filter(|(_, items)| !items.is_empty()) else {
            return;
        };
        let n = items.len();
        let i = match (self.picker.selected, down) {
            (None, true) => 0,
            (None, false) => n - 1,
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
        };
        self.picker.selected = Some(i);
        self.picker.scroll.scroll_to_item(i);
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn message_input(&self, cx: &Context<Self>) -> impl IntoElement {
        div()
            // Consume the pick before the textarea can propagate a submit action.
            .capture_action(cx.listener(|this, action: &Enter, window, cx| {
                if !action.shift && this.complete_mention(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.move_mention(true, cx)))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.move_mention(false, cx)))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                if this
                    .mentions(cx)
                    .is_some_and(|(_, items)| !items.is_empty())
                {
                    this.picker.dismissed = true;
                } else if this.context.preview.take().is_none() {
                    return;
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .child(
                Textarea::new(&self.draft)
                    .appearance(false)
                    .aria_label("Message to agent"),
            )
    }

    pub(super) fn mention_menu(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (range, items) = self.mentions(cx)?;
        if items.is_empty() {
            return None;
        }
        let mut previous = None;
        let rows = items.into_iter().enumerate().map(|(i, item)| {
            let range = range.clone();
            let heading = previous.replace(item.group) != Some(item.group);
            v_flex()
                .flex_shrink_0()
                .when(heading, |col| {
                    col.child(
                        div()
                            .px_2()
                            .py_1()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color(theme::TEXT_SECONDARY))
                            .child(item.group.label()),
                    )
                })
                .child(
                    h_flex()
                        .id(("mention", i))
                        .gap_2()
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .cursor_pointer()
                        .when(self.picker.selected == Some(i), |row| {
                            row.bg(color(theme::ACTIVE_STRONG))
                        })
                        .hover(|row| row.bg(color(theme::ACTIVE)))
                        .child(
                            Icon::new(item.group.icon())
                                .size(px(13.))
                                .text_color(color(theme::TEXT_SECONDARY)),
                        )
                        .child(
                            div()
                                .max_w(relative(0.55))
                                .truncate()
                                .child(item.name.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(color(theme::TEXT_SECONDARY))
                                .child(item.detail.clone()),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.attach_mention(range.clone(), item.clone(), window, cx);
                        })),
                )
        });
        Some(
            v_flex()
                .id("mentions")
                .bg(color(theme::GROUND))
                .rounded_md()
                .max_h(px(190.))
                .overflow_y_scroll()
                .track_scroll(&self.picker.scroll)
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
        if token(&before, range.end) != Some(range.clone()) {
            return;
        }
        let from = workspace
            .read(cx)
            .mention_origin(&item.source, &chat.grants, cx);
        let job = match item.source.clone() {
            Source::Tool(operation) => workspace.update(cx, |view, cx| {
                let agent = "You (@ mention)".into();
                view.agent_operation(operation, &agent, &chat.grants, &chat.sessions, window, cx)
            }),
            Source::Console(id) | Source::Result(id, _) => {
                let generation = match item.source {
                    Source::Result(_, generation) => Some(generation),
                    _ => None,
                };
                // The original @results shortcut only shares the sample.
                let read_editor = !self.permissions.disabled.contains("read_editor")
                    && item.group != Group::Shortcuts;
                let job = workspace
                    .read(cx)
                    .mention_tabs(&chat.grants, cx)
                    .find(|tab| tab.id == id)
                    .ok_or_else(|| "This SQL tab is no longer shared.".to_owned())
                    .and_then(|tab| tab.snapshot(generation, read_editor, cx));
                match job {
                    Ok(job) => job,
                    Err(message) => {
                        self.error = Some(message);
                        cx.notify();
                        return;
                    }
                }
            }
        };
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
                            panel.context.add(item, data, from);
                            panel.picker = Picker::default();
                            panel.draft.update(cx, |draft, cx| {
                                draft.set_selected_range(range, cx);
                                draft.replace("", window, cx);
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
