//! Activity belongs to a single turn. Never render tool data as executable markup.
use super::*;
use crate::agent_queries::AgentQuery;
use crate::chrome::Pressable as _;
use agent_client_protocol::schema::v1::{
    ContentBlock, PlanEntryStatus, ToolCallContent, ToolCallStatus, ToolCallUpdate,
};
use serde_json::{Value, json};

#[derive(Default)]
pub(super) struct Activity {
    /// The agent's name for the call, once the agent reported it.
    id: Option<String>,
    /// Kuery's number for the call, once it arrived here. From then on Kuery
    /// knows better than the agent how it goes.
    call: Option<u64>,
    /// The agent query it runs.
    pub query: Option<u64>,
    /// The tool of Kuery's it calls.
    tool: Option<String>,
    arguments: Option<Value>,
    /// The agent's own title, for any other tool.
    title: String,
    wording: Option<Wording>,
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
    /// What the row says.
    pub fn label(&self) -> &str {
        match &self.wording {
            Some(wording) if self.status == "Done" => &wording.done,
            Some(wording) => &wording.doing,
            None => &self.title,
        }
    }

    fn is_open(&self) -> bool {
        matches!(self.status, "Running" | "Pending")
    }

    /// Takes a call the agent reported to one of Kuery's tools. Arguments may
    /// come later, or in pieces.
    fn reported(&mut self, tool: String, arguments: Option<Value>) {
        if let Some(arguments) = arguments.or(self.arguments.take()) {
            let call = json!({"name": tool, "arguments": arguments});
            self.wording = serde_json::from_value(call)
                .ok()
                .map(|operation| wording::describe(&operation, None));
            self.arguments = Some(arguments);
        }
        self.wording.get_or_insert_with(|| wording::unknown(&tool));
        self.tool = Some(tool);
    }

    /// Whether the agent's report `self` is about the call `other`, as far as
    /// the report tells.
    fn is_about(&self, other: &Activity) -> bool {
        self.call.is_none()
            && self.tool.is_some()
            && self.tool == other.tool
            && match &self.arguments {
                Some(Value::Object(known)) if !known.is_empty() => {
                    self.arguments == other.arguments
                }
                _ => true,
            }
    }

    /// The parts of the call to show when it is open: its SQL as written, and
    /// the rest of what it got and gave.
    fn details(&self) -> Vec<(&'static str, String)> {
        let mut details = Vec::new();
        let Some(tool) = &self.tool else {
            return vec![
                ("Input", self.input.clone()),
                ("Output", self.output.clone()),
            ];
        };
        details.push(("Tool", tool.clone()));
        let mut rest = self.arguments.clone().unwrap_or_default();
        if let Some(fields) = rest.as_object_mut() {
            for (field, name) in [("original_sql", "Original SQL"), ("sql", "SQL")] {
                if let Some(Value::String(sql)) = fields.get(field) {
                    details.push((name, bounded(sql.clone())));
                    fields.shift_remove(field);
                }
            }
            if !fields.is_empty() {
                details.push(("Input", pretty(&rest)));
            }
        }
        details.push(("Output", self.output.clone()));
        details
    }

