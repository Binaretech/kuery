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

/// How a call or a step of the plan goes, as an icon.
fn mark(status: &str) -> impl IntoElement {
    let icon = |name: IconName, tone: u32| {
        Icon::new(name)
            .size(px(13.))
            .text_color(color(tone))
            .into_any_element()
    };
    h_flex()
        .size(px(14.))
        .flex_shrink_0()
        .justify_center()
        .child(match status {
            "Done" => icon(IconName::Check, theme::TEXT_TERTIARY),
            "Failed" | "Timed out" => icon(IconName::CircleX, theme::RED),
            "Cancelled" | "Stopped" => icon(IconName::Ban, theme::TEXT_TERTIARY),
            "Waiting for approval" => chrome::dot(theme::AMBER).into_any_element(),
            "Planned" => div()
                .size(px(6.))
                .rounded_full()
                .border_1()
                .border_color(color(theme::TEXT_TERTIARY))
                .into_any_element(),
            _ => chrome::dot(theme::ACCENT).into_any_element(),
        })
}

fn pretty(value: &Value) -> String {
    bounded(serde_json::to_string_pretty(value).unwrap_or_default())
}

impl Activity {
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

    /// Lists a call that arrived at Kuery and gives its number. It takes the
    /// row of the agent's own report of it, if there is one.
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

    /// `6 steps · 1 failed`.
    fn steps(&self) -> String {
        use std::fmt::Write as _;
        let mut text = format!("{} steps", self.tools.len());
        for (status, name) in [
            ("Failed", "failed"),
            ("Cancelled", "cancelled"),
            ("Stopped", "stopped"),
        ] {
            let count = self.tools.iter().filter(|t| t.status == status).count();
            if count > 0 {
                let _ = write!(text, " · {count} {name}");
            }
        }
        text
    }

    /// Whether its calls are behind one line: many of them, once it ended.
    fn folds(&self, running: bool) -> bool {
        !running && self.tools.len() > 3
    }

    pub fn activity(
        &self,
        turn: usize,
        running: bool,
        queries: &Entity<AgentQueries>,
        cx: &mut Context<AgentPanel>,
    ) -> impl IntoElement {
        let folds = self.folds(running);
        let shown = if folds && !self.steps_open {
            0
        } else {
            self.tools.len()
        };
        let calls = self.tools.iter().enumerate().take(shown).map(|(i, call)| {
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
            let tone = match label {
                "Failed" | "Timed out" => theme::RED,
                "Waiting for approval" => theme::AMBER,
                _ => theme::TEXT_TERTIARY,
            };
            let header = h_flex()
                .id(("call", i))
                .pressable(format!("{}, {label}", call.label()))
                .min_h(px(26.))
                .gap_2()
                .px_1()
                .rounded(px(5.))
                .cursor_pointer()
                .text_color(color(theme::TEXT_SECONDARY))
                .hover(|row| row.bg(color(theme::ACTIVE)))
                .child(mark(label))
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
                .when(label != "Done", |row| {
                    row.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.))
                            .text_color(color(tone))
                            .child(label),
                    )
                })
                .child(chevron(call.expanded))
                .on_click(cx.listener(move |panel, _, _, cx| {
                    if let Some(call) = panel.turns.get_mut(turn).and_then(|t| t.tools.get_mut(i)) {
                        call.expanded = !call.expanded;
                        cx.notify();
                    }
                }));
            v_flex()
                .id(("activity", i))
                .child(header)
                .when(call.expanded, |column| {
                    column.child(
                        v_flex()
                            .id("call-data")
                            .max_h(px(210.))
                            .overflow_y_scroll()
                            .mt_1()
                            .mb_2()
                            .p_2()
                            .gap_2()
                            .rounded(px(8.))
                            .bg(color(theme::GROUND))
                            .text_size(px(12.))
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
                        section_title("Plan", None)
                            .child(note(format!("{done} of {}", plan.entries.len()))),
                    )
                    .children(plan.entries.iter().map(|entry| {
                        let (status, tone) = match entry.status {
                            PlanEntryStatus::Completed => ("Done", theme::TEXT_TERTIARY),
                            PlanEntryStatus::InProgress => ("Running", theme::TEXT),
                            _ => ("Planned", theme::TEXT_SECONDARY),
                        };
                        h_flex()
                            .items_start()
                            .gap_2()
                            .px_1()
                            .text_color(color(tone))
                            .child(div().pt(px(3.)).child(mark(status)))
                            .child(div().min_w_0().flex_1().child(entry.content.clone()))
                    }))
            })
            .when(folds, |column| {
                let steps = self.steps();
                column.child(
                    h_flex()
                        .id("steps")
                        .pressable(steps.clone())
                        .min_h(px(26.))
                        .gap_2()
                        .px_1()
                        .rounded(px(5.))
                        .cursor_pointer()
                        .text_color(color(theme::TEXT_SECONDARY))
                        .hover(|row| row.bg(color(theme::ACTIVE)))
                        .child(chevron(self.steps_open))
                        .child(steps)
                        .on_click(cx.listener(move |panel, _, _, cx| {
                            if let Some(turn) = panel.turns.get_mut(turn) {
                                turn.steps_open = !turn.steps_open;
                                cx.notify();
                            }
                        })),
                )
            })
            .children(calls)
    }
}

fn chevron(open: bool) -> Icon {
    Icon::new(if open {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    })
    .size(px(12.))
    .flex_shrink_0()
    .text_color(color(theme::TEXT_TERTIARY))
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

    #[test]
    fn many_steps_fold_when_the_turn_ends_and_say_what_failed() {
        let mut turn = Turn::default();
        for id in 0..3 {
            report(
                &mut turn,
                json!({"toolCallId":id.to_string(), "title":"Read", "status":"completed"}),
            );
        }
        assert!(!turn.folds(false), "three fit as they are");
        report(
            &mut turn,
            json!({"toolCallId":"3", "title":"Read", "status":"failed"}),
        );
        report(
            &mut turn,
            json!({"toolCallId":"4", "title":"Read", "status":"in_progress"}),
        );
        assert!(!turn.folds(true), "in view while the agent works");
        turn.stop_tools();
        assert!(turn.folds(false));
        assert_eq!(turn.steps(), "5 steps · 1 failed · 1 stopped");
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
