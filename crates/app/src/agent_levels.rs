//! What agents may do through Kuery's tools on each shared connection.
//!
//! The user picks one [`Level`] per connection. Kuery looks it up on every
//! call, and again after anything that waits, so a change applies at once.

use std::cell::RefCell;
use std::rc::Rc;

use crate::connection::{Db, SessionKey};
use crate::mcp::Operation;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Level {
    /// Catalog metadata only.
    Structure,
    /// Every query waits for the user's yes.
    Ask,
    /// Reads run on their own. No writes.
    #[default]
    Read,
    /// As [`Level::Read`], and each write waits for the user's yes.
    Write,
}

/// What a tool does with the connections it names or the tab it reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// Reads metadata, or only shows the user something.
    Structure,
    /// Takes SQL, plans or rows the user has in a tab or in the history.
    Shown,
    /// A plan without running the query. Plans can hold literal values.
    Estimate,
    /// Runs a query and returns rows.
    Query,
    /// Runs a query to measure its plan.
    Measure,
    Write,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    Allow,
    /// Kuery asks the user each time.
    Ask,
    Refuse,
}

impl Level {
    pub const ALL: [Level; 4] = [Level::Structure, Level::Ask, Level::Read, Level::Write];

    pub fn label(self) -> &'static str {
        match self {
            Level::Structure => "Structure only",
            Level::Ask => "Ask before each read",
            Level::Read => "Read only",
            Level::Write => "Write with approval",
        }
    }

    pub fn explanation(self) -> &'static str {
        match self {
            Level::Structure => "Schemas, tables and keys. No data, SQL, plans or writes.",
            Level::Ask => "Structure freely. You approve every query. No writes.",
            Level::Read => "Structure and queries freely. No writes.",
            Level::Write => {
                "As Read only, and you approve every write. Production must also be unlocked."
            }
        }
    }

    /// Its name in the settings file and in `list_connections`.
    pub fn name(self) -> &'static str {
        match self {
            Level::Structure => "structure_only",
            Level::Ask => "ask_before_each_read",
            Level::Read => "read_only",
            Level::Write => "write_with_approval",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|level| level.name() == name)
    }

    pub fn rule(self, need: Need) -> Rule {
        match (need, self) {
            (Need::Structure, _) => Rule::Allow,
            (_, Level::Structure) => Rule::Refuse,
            (Need::Shown | Need::Estimate, _) => Rule::Allow,
            (Need::Query, Level::Ask) => Rule::Ask,
            (Need::Query, _) => Rule::Allow,
            (Need::Measure, _) => Rule::Ask,
            (Need::Write, Level::Write) => Rule::Ask,
            (Need::Write, _) => Rule::Refuse,
        }
    }

    /// What the agent is told when the level stands in the way of `tool`.
    pub fn refusal(self, connection: &str, tool: &str, need: Need) -> String {
        let label = self.label();
        match self.rule(need) {
            Rule::Refuse => format!(
                "The user set {connection} to \"{label}\" for agents, which does not allow {tool}. \
                 Only the user can change it, in Permissions in Kuery."
            ),
            _ => format!(
                "The user set {connection} to \"{label}\" for agents, so {tool} needs their \
                 approval. Request it again and they will be asked."
            ),
        }
    }
}

