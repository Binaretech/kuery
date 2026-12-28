//! App-wide preferences, kept in `settings.toml` in the user config
//! directory. They apply to every project, unlike what lives in `.kuery/`.
//!
//! ```toml
//! [sidebar]
//! width = 300.0
//!
//! [updates]
//! check_automatically = true
//!
//! [acp.providers."Claude Code"]
//! env = { ANTHROPIC_API_KEY = "…" }
//!
//! [[acp.custom]]
//! name = "My agent"
//! command = "my-agent --acp"
//! ```

use std::path::{Path, PathBuf};

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::agent_levels::Level;

/// The sidebar's width when nothing else was chosen, in pixels.
pub const SIDEBAR_DEFAULT_WIDTH: f32 = 256.;
/// How narrow and how wide the sidebar can be dragged.
pub const SIDEBAR_MIN_WIDTH: f32 = 200.;
pub const SIDEBAR_MAX_WIDTH: f32 = 480.;

#[derive(Default, Deserialize)]
struct File {
    #[serde(default)]
    sidebar: Sidebar,
    #[serde(default)]
    updates: Updates,
    #[serde(default)]
    acp: Acp,
}

#[derive(Default, Deserialize)]
struct Acp {
    #[serde(default)]
    inline_completion: std::collections::BTreeMap<String, bool>,
    /// Project path → connection → level. Read by hand, so a wrong value
    /// never costs the rest of the file.
    #[serde(default)]
    levels: Option<toml::Value>,
    #[serde(default)]
    command: String,
    #[serde(default)]
    providers: BTreeMap<String, AgentConfig>,
    #[serde(default)]
    custom: Vec<CustomAgent>,
}

/// How to start a known agent, when the user changed what Kuery found.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct AgentConfig {
    /// The program and its arguments; empty keeps the one Kuery found.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

impl AgentConfig {
    pub fn is_empty(&self) -> bool {
        self.command.is_empty() && self.env.is_empty()
    }
}

/// An ACP agent the user added by hand.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct CustomAgent {
    pub name: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

#[derive(Default, Deserialize)]
struct Sidebar {
    #[serde(default)]
    width: Option<f32>,
}

#[derive(Default, Deserialize)]
struct Updates {
    #[serde(default)]
    check_automatically: Option<bool>,
}

/// A sidebar width kept within the limits; anything that is not a number
/// gives the default.
pub fn clamp_sidebar_width(width: f32) -> f32 {
    if width.is_finite() {
        width.clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH)
    } else {
        SIDEBAR_DEFAULT_WIDTH
    }
}

/// The saved sidebar width, or the default.
pub fn sidebar_width() -> f32 {
    sidebar_width_in(&path())
}

/// Saves the sidebar width for every project.
pub fn set_sidebar_width(width: f32) -> std::io::Result<()> {
    set_sidebar_width_in(&path(), width)
}

/// Whether to look for a new version at startup and every few hours (on
/// unless turned off).
pub fn check_updates_automatically() -> bool {
    check_updates_automatically_in(&path())
}

pub fn set_check_updates_automatically(on: bool) -> std::io::Result<()> {
    set_in(
        &path(),
        "updates",
        "check_automatically",
        toml::Value::Boolean(on),
    )
}

fn path() -> PathBuf {
    crate::paths::config_dir().join("settings.toml")
}

/// Only a user preference can prefill an executable. Never take it from a
/// project that someone else may have authored.
pub fn agent_command() -> String {
    read(&path()).acp.command
}

/// Remembers the agent the user last connected, to prefill next time.
pub fn set_agent_command(command: &str) -> std::io::Result<()> {
    set_in(&path(), "acp", "command", command.into())
}

/// Changes to known agents, by name, and the agents added by hand.
pub fn agent_providers() -> (BTreeMap<String, AgentConfig>, Vec<CustomAgent>) {
    let acp = read(&path()).acp;
    (acp.providers, acp.custom)
}

