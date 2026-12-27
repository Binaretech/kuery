//! Why an agent could not answer, in words a person can act on. What the
//! process itself reported (stack traces, paths, JSON) stays in `detail`.

use agent_client_protocol::{Error, ErrorCode};

pub(super) const INCOMPATIBLE: &str = "This agent version is incompatible with Kuery.";
pub(super) const NO_HISTORY: &str = "This agent cannot list and restore sessions.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    SignIn,
    /// The program is not on this computer.
    NotFound(String),
    /// The adapter needs Node.js, from this major version when known.
    NeedsNode(Option<u64>),
    OldCli {
        found: String,
        needs: &'static str,
    },
    /// The adapter could not be installed.
    Setup,
    /// The installed adapter lacks some of its files.
    Broken,
    Timeout,
    Incompatible,
    NoHistory,
    Disconnected,
    /// Anything else, with the agent's own explanation when it gave one.
    Stopped(Option<String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub problem: Problem,
    pub detail: Option<String>,
}

impl From<Problem> for Failure {
    fn from(problem: Problem) -> Self {
        Self {
            problem,
            detail: None,
        }
    }
}

impl Failure {
    /// `adapter` is true when Kuery's own adapter was running.
    pub(super) fn from_error(error: &Error, adapter: bool) -> Self {
        let detail = detail(error);
        let missing = [
            "Missing optional dependency",
            "Cannot find module",
            "ERR_MODULE_NOT_FOUND",
        ];
        let problem = if error.code == ErrorCode::AuthRequired {
            Problem::SignIn
        } else if error.message == INCOMPATIBLE {
            Problem::Incompatible
        } else if error.message == NO_HISTORY {
            Problem::NoHistory
        } else if adapter && missing.iter().any(|text| detail.contains(text)) {
            Problem::Broken
        } else {
            Problem::Stopped(summary(error))
        };
        Self {
            problem,
            detail: Some(detail),
        }
    }

    pub fn title(&self, agent: &str) -> String {
        match &self.problem {
            Problem::SignIn => format!("Sign in to {agent}"),
            Problem::NotFound(_) => format!("{agent} isn’t on this computer"),
            Problem::NeedsNode(_) => format!("{agent} needs Node.js"),
            Problem::OldCli { .. } => format!("Update {agent}"),
            Problem::Setup => format!("Couldn’t prepare {agent}"),
            Problem::Broken => format!("{agent} couldn’t start"),
            Problem::Timeout => format!("{agent} isn’t responding"),
            Problem::Incompatible => format!("{agent} doesn’t work with this version of Kuery"),
            Problem::NoHistory => format!("{agent} can’t reopen past chats"),
            Problem::Disconnected => format!("{agent} disconnected"),
            Problem::Stopped(_) => format!("{agent} stopped"),
        }
    }

    pub fn hint(&self, agent: &str) -> String {
        match &self.problem {
            Problem::SignIn => {
                format!("Sign in from {agent}’s own app or terminal, then try again.")
            }
            Problem::NotFound(program) => {
                format!("Kuery couldn’t find “{program}”. Choose another agent or check its command in Agent settings.")
            }
            Problem::NeedsNode(Some(major)) => {
                format!("Kuery connects to {agent} through Node.js {major} or later. Install it, then try again.")
            }
            Problem::NeedsNode(None) => {
                format!("Kuery connects to {agent} through Node.js. Install it, then try again.")
            }
            Problem::OldCli { found, needs } => {
                format!("You have version {found}. Kuery needs {needs} or later.")
            }
            Problem::Setup => {
                "Kuery couldn’t download what it needs to connect. Check your internet connection, then try again.".into()
            }
            Problem::Broken => "Part of its connection to Kuery is missing.".into(),
            Problem::Timeout => "It took too long to start.".into(),
            Problem::Incompatible => "Update the agent or choose another one.".into(),
            Problem::NoHistory => "Start a new chat instead.".into(),
            Problem::Disconnected => "The agent closed the connection.".into(),
            Problem::Stopped(Some(reason)) => reason.clone(),
            Problem::Stopped(None) => "It closed without saying why.".into(),
        }
    }

    pub fn repairs(&self) -> bool {
        self.problem == Problem::Broken
    }
}

/// The first line that explains the error to a person, if there is one.
pub(super) fn summary(error: &Error) -> Option<String> {
    let text = detail(error);
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !noise(l)).collect();
    let line = lines
        .iter()
        .find_map(|line| line.strip_prefix("Error: "))
        .or_else(|| lines.first().copied())?;
    let mut short: String = line.chars().take(240).collect();
    if short.len() < line.len() {
        short.push('…');
    }
    Some(short)
}

fn noise(line: &str) -> bool {
    line.is_empty()
        || line == "Internal error"
        || line == "^"
        || [
            "at ",
            "file://",
            "node:",
            "Node.js v",
            "throw ",
            "{",
            "}",
            "\"",
        ]
        .iter()
        .any(|start| line.starts_with(start))
}

/// Everything the agent reported, with its line breaks intact.
fn detail(error: &Error) -> String {
    let data = match &error.data {
        None => return error.message.clone(),
        Some(serde_json::Value::String(text)) => text.clone(),
        Some(data) => serde_json::to_string_pretty(data).unwrap_or_else(|_| data.to_string()),
    };
    format!("{}\n\n{data}", error.message)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRACE: &str = "Codex process has exited with code 1:\nfile:///x/codex.js:108\n  throw new Error(\n        ^\n\nError: Missing optional dependency @openai/codex-darwin-arm64. Reinstall Codex\n    at findCodexExecutable (file:///x/codex.js:108:9)\n\nNode.js v26.13.1";

    #[test]
    fn a_stack_trace_never_reaches_the_message() {
        let error = Error::new(1001, TRACE).data(serde_json::json!({"exitCode": 1}));
        let failure = Failure::from_error(&error, false);
        assert_eq!(
            failure.hint("Codex"),
            "Missing optional dependency @openai/codex-darwin-arm64. Reinstall Codex"
        );
        assert!(
            failure
                .detail
                .as_ref()
                .unwrap()
                .contains("findCodexExecutable")
        );
        assert!(!failure.repairs());
        let ours = Failure::from_error(&error, true);
        assert!(ours.repairs());
        assert_eq!(ours.title("Codex"), "Codex couldn’t start");
    }

    #[test]
    fn data_explains_an_internal_error() {
        let error =
            Error::new(-32603, "Internal error").data(serde_json::json!("Usage limit reached"));
        assert_eq!(summary(&error).as_deref(), Some("Usage limit reached"));
        assert_eq!(summary(&Error::new(-32603, "Internal error")), None);
    }

    #[test]
    fn a_missing_sign_in_is_its_own_problem() {
        let failure = Failure::from_error(&Error::auth_required(), true);
        assert_eq!(failure.problem, Problem::SignIn);
    }
}
