//! Activity belongs to a single turn. Never render tool data as executable markup.
use super::*;
use crate::agent_queries::{AgentQuery, CANCELLED_BY_USER};
use agent_client_protocol::schema::v1::{
    ContentBlock, PlanEntryStatus, ToolCallContent, ToolCallStatus, ToolCallUpdate,
};
use serde_json::Value;

#[derive(Default)]
pub(super) struct Activity {
    id: Option<String>,
    /// The agent query it runs.
    pub query: Option<u64>,
    pub title: String,
    pub status: &'static str,
    input: String,
    output: String,
    expanded: bool,
}

fn bounded(mut text: String) -> String {
    if text.len() > 8192 {
        text.truncate(text.floor_char_boundary(8192));
        text.push_str("\n… truncated");
    }
    text
}

fn pretty(value: &Value) -> String {
    bounded(serde_json::to_string_pretty(value).unwrap_or_default())
}

impl Activity {
    pub fn mcp(name: String, operation: &mcp::Operation) -> Self {
        let value = serde_json::to_value(operation).unwrap_or_default();
        Self {
            title: format!("Kuery · {name}"),
            input: pretty(&value["arguments"]),
            status: "Running",
            ..Default::default()
        }
    }

    pub fn finish(&mut self, answer: &mcp::Answer) {
        match answer {
            Ok(result) => {
                self.status = "Done";
                self.output = pretty(result);
            }
            Err(message) if message == CANCELLED_BY_USER => {
                self.status = "Cancelled";
                self.output = message.clone();
            }
            Err(message) => {
                self.status = "Failed";
                self.output = bounded(message.clone());
            }
        }
    }
}

impl Turn {
    pub fn stop_tools(&mut self) {
        for tool in &mut self.tools {
            if matches!(tool.status, "Running" | "Pending") {
                tool.status = "Stopped";
            }
        }
    }

