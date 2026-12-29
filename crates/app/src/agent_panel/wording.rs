//! What a tool call does, in words for the user. The call's own data stays
//! one click away.
use std::collections::HashSet;
use std::ops::ControlFlow;

use sqlparser::ast::{ObjectName, Query, Visit as _, Visitor};
use sqlparser::dialect::GenericDialect;
use sqlparser::parser::Parser;

use crate::mcp::Operation;

/// The same action while it happens and once it is done.
pub(super) struct Wording {
    pub doing: String,
    pub done: String,
}

fn wording(doing: &str, done: &str, what: impl AsRef<str>) -> Wording {
    let what = what.as_ref();
    Wording {
        doing: format!("{doing} {what}"),
        done: format!("{done} {what}"),
    }
}

/// For a call to `tool` whose arguments are not known, or not yet.
pub(super) fn unknown(tool: &str) -> Wording {
    wording("Using", "Used", tool)
}

/// `tab` is the title of the tab the operation names, if it is open.
pub(super) fn describe(operation: &Operation, tab: Option<&str>) -> Wording {
    use Operation::*;
    let tab = || match tab {
        Some(title) => format!("“{title}”"),
        None => "a tab".into(),
    };
    match operation {
        ListConnections {} => wording("Looking at", "Looked at", "your connections"),
        ListSchemas { connection } => wording(
            "Looking at",
            "Looked at",
            format!("the schemas in {connection}"),
        ),
        ListTables { connection, schema } => wording(
            "Looking at",
            "Looked at",
            format!("the tables in {schema} on {connection}"),
        ),
        DescribeTable { table, .. } => {
            wording("Looking at", "Looked at", format!("the columns of {table}"))
        }
        ListIndexes(args) => wording(
            "Looking at",
            "Looked at",
            format!("the indexes of {}", args.table),
        ),
        ListConstraints(args) => wording(
            "Looking at",
            "Looked at",
            format!("the constraints of {}", args.table),
        ),
        GetRelationships(args) => wording(
            "Looking at",
            "Looked at",
            format!("the tables related to {}", args.table),
        ),
        GetTableStats(args) => {
            wording("Checking", "Checked", format!("the size of {}", args.table))
        }
        GetTableDdl(args) => wording(
            "Reading",
            "Read",
            format!("the definition of {}", args.table),
        ),
        CompareSchemas {
            source_connection,
            source_schema,
            target_connection,
            target_schema,
            ..
        } => wording(
            "Comparing",
            "Compared",
            format!(
                "{source_schema} on {source_connection} with {target_schema} on {target_connection}"
            ),
        ),
        ProposeMigration { connection, .. } => wording(
            "Proposing",
            "Proposed",
            format!("a migration for {connection}"),
        ),
        ReadEditor {} => wording("Reading", "Read", "the SQL in your editor"),
        ReadResults {} => wording("Reading", "Read", "the results on screen"),
        ProposeEdit { .. } => wording("Suggesting", "Suggested", "an edit to your SQL"),
        OpenQuery { connection, sql } => wording(
            "Opening",
            "Opened",
            format!("{} in a new tab", a_query(connection, sql)),
        ),
        OpenDiagram { schema, .. } => {
            wording("Opening", "Opened", format!("the diagram of {schema}"))
        }
        OpenTable(args) => wording("Opening", "Opened", format!("the table {}", args.table)),
        ListTabs {} => wording("Looking at", "Looked at", "your open tabs"),
        ShowTab { .. } => wording("Switching to", "Switched to", tab()),
        ReadTab { .. } => wording("Reading", "Read", tab()),
        WriteTab { .. } => wording("Writing SQL in", "Wrote SQL in", tab()),
        RunTab { .. } => wording("Running the query in", "Ran the query in", tab()),
        CloseTab { .. } => wording("Closing", "Closed", tab()),
        QuerySql { connection, sql } => match tables(sql) {
            Some(tables) => wording("Reading", "Read", format!("{tables} from {connection}")),
            None => wording("Running", "Ran", format!("a query on {connection}")),
        },
        ExplainQuery { connection, sql } => wording(
            "Checking",
            "Checked",
            format!("the plan of {}", a_query(connection, sql)),
        ),
        ExplainAnalyze { connection, sql } => {
            wording("Measuring", "Measured", a_query(connection, sql))
        }
        RequestWrite { connection, sql } => wording(
            "Requesting",
            "Requested",
            match tables(sql) {
                Some(tables) => format!("a change to {tables} on {connection}"),
                None => format!("a change on {connection}"),
            },
        ),
        OpenStudio {} => wording("Opening", "Opened", "Visualize"),
        VisualizeQuery { connection, sql } => wording(
            "Loading",
            "Loaded",
            format!("{} into Visualize", a_query(connection, sql)),
        ),
        AddDashboardQuery {
            connection, sql, ..
        } => wording(
            "Adding",
            "Added",
            format!("{} to the dashboard", a_query(connection, sql)),
        ),
        CrossDashboardQueries { sql, .. } => wording(
            "Combining",
            "Combined",
            tables(sql).unwrap_or_else(|| "the dashboard’s queries".into()),
        ),
        ReadStudio {} => wording("Reading", "Read", "the chart on screen"),
        ProposeStudioView { .. } => wording("Suggesting", "Suggested", "a chart"),
        // Never tool calls.
        AgentPermission(_) | AttachPlan | AttachHistory => unknown(operation.need().0),
    }
}