impl Operation {
    /// The tool's name, and what it needs from its connections.
    pub fn need(&self) -> (&'static str, Need) {
        use Operation::*;
        match self {
            AgentPermission(operation) => operation.need(),
            AttachPlan => ("the plan", Need::Shown),
            AttachHistory => ("the history", Need::Shown),
            ListConnections {} => ("list_connections", Need::Structure),
            ListSchemas { .. } => ("list_schemas", Need::Structure),
            ListTables { .. } => ("list_tables", Need::Structure),
            DescribeTable { .. } => ("describe_table", Need::Structure),
            ListIndexes(_) => ("list_indexes", Need::Structure),
            ListConstraints(_) => ("list_constraints", Need::Structure),
            GetRelationships(_) => ("get_relationships", Need::Structure),
            GetTableStats(_) => ("get_table_stats", Need::Structure),
            GetTableDdl(_) => ("get_table_ddl", Need::Structure),
            CompareSchemas { .. } => ("compare_schemas", Need::Structure),
            // These show the agent's own SQL to the user and run nothing.
            ProposeMigration { .. } => ("propose_migration", Need::Structure),
            OpenQuery { .. } => ("open_query", Need::Structure),
            OpenDiagram { .. } => ("open_diagram", Need::Structure),
            ListTabs {} => ("list_tabs", Need::Structure),
            ShowTab { .. } => ("show_tab", Need::Structure),
            WriteTab { .. } => ("write_tab", Need::Structure),
            CloseTab { .. } => ("close_tab", Need::Structure),
            ReadTab { .. } => ("read_tab", Need::Shown),
            ReadEditor {} => ("read_editor", Need::Shown),
            ReadResults {} => ("read_results", Need::Shown),
            ProposeEdit { .. } => ("propose_edit", Need::Shown),
            OpenStudio {} => ("open_studio", Need::Shown),
            ReadStudio {} => ("read_studio", Need::Shown),
            CrossDashboardQueries { .. } => ("cross_dashboard_queries", Need::Shown),
            ProposeStudioView { .. } => ("propose_studio_view", Need::Shown),
            ExplainQuery { .. } => ("explain_query", Need::Estimate),
            QuerySql { .. } => ("query_sql", Need::Query),
            VisualizeQuery { .. } => ("visualize_query", Need::Query),
            AddDashboardQuery { .. } => ("add_dashboard_query", Need::Query),
            OpenTable(_) => ("open_table", Need::Query),
            RunTab { .. } => ("run_tab", Need::Query),
            ExplainAnalyze { .. } => ("explain_analyze", Need::Measure),
            RequestWrite { .. } => ("request_write", Need::Write),
        }
    }

    /// The tab it names. Its connection counts as one it names too.
    pub fn tab(&self) -> Option<&str> {
        use Operation::*;
        match self {
            AgentPermission(operation) => operation.tab(),
            ShowTab { tab }
            | ReadTab { tab }
            | WriteTab { tab, .. }
            | RunTab { tab }
            | CloseTab { tab } => Some(tab),
            _ => None,
        }
    }

    /// The connections it names.
    pub fn connections(&self) -> Vec<&str> {
        use Operation::*;
        match self {
            AgentPermission(operation) => operation.connections(),
            AttachPlan
            | AttachHistory
            | ListConnections {}
            | ReadEditor {}
            | ReadResults {}
            | ProposeEdit { .. }
            | OpenStudio {}
            | ReadStudio {}
            | CrossDashboardQueries { .. }
            | ProposeStudioView { .. }
            | ListTabs {}
            | ShowTab { .. }
            | ReadTab { .. }
            | WriteTab { .. }
            | RunTab { .. }
            | CloseTab { .. } => Vec::new(),
            ListSchemas { connection }
            | ListTables { connection, .. }
            | DescribeTable { connection, .. }
            | ProposeMigration { connection, .. }
            | OpenQuery { connection, .. }
            | OpenDiagram { connection, .. }
            | QuerySql { connection, .. }
            | VisualizeQuery { connection, .. }
            | AddDashboardQuery { connection, .. }
            | ExplainQuery { connection, .. }
            | ExplainAnalyze { connection, .. }
            | RequestWrite { connection, .. } => vec![connection],
            ListIndexes(args)
            | ListConstraints(args)
            | GetRelationships(args)
            | GetTableStats(args)
            | GetTableDdl(args)
            | OpenTable(args) => vec![&args.connection],
            CompareSchemas {
                source_connection,
                target_connection,
                ..
            } => vec![source_connection, target_connection],
        }
    }
}

/// The connections one conversation shares, each with its level now. Clones
/// see every change.
#[derive(Clone, Default)]
pub struct Grants(Rc<RefCell<Vec<(SessionKey, Level)>>>);