    pub fn update_tool(&mut self, update: ToolCallUpdate) {
        let id = update.tool_call_id.0.to_string();
        let fields = update.fields;
        let index = self
            .tools
            .iter()
            .position(|call| call.id.as_ref() == Some(&id))
            .unwrap_or_else(|| {
                self.tools.push(Activity {
                    id: Some(id),
                    title: "Agent tool".into(),
                    status: "Pending",
                    ..Default::default()
                });
                self.tools.len() - 1
            });
        let call = &mut self.tools[index];
        if let Some(title) = fields.title.or(fields.name) {
            call.title = bounded(title);
        }
        if let Some(status) = fields.status {
            call.status = match status {
                ToolCallStatus::Completed => "Done",
                ToolCallStatus::Failed => "Failed",
                ToolCallStatus::InProgress => "Running",
                _ => "Pending",
            };
        }
        if let Some(input) = fields.raw_input {
            call.input = pretty(&input);
        }
        if let Some(output) = fields.raw_output {
            call.output = pretty(&output);
        } else if let Some(content) = fields.content {
            let text = content
                .into_iter()
                .filter_map(|item| match item {
                    ToolCallContent::Content(content) => match content.content {
                        ContentBlock::Text(t) => Some(t.text),
                        _ => None,
                    },
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            if !text.is_empty() {
                call.output = bounded(text);
            }
        }
    }

    pub fn activity(
        &self,
        turn: usize,
        queries: &Entity<AgentQueries>,
        cx: &mut Context<AgentPanel>,
    ) -> impl IntoElement {
        let calls = self.tools.iter().enumerate().map(|(i, call)| {
            // A stopped chat shows its calls as stopped at once.
            let live = call
                .query
                .filter(|_| call.status == "Running")
                .and_then(|id| queries.read(cx).get(id))
                .filter(|query| query.is_live());
            let cancel = live
                .filter(|query| query.can_cancel())
                .map(|query| query.id);
            let label = live.map_or(call.status, |query: &AgentQuery| query.state().label());
            let status = match call.status {
                "Failed" => theme::RED,
                "Done" => theme::GREEN,
                _ => theme::TEXT_SECONDARY,
            };
            let header = h_flex()
                .id(("call", i))
                .gap_2()
                .p_2()
                .cursor_pointer()
                .hover(|row| row.bg(color(theme::ACTIVE)))
                .child(if call.expanded { "▾" } else { "▸" })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(call.title.clone()),
                )
                .children(cancel.map(|id| {
                    chrome::pill_button(("call-cancel", i), "Cancel", false)
                        .flex_shrink_0()
                        .on_click(cx.listener(move |panel, _, _, cx| {
                            cx.stop_propagation();
                            panel
                                .queries
                                .update(cx, |queries, cx| queries.cancel(id, cx));
                        }))
                }))
                .child(div().flex_shrink_0().text_color(color(status)).child(label))
                .on_click(cx.listener(move |panel, _, _, cx| {
                    if let Some(call) = panel.turns.get_mut(turn).and_then(|t| t.tools.get_mut(i)) {
                        call.expanded = !call.expanded;
                        cx.notify();
                    }
                }));
            v_flex()
                .id(("activity", i))
                .bg(color(theme::GROUND))
                .rounded_md()
                .child(header)
                .when(call.expanded, |column| {
                    column.child(
                        v_flex()
                            .id("call-data")
                            .max_h(px(210.))
                            .overflow_y_scroll()
                            .p_2()
                            .gap_1()
                            .children(
                                [("Input", &call.input), ("Output", &call.output)]
                                    .into_iter()
                                    .map(|(name, text)| {
                                        v_flex()
                                            .flex_shrink_0()
                                            .child(
                                                div()
                                                    .text_color(color(theme::TEXT_SECONDARY))
                                                    .child(name),
                                            )
                                            .child(
                                                div()
                                                    .font_family(crate::assets::MONO_FAMILY)
                                                    .child(if text.is_empty() {
                                                        "—".to_string()
                                                    } else {
                                                        text.clone()
                                                    }),
                                            )
                                    }),
                            ),
                    )
                })
        });
        v_flex()
            .id(("turn-activity", turn))
            .gap_1()
            .when_some(self.plan.as_ref(), |column, plan| {
                let done = plan
                    .entries
                    .iter()
                    .filter(|e| e.status == PlanEntryStatus::Completed)
                    .count();
                column
                    .child(
                        div()
                            .text_color(color(theme::TEXT_SECONDARY))
                            .child(format!("Plan · {done}/{}", plan.entries.len())),
                    )
                    .children(plan.entries.iter().map(|entry| {
                        let (mark, tone) = match entry.status {
                            PlanEntryStatus::Completed => ("✓", theme::GREEN),
                            PlanEntryStatus::InProgress => ("●", theme::ACCENT),
                            _ => ("○", theme::TEXT_SECONDARY),
                        };
                        h_flex()
                            .items_start()
                            .gap_2()
                            .child(div().text_color(color(tone)).child(mark))
                            .child(div().min_w_0().flex_1().child(entry.content.clone()))
                    }))
            })
            .children(calls)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tool_updates_keep_inputs_and_bound_output_at_utf8_boundaries() {
        let mut turn = Turn::default();
        for event in [
            json!({"toolCallId":"1", "title":"Read SQL", "status":"in_progress", "rawInput":{"index":1}}),
            json!({"toolCallId":"2", "title":"Plan"}),
            json!({"toolCallId":"1", "status":"completed", "rawOutput":"á".repeat(5000)}),
        ] {
            turn.update_tool(serde_json::from_value(event).unwrap());
        }
        turn.stop_tools();
        assert_eq!(turn.tools.len(), 2);
        let first = &turn.tools[0];
        assert_eq!(first.title, "Read SQL");
        assert_eq!(first.status, "Done");
        assert!(first.input.contains("index"));
        assert!(first.output.ends_with("… truncated"));
        assert_eq!(turn.tools[1].status, "Stopped");
    }
}