    pub fn finish(&mut self, answer: &mcp::Answer, cancelled: bool) {
        match answer {
            Ok(result) => {
                self.status = "Done";
                self.output = pretty(result);
            }
            Err(message) if cancelled => {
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
            if tool.is_open() {
                tool.status = "Stopped";
            }
        }
    }

    /// Lists a call that arrived at Kuery, in the row of the agent's own
    /// report of it if there is one, and gives its number. `tab` is the title
    /// of the tab it names.
    pub fn start_call(
        &mut self,
        tool: String,
        operation: &mcp::Operation,
        tab: Option<&str>,
    ) -> u64 {
        self.calls += 1;
        let mut value = serde_json::to_value(operation).unwrap_or_default();
        let mut started = Activity {
            call: Some(self.calls),
            tool: Some(tool),
            arguments: Some(value["arguments"].take()),
            wording: Some(wording::describe(operation, tab)),
            status: "Running",
            ..Default::default()
        };
        // One with the same arguments, or else one that has none yet.
        let reported = |exact: bool| {
            self.tools.iter().position(|call| {
                call.is_open()
                    && call.is_about(&started)
                    && (!exact || call.arguments == started.arguments)
            })
        };
        match reported(true).or_else(|| reported(false)) {
            Some(index) => {
                let row = &mut self.tools[index];
                started.id = row.id.take();
                started.expanded = row.expanded;
                *row = started;
            }
            None => self.tools.push(started),
        }
        self.calls
    }

    pub fn call_mut(&mut self, call: u64) -> Option<&mut Activity> {
        self.tools.iter_mut().find(|row| row.call == Some(call))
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
        let status = fields.status.map(|status| match status {
            ToolCallStatus::Completed => "Done",
            ToolCallStatus::Failed => "Failed",
            ToolCallStatus::InProgress => "Running",
            _ => "Pending",
        });
        if call.call.is_some() {
            // The agent may give up on a call that Kuery never answered.
            if let Some(status @ ("Done" | "Failed")) = status
                && call.is_open()
            {
                call.status = status;
            }
            return;
        }
        if let Some(status) = status {
            call.status = status;
        }
        // Codex wraps the arguments with the server and the tool.
        let input = match fields.raw_input {
            Some(Value::Object(mut input))
                if input.get("server").is_some_and(|server| server == "kuery")
                    && input.contains_key("arguments") =>
            {
                input.remove("arguments")
            }
            input => input,
        };
        let tool = [&fields.name, &fields.title]
            .into_iter()
            .flatten()
            .find_map(|name| mcp::reported_tool(name))
            .or(call.tool.clone());
        if let Some(title) = fields.title.or(fields.name) {
            call.title = bounded(title);
        }
        if let Some(input) = &input {
            call.input = pretty(input);
        }
        if let Some(tool) = tool {
            call.reported(tool, input.filter(|input| !input.is_null()));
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
        // The call itself may have arrived before the agent's report.
        let report = &self.tools[index];
        let arrived = self
            .tools
            .iter()
            .position(|call| call.call.is_some() && call.id.is_none() && report.is_about(call));
        if let Some(arrived) = arrived {
            let report = self.tools.remove(index);
            let arrived = arrived - usize::from(arrived > index);
            let call = &mut self.tools[arrived];
            call.id = report.id;
            call.expanded |= report.expanded;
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
                .pressable(call.label().to_owned())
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
                        .child(call.label().to_owned()),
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
                            .children(call.details().into_iter().map(|(name, text)| {
                                v_flex()
                                    .flex_shrink_0()
                                    .child(
                                        div().text_color(color(theme::TEXT_SECONDARY)).child(name),
                                    )
                                    .child(div().font_family(crate::assets::MONO_FAMILY).child(
                                        if text.is_empty() {
                                            "Empty".to_string()
                                        } else {
                                            text
                                        },
                                    ))
                            })),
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
        assert_eq!(first.label(), "Read SQL");
        assert_eq!(first.status, "Done");
        assert!(first.input.contains("index"));
        assert!(first.output.ends_with("… truncated"));
        assert_eq!(turn.tools[1].status, "Stopped");
    }

    fn query(sql: &str) -> mcp::Operation {
        mcp::Operation::QuerySql {
            connection: "shop".into(),
            sql: sql.into(),
        }
    }

    fn report(turn: &mut Turn, event: Value) {
        turn.update_tool(serde_json::from_value(event).unwrap());
    }

    #[test]
    fn a_call_the_agent_also_reports_is_listed_once() {
        let codex = |id: &str, sql: &str| {
            json!({"toolCallId":id, "title":"kuery: query_sql", "status":"in_progress",
                "rawInput":{"server":"kuery", "tool":"query_sql",
                    "arguments":{"connection":"shop", "sql":sql}}})
        };
        let mut turn = Turn::default();
        // Reported before it arrives, and after.
        report(&mut turn, codex("1", "select * from orders"));
        assert_eq!(turn.tools[0].label(), "Reading orders from shop");
        let first = turn.start_call("query_sql".into(), &query("select * from orders"), None);
        let second = turn.start_call("query_sql".into(), &query("select * from items"), None);
        report(&mut turn, codex("2", "select * from items"));
        assert_eq!(turn.tools.len(), 2);

        turn.call_mut(second)
            .unwrap()
            .finish(&Err("No.".into()), false);
        turn.call_mut(first)
            .unwrap()
            .finish(&Ok(json!({"rows":[]})), false);
        for id in ["1", "2"] {
            report(
                &mut turn,
                json!({"toolCallId":id, "status":"completed", "rawOutput":"theirs"}),
            );
        }
        let rows: Vec<_> = turn.tools.iter().map(|t| (t.label(), t.status)).collect();
        assert_eq!(
            rows,
            [
                ("Read orders from shop", "Done"),
                ("Reading items from shop", "Failed")
            ]
        );
        let details = turn.tools[0].details();
        assert_eq!(details[0], ("Tool", "query_sql".into()));
        assert_eq!(details[1], ("SQL", "select * from orders".into()));
        assert!(details[2].1.contains("shop"));
        assert!(details[3].1.contains("rows"));
    }

    #[test]
    fn a_report_can_get_its_arguments_late() {
        let mut turn = Turn::default();
        let title = "mcp__kuery__query_sql";
        report(
            &mut turn,
            json!({"toolCallId":"1", "title":title, "rawInput":{}}),
        );
        assert_eq!(turn.tools[0].label(), "Using query_sql");
        turn.start_call("query_sql".into(), &query("select * from orders"), None);
        assert_eq!(turn.tools.len(), 1);
        assert_eq!(turn.tools[0].label(), "Reading orders from shop");

        // A past chat has only the agent's reports.
        let mut past = Turn::default();
        report(
            &mut past,
            json!({"toolCallId":"1", "title":title, "status":"pending"}),
        );
        report(
            &mut past,
            json!({"toolCallId":"1", "status":"completed",
                "rawInput":{"connection":"shop", "sql":"select * from orders"}}),
        );
        assert_eq!(past.tools[0].label(), "Read orders from shop");
    }
}