fn a_query(connection: &str, sql: &str) -> String {
    match tables(sql) {
        Some(tables) => format!("a query on {tables}"),
        None => format!("a query on {connection}"),
    }
}

/// The tables `sql` names, such as `orders, customers and 2 more`.
fn tables(sql: &str) -> Option<String> {
    #[derive(Default)]
    struct Names {
        tables: Vec<String>,
        /// Names a `WITH` gives to its queries.
        aliases: HashSet<String>,
    }
    impl Visitor for Names {
        type Break = ();

        fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
            let with = query.with.iter().flat_map(|with| &with.cte_tables);
            self.aliases
                .extend(with.map(|cte| cte.alias.name.value.to_lowercase()));
            ControlFlow::Continue(())
        }

        fn pre_visit_relation(&mut self, name: &ObjectName) -> ControlFlow<()> {
            if let Some(table) = name.0.last().and_then(|part| part.as_ident()) {
                let qualified = name.0.len() > 1;
                let known = self.tables.contains(&table.value);
                if !known && (qualified || !self.aliases.contains(&table.value.to_lowercase())) {
                    self.tables.push(table.value.clone());
                }
            }
            ControlFlow::Continue(())
        }
    }
    let mut names = Names::default();
    let _ = Parser::parse_sql(&GenericDialect {}, sql)
        .ok()?
        .visit(&mut names);
    match names.tables.as_slice() {
        [] => None,
        [one] => Some(one.clone()),
        [one, two] => Some(format!("{one} and {two}")),
        [one, two, three] => Some(format!("{one}, {two} and {three}")),
        [one, two, rest @ ..] => Some(format!("{one}, {two} and {} more", rest.len())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn done(sql: &str) -> String {
        let query = Operation::QuerySql {
            connection: "shop".into(),
            sql: sql.into(),
        };
        describe(&query, None).done
    }

    #[test]
    fn a_query_is_told_by_the_tables_it_reads() {
        for (sql, expected) in [
            ("select * from public.orders", "Read orders from shop"),
            (
                "select * from orders o join customers c on c.id = o.customer where o.id in \
                 (select id from orders)",
                "Read orders and customers from shop",
            ),
            (
                "with recent as (select * from orders) select * from recent",
                "Read orders from shop",
            ),
            (
                "select * from a, b, c, d, e",
                "Read a, b and 3 more from shop",
            ),
            ("select 1", "Ran a query on shop"),
            ("not sql", "Ran a query on shop"),
        ] {
            assert_eq!(done(sql), expected, "{sql}");
        }
    }

    /// No tool shows its own name to the user.
    #[test]
    fn every_tool_has_words() {
        for tool in crate::mcp::tools() {
            let mut arguments = serde_json::Map::new();
            for field in tool.input_schema["required"].as_array().unwrap() {
                arguments.insert(field.as_str().unwrap().into(), "x".into());
            }
            let call = serde_json::json!({"name": tool.name, "arguments": arguments});
            let words = describe(&serde_json::from_value(call).unwrap(), None);
            for text in [&words.doing, &words.done] {
                assert!(!text.contains('_'), "{}: {text}", tool.name);
            }
        }
    }
}