pub fn set_agent_providers(
    providers: &BTreeMap<String, AgentConfig>,
    custom: &[CustomAgent],
) -> std::io::Result<()> {
    set_providers_in(&path(), providers, custom)
}

fn set_providers_in(
    file: &Path,
    providers: &BTreeMap<String, AgentConfig>,
    custom: &[CustomAgent],
) -> std::io::Result<()> {
    let providers = toml::Value::try_from(providers).map_err(std::io::Error::other)?;
    set_in(file, "acp", "providers", providers)?;
    let custom = toml::Value::try_from(custom).map_err(std::io::Error::other)?;
    set_in(file, "acp", "custom", custom)
}

// Opt-in belongs to this user, not to a project file a collaborator can edit.
pub fn inline_enabled(root: &Path) -> bool {
    inline_enabled_in(&path(), root)
}

fn inline_enabled_in(file: &Path, root: &Path) -> bool {
    root.to_str()
        .and_then(|key| read(file).acp.inline_completion.get(key).copied())
        .unwrap_or(false)
}

pub fn set_inline_enabled(root: &Path, on: bool) -> std::io::Result<()> {
    set_inline_in(&path(), root, on)
}

fn set_inline_in(file: &Path, root: &Path, on: bool) -> std::io::Result<()> {
    let key = root
        .to_str()
        .ok_or_else(|| std::io::Error::other("Cannot store this project path."))?;
    let mut projects = read(file).acp.inline_completion;
    if on {
        projects.insert(key.to_owned(), true);
    } else {
        projects.remove(key);
    }
    let value = toml::Value::try_from(projects).map_err(std::io::Error::other)?;
    set_in(file, "acp", "inline_completion", value)
}

// Also this user's choice, never the project's.
/// The level agents have on each connection of a project. One that is
/// missing or unknown is left out, for the default to apply.
pub fn agent_levels(root: &Path) -> BTreeMap<String, Level> {
    agent_levels_in(&path(), root)
}

fn agent_levels_in(file: &Path, root: &Path) -> BTreeMap<String, Level> {
    let levels = read(file).acp.levels;
    let project = levels
        .as_ref()
        .zip(root.to_str())
        .and_then(|(levels, root)| levels.get(root)?.as_table());
    let connections = project.into_iter().flatten();
    connections
        .filter_map(|(name, level)| Some((name.clone(), Level::parse(level.as_str()?)?)))
        .collect()
}

pub fn set_agent_level(root: &Path, connection: &str, level: Level) -> std::io::Result<()> {
    set_agent_level_in(&path(), root, connection, level)
}

fn set_agent_level_in(
    file: &Path,
    root: &Path,
    connection: &str,
    level: Level,
) -> std::io::Result<()> {
    let key = root
        .to_str()
        .ok_or_else(|| std::io::Error::other("Cannot store this project path."))?;
    let mut levels = match read(file).acp.levels {
        Some(toml::Value::Table(levels)) => levels,
        _ => toml::Table::new(),
    };
    let mut project = match levels.remove(key) {
        Some(toml::Value::Table(project)) => project,
        _ => toml::Table::new(),
    };
    project.insert(connection.to_owned(), level.name().into());
    levels.insert(key.to_owned(), project.into());
    set_in(file, "acp", "levels", levels.into())
}

fn sidebar_width_in(path: &Path) -> f32 {
    read(path)
        .sidebar
        .width
        .map_or(SIDEBAR_DEFAULT_WIDTH, clamp_sidebar_width)
}

fn check_updates_automatically_in(path: &Path) -> bool {
    read(path).updates.check_automatically.unwrap_or(true)
}

/// Sets `sidebar.width`, keeping everything else in the file.
fn set_sidebar_width_in(path: &Path, width: f32) -> std::io::Result<()> {
    let width = f64::from(clamp_sidebar_width(width));
    set_in(path, "sidebar", "width", toml::Value::Float(width))
}

