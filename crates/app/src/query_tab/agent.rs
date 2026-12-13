//! Explicit shortcuts populate an editable draft. They never start an agent or send a prompt.
use super::*;
use crate::context_menus::item;
use crate::results::RowMenu;

pub(crate) struct AgentDraft(pub Result<String, String>);
impl EventEmitter<AgentDraft> for QueryTab {}

impl QueryTab {
    pub(super) fn agent_explain(
        &mut self,
        _: &AgentExplain,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.draft_sql(
            "Explain this SQL step by step, including the output and any edge cases.",
            &self.sql_to_run(cx),
            cx,
        );
    }

    pub(super) fn agent_optimize(
        &mut self,
        _: &AgentOptimize,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.draft_sql("Optimize this SQL without changing the results. Explain the trade-offs and propose a replacement.", &self.sql_to_run(cx),cx);
    }

    pub(super) fn agent_fix(&mut self, _: &AgentFix, _: &mut Window, cx: &mut Context<Self>) {
        self.draft_sql(
            "Find errors in this SQL and propose a corrected replacement.",
            &self.sql_to_run(cx),
            cx,
        );
    }

    pub(super) fn agent_refactor(
        &mut self,
        _: &AgentRefactor,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.draft_sql(
            "Refactor this SQL for clarity. Propose a replacement that preserves the results.",
            &self.sql_to_run(cx),
            cx,
        );
    }

    fn draft_sql(&self, task: &str, sql: &str, cx: &mut Context<Self>) {
        let draft = if sql.trim().is_empty() {
            Err("Select SQL or move the cursor to a statement first.".into())
        } else {
            Ok(format!(
                "{task}\nDo not execute SQL.\n\n{} · {}\n```sql\n{sql}\n```",
                self.db.name,
                self.db.session.dialect().name
            ))
        };
        cx.emit(AgentDraft(draft));
    }

    pub(super) fn ask_error(&self, cx: &mut Context<Self>) {
        if let RunState::Failed(message) = &self.run {
            let task =
                format!("Explain this execution error and propose a fix.\n\nError: {message}\n");
            self.draft_sql(&task, &self.last_sql, cx);
        }
    }

    pub(super) fn ask_plan(&self, cx: &mut Context<Self>) {
        if let Some(plan) = self.agent_plan(cx) {
            let end = plan.floor_char_boundary(plan.len().min(64 * 1024));
            let note = if end < plan.len() { " (truncated)" } else { "" };
            let task = format!(
                "Identify bottlenecks in this plan. Distinguish estimates from measurements \
                 and suggest indexes with trade-offs.\n\nPlan{note}:\n```\n{}\n```\n",
                &plan[..end]
            );
            self.draft_sql(&task, &self.plan_sql, cx);
        }
    }

    pub(super) fn agent_row_menu(cx: &Context<Self>) -> RowMenu {
        let this = cx.weak_entity();
        Rc::new(move |menu, row, generation, cx| {
            let Some(tab) = this.upgrade() else {
                return menu;
            };
            let tab = tab.read(cx);
            if !matches!(tab.run, RunState::Done { .. }) {
                return menu;
            }
            let start = tab
                .row_anchor
                .filter(|(g, _)| *g == generation)
                .map(|(_, row)| row);
            let menu = menu.item(item("Add Row to Agent Chat", &this, move |tab, _, cx| {
                tab.attach_rows(generation, row, row, cx);
            }));
            let menu = if let Some(first) = start {
                menu.item(item(
                    format!(
                        "Add Rows {}–{} to Agent Chat",
                        first.min(row) + 1,
                        first.max(row) + 1
                    ),
                    &this,
                    move |tab, _, cx| {
                        tab.attach_rows(generation, first, row, cx);
                    },
                ))
            } else {
                menu
            };
            menu.item(item(
                "Start Agent Row Range Here",
                &this,
                move |tab, _, cx| {
                    tab.row_anchor = Some((generation, row));
                    cx.notify();
                },
            ))
        })
    }

    fn attach_rows(&mut self, generation: u64, first: usize, last: usize, cx: &mut Context<Self>) {
        self.row_anchor = None;
        let grid = self.table.read(cx).delegate();
        let draft = if generation != grid.generation() || !matches!(self.run, RunState::Done { .. })
        {
            Err("Results changed. Select the rows again.".into())
        } else {
            row_context(grid.shown(), first.min(last), first.max(last)).map(|data| {
                format!(
                    "Review these selected results from {}.\n```json\n{data}\n```",
                    self.db.name
                )
            })
        };
        cx.emit(AgentDraft(draft));
    }
}

fn row_context(set: &ResultSet, first: usize, last: usize) -> Result<String, String> {
    let columns = set.columns();
    if first > last || last >= set.rows() || last - first >= 100 || columns.len() > 128 {
        return Err("Choose up to 100 rows and 128 columns.".into());
    }
    let mut bytes = columns.iter().map(String::len).sum::<usize>();
    let mut rows = Vec::new();
    for row in first..=last {
        let values: Vec<_> = (0..columns.len())
            .map(|col| set.cell(row, col).flatten())
            .collect();
        bytes += values.iter().flatten().map(|s| s.len()).sum::<usize>();
        if bytes > 65536 {
            return Err("Selected rows exceed 64 KiB.".into());
        }
        rows.push(values);
    }
    let data = serde_json::json!({"columns":columns, "rows":rows}).to_string();
    if data.len() > 65536 {
        return Err("Selected rows exceed 64 KiB.".into());
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuery_core::result_set::BatchBuilder;
    #[test]
    fn only_the_chosen_rows_reach_the_draft() {
        let mut set = ResultSet::new(vec!["name".into()]);
        let mut batch = BatchBuilder::new(1, 4);
        for value in [Some("private"), None, Some("café"), Some("other")] {
            batch.push_row(|_| value);
        }
        set.push(batch.finish());
        let data: serde_json::Value =
            serde_json::from_str(&row_context(&set, 1, 2).unwrap()).unwrap();
        assert_eq!(data["rows"], serde_json::json!([[null], ["café"]]));
        assert!(row_context(&set, 1, 4).is_err());
    }
}