impl Grants {
    pub fn new(grants: impl IntoIterator<Item = (SessionKey, Level)>) -> Self {
        Self(Rc::new(RefCell::new(grants.into_iter().collect())))
    }

    /// The level of a shared connection.
    pub fn level(&self, db: &Db) -> Option<Level> {
        let grants = self.0.borrow();
        let grant = grants.iter().find(|(key, _)| key.matches(db));
        grant.map(|(_, level)| *level)
    }

    /// [`Self::level`] of the connection behind `key`, open or not.
    pub fn level_of(&self, key: &SessionKey) -> Option<Level> {
        let grants = self.0.borrow();
        let grant = grants.iter().find(|(other, _)| other == key);
        grant.map(|(_, level)| *level)
    }

    /// Shares a connection at `level`.
    pub fn share(&self, db: &Db, level: Level) {
        self.unshare(db);
        self.0.borrow_mut().push((db.session_key(), level));
    }

    pub fn unshare(&self, db: &Db) {
        self.0.borrow_mut().retain(|(key, _)| !key.matches(db));
    }

    /// Changes the level of a connection already shared.
    pub fn set(&self, db: &Db, level: Level) {
        for grant in self.0.borrow_mut().iter_mut() {
            if grant.0.matches(db) {
                grant.1 = level;
            }
        }
    }

    pub fn shares(&self, db: &Db) -> bool {
        self.level(db).is_some()
    }

    /// Whether `tool` may go on, and if it has to ask first.
    pub fn check(&self, db: &Db, (tool, need): (&'static str, Need)) -> Result<Rule, String> {
        let level = self
            .level(db)
            .ok_or("Choose a connected SQL database from list_connections.")?;
        match level.rule(need) {
            Rule::Refuse => Err(level.refusal(&db.name, tool, need)),
            rule => Ok(rule),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every tool Kuery offers, against every level.
    #[test]
    fn each_level_rules_on_every_tool() {
        use Rule::*;
        let expected = |name: &str| match name {
            "query_sql" | "visualize_query" | "add_dashboard_query" | "open_table" | "run_tab" => {
                [Refuse, Ask, Allow, Allow]
            }
            "explain_analyze" => [Refuse, Ask, Ask, Ask],
            "request_write" => [Refuse, Refuse, Refuse, Ask],
            "explain_query"
            | "read_editor"
            | "read_results"
            | "read_tab"
            | "open_studio"
            | "read_studio"
            | "cross_dashboard_queries"
            | "propose_edit"
            | "propose_studio_view" => [Refuse, Allow, Allow, Allow],
            "list_connections" | "list_schemas" | "list_tables" | "describe_table"
            | "list_indexes" | "list_constraints" | "get_relationships" | "get_table_stats"
            | "get_table_ddl" | "compare_schemas" | "propose_migration" | "open_query"
            | "open_diagram" | "list_tabs" | "show_tab" | "write_tab" | "close_tab" => [Allow; 4],
            other => panic!("{other} has no expected rules"),
        };
        for tool in crate::mcp::tools() {
            let mut args = serde_json::Map::new();
            for field in tool.input_schema["required"].as_array().unwrap() {
                args.insert(field.as_str().unwrap().into(), "x".into());
            }
            let connections = args.keys().filter(|key| key.contains("connection")).count();
            let wire = serde_json::json!({"name": tool.name, "arguments": args});
            let operation: Operation = serde_json::from_value(wire).unwrap();
            let (name, need) = operation.need();
            assert_eq!(name, tool.name);
            assert_eq!(operation.connections().len(), connections, "{name}");
            assert_eq!(
                Level::ALL.map(|level| level.rule(need)),
                expected(name),
                "{name}"
            );
        }
    }

    #[test]
    fn no_level_writes_or_measures_without_asking() {
        for level in Level::ALL {
            assert_ne!(level.rule(Need::Write), Rule::Allow);
            assert_ne!(level.rule(Need::Measure), Rule::Allow);
            assert_eq!(Level::parse(level.name()), Some(level));
        }
        assert_eq!(Level::default(), Level::Read);
        assert_eq!(Level::parse("admin"), None);
    }
}