/// Sets `[section] key` and keeps everything else in the file as it was. A
/// file that cannot be read as TOML is left alone rather than replaced.
fn set_in(path: &Path, section: &str, key: &str, value: toml::Value) -> std::io::Result<()> {
    let mut table = match std::fs::read_to_string(path) {
        Ok(text) => text.parse::<toml::Table>().map_err(|error| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("{} is not valid TOML: {}", path.display(), error.message()),
            )
        })?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => toml::Table::new(),
        Err(error) => return Err(error),
    };
    let section = table
        .entry(section)
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    if !section.is_table() {
        *section = toml::Value::Table(toml::Table::new());
    }
    if let toml::Value::Table(section) = section {
        section.insert(key.into(), value);
    }
    write(path, &table)
}

/// The file, or the defaults when it is missing or cannot be read.
fn read(path: &Path) -> File {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| toml::from_str(&text).ok())
        .unwrap_or_default()
}

fn write(path: &Path, table: &toml::Table) -> std::io::Result<()> {
    let text = toml::to_string(table).map_err(std::io::Error::other)?;
    crate::paths::write_atomic(path, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str) -> PathBuf {
        std::env::temp_dir()
            .join(format!(
                "kuery-settings-{name}-{}",
                crate::project::new_id()
            ))
            .join("settings.toml")
    }

    #[test]
    fn acp_command_is_optional_and_survives_a_sidebar_change() {
        let file = temp_file("acp");
        assert!(read(&file).acp.command.is_empty());
        set_in(&file, "acp", "command", "opencode acp".into()).unwrap();
        set_sidebar_width_in(&file, 312.).unwrap();
        assert_eq!(read(&file).acp.command, "opencode acp");
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn agent_providers_round_trip_and_keep_the_command() {
        let file = temp_file("providers");
        set_in(&file, "acp", "command", "codex-acp".into()).unwrap();
        let mut providers = BTreeMap::new();
        providers.insert(
            "Claude Code".to_owned(),
            AgentConfig {
                command: String::new(),
                env: [("ANTHROPIC_API_KEY".to_owned(), "secret".to_owned())].into(),
            },
        );
        let custom = vec![CustomAgent {
            name: "Local".into(),
            command: "/opt/agent --acp".into(),
            env: BTreeMap::new(),
        }];
        set_providers_in(&file, &providers, &custom).unwrap();
        let acp = read(&file).acp;
        assert_eq!(acp.command, "codex-acp");
        assert_eq!(acp.providers, providers);
        assert_eq!(acp.custom, custom);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(!text.contains("command = \"\""), "{text}");
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn inline_completion_is_user_opt_in_per_project() {
        let file = temp_file("inline");
        let a = Path::new("/work/project.one");
        let b = Path::new("/work/project.two");
        assert!(!inline_enabled_in(&file, a));
        set_in(&file, "acp", "command", "my-agent".into()).unwrap();
        set_inline_in(&file, a, true).unwrap();
        assert!(inline_enabled_in(&file, a));
        assert!(!inline_enabled_in(&file, b));
        set_inline_in(&file, b, true).unwrap();
        set_inline_in(&file, a, false).unwrap();
        assert!(!inline_enabled_in(&file, a));
        assert!(inline_enabled_in(&file, b));
        assert_eq!(read(&file).acp.command, "my-agent");
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn agent_levels_are_per_project_and_unknown_ones_are_left_out() {
        let file = temp_file("levels");
        let a = Path::new("/work/project.one");
        let b = Path::new("/work/project.two");
        assert!(agent_levels_in(&file, a).is_empty());
        set_in(&file, "acp", "command", "my-agent".into()).unwrap();
        set_agent_level_in(&file, a, "local", Level::Write).unwrap();
        set_agent_level_in(&file, a, "my.db", Level::Structure).unwrap();
        set_agent_level_in(&file, b, "local", Level::Ask).unwrap();
        set_agent_level_in(&file, a, "local", Level::Read).unwrap();
        let levels = agent_levels_in(&file, a);
        assert_eq!(levels["local"], Level::Read);
        assert_eq!(levels["my.db"], Level::Structure);
        assert_eq!(agent_levels_in(&file, b)["local"], Level::Ask);
        assert_eq!(read(&file).acp.command, "my-agent");

        for levels in [
            "[acp.levels.\"/work/project.one\"]\nlocal = \"admin\"\nother = 3\nfine = \"ask_before_each_read\"\n",
            "[acp.levels]\n\"/work/project.one\" = \"write_with_approval\"\n",
            "[acp]\nlevels = 7\n",
        ] {
            std::fs::write(&file, format!("{levels}\n[sidebar]\nwidth = 300.0\n")).unwrap();
            let levels = agent_levels_in(&file, a);
            assert!(!levels.contains_key("local") && !levels.contains_key("other"));
            assert_eq!(sidebar_width_in(&file), 300.);
        }
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn clamps_the_sidebar_width() {
        assert_eq!(clamp_sidebar_width(256.), 256.);
        assert_eq!(clamp_sidebar_width(120.), SIDEBAR_MIN_WIDTH);
        assert_eq!(clamp_sidebar_width(900.), SIDEBAR_MAX_WIDTH);
        assert_eq!(clamp_sidebar_width(-5.), SIDEBAR_MIN_WIDTH);
        assert_eq!(clamp_sidebar_width(f32::NAN), SIDEBAR_DEFAULT_WIDTH);
        assert_eq!(clamp_sidebar_width(f32::INFINITY), SIDEBAR_DEFAULT_WIDTH);
    }

    #[test]
    fn the_sidebar_width_round_trips() {
        let file = temp_file("round-trip");
        assert_eq!(sidebar_width_in(&file), SIDEBAR_DEFAULT_WIDTH);
        set_sidebar_width_in(&file, 312.5).unwrap();
        assert_eq!(sidebar_width_in(&file), 312.5);
        set_sidebar_width_in(&file, 9_000.).unwrap();
        assert_eq!(sidebar_width_in(&file), SIDEBAR_MAX_WIDTH);
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn a_hand_edited_or_broken_file_falls_back_to_the_default() {
        let file = temp_file("broken");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "[sidebar]\nwidth = 50.0\n").unwrap();
        assert_eq!(sidebar_width_in(&file), SIDEBAR_MIN_WIDTH);
        std::fs::write(&file, "not toml at all [").unwrap();
        assert_eq!(sidebar_width_in(&file), SIDEBAR_DEFAULT_WIDTH);
        // A broken file is not saved over.
        assert!(set_sidebar_width_in(&file, 300.).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "not toml at all [");
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn update_checks_are_on_until_turned_off() {
        let file = temp_file("updates");
        assert!(check_updates_automatically_in(&file));
        set_in(
            &file,
            "updates",
            "check_automatically",
            toml::Value::Boolean(false),
        )
        .unwrap();
        assert!(!check_updates_automatically_in(&file));
        // Turning it off keeps the sidebar width, and the other way round.
        set_sidebar_width_in(&file, 300.).unwrap();
        assert!(!check_updates_automatically_in(&file));
        assert_eq!(sidebar_width_in(&file), 300.);
        std::fs::write(&file, "[updates]\ncheck_automatically = \"no\"\n").unwrap();
        assert!(check_updates_automatically_in(&file));
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn saving_the_width_keeps_the_rest_of_the_file() {
        let file = temp_file("keep");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            &file,
            "[other]\nx = 1\n\n[sidebar]\nwidth = 300.0\nopen = true\n",
        )
        .unwrap();
        set_sidebar_width_in(&file, 320.).unwrap();
        assert_eq!(sidebar_width_in(&file), 320.);
        let table: toml::Table = std::fs::read_to_string(&file).unwrap().parse().unwrap();
        assert_eq!(table["other"]["x"].as_integer(), Some(1));
        assert_eq!(table["sidebar"]["open"].as_bool(), Some(true));
        assert!(!file.with_extension("toml.tmp").exists());
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }
}
