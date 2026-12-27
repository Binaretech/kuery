//! Finds the ACP agents installed on this computer, so Agent Chat can offer
//! them without a typed command.
//!
//! An app opened from the Dock or a file manager starts with a minimal PATH,
//! without the folders npm, Homebrew or an installer added in the shell. So
//! Kuery searches the login shell's PATH and the usual install folders too,
//! and starts the agent with that PATH, so its own `node` or helpers resolve.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// An installed agent and the command that starts it over ACP.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub name: &'static str,
    pub command: String,
}

enum Launch {
    /// The CLI speaks ACP itself: the program and its arguments.
    Native(&'static str, &'static str),
    /// Kuery's adapter runs the CLI. Without the CLI, an adapter installed
    /// by hand still works on its own.
    Adapted {
        cli: &'static str,
        adapter: &'static str,
    },
}

// From the ACP registry (cdn.agentclientprotocol.com/registry/v1), limited
// to programs whose name nothing else on a typical machine uses.
const KNOWN: &[(&str, Launch)] = &[
    (
        "Claude Code",
        Launch::Adapted {
            cli: "claude",
            adapter: "claude-agent-acp",
        },
    ),
    (
        "Codex",
        Launch::Adapted {
            cli: "codex",
            adapter: "codex-acp",
        },
    ),
    ("Gemini CLI", Launch::Native("gemini", "--acp")),
    ("GitHub Copilot", Launch::Native("copilot", "--acp")),
    ("OpenCode", Launch::Native("opencode", "acp")),
    ("Cursor", Launch::Native("cursor-agent", "acp")),
    ("Google Antigravity", Launch::Native("agy", "acp")),
    ("Kiro CLI", Launch::Native("kiro-cli", "acp")),
    ("Qwen Code", Launch::Native("qwen", "--acp")),
    ("Devin", Launch::Native("devin", "acp")),
    ("Kimi CLI", Launch::Native("kimi", "acp")),
    ("Mistral Vibe", Launch::Native("vibe-acp", "")),
];

/// Every agent Kuery looks for.
pub fn known() -> impl Iterator<Item = &'static str> {
    KNOWN.iter().map(|(name, _)| *name)
}

/// Rewrites a command saved by an earlier version, which ran the adapter
/// through npx, to the installed CLI it stands for. Keeps its variables.
pub fn modernize(command: &str, found: &[Found]) -> Option<String> {
    KNOWN.iter().find_map(|(name, launch)| {
        let Launch::Adapted { cli, adapter } = launch else {
            return None;
        };
        found
            .iter()
            .find(|agent| agent.name == *name && agent.command == *cli)?;
        let variables = command
            .strip_suffix(&format!("npx -y @agentclientprotocol/{adapter}@latest"))
            .or_else(|| command.strip_suffix(adapter))?;
        let only_variables = variables.is_empty()
            || variables.ends_with(' ') && variables.split_whitespace().all(|v| v.contains('='));
        only_variables.then(|| format!("{variables}{cli}"))
    })
}

/// The PATH the last search used, which every agent process also gets.
static SEARCH_PATH: Mutex<Option<OsString>> = Mutex::new(None);

/// Looks for every known agent, reading the login shell's PATH again.
/// Blocks for up to a few seconds: call it off the UI thread.
pub fn discover() -> Vec<Found> {
    // Tests must not depend on what this machine has installed.
    if cfg!(test) {
        return Vec::new();
    }
    let path = build_search_path();
    let found = discover_in(&path);
    *SEARCH_PATH.lock().unwrap_or_else(|e| e.into_inner()) = Some(path);
    found
}

/// The PATH to start an agent with.
pub fn search_path() -> OsString {
    let mut cached = SEARCH_PATH.lock().unwrap_or_else(|e| e.into_inner());
    cached.get_or_insert_with(build_search_path).clone()
}

fn discover_in(path: &OsStr) -> Vec<Found> {
    let has = |program: &str| find(program, path).is_some();
    KNOWN
        .iter()
        .filter_map(|(name, launch)| {
            let command = match *launch {
                Launch::Native(program, args) if has(program) => {
                    format!("{program} {args}").trim_end().to_owned()
                }
                Launch::Adapted { cli, .. } if has(cli) => cli.to_owned(),
                Launch::Adapted { adapter, .. } if has(adapter) => adapter.to_owned(),
                _ => return None,
            };
            Some(Found { name, command })
        })
        .collect()
}

/// The executable `program` resolves to on `path`.
pub fn find(program: &str, path: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(path)
        .find_map(|dir| candidates(&dir, program).find(|file| is_executable(file)))
}

#[cfg(windows)]
fn candidates(dir: &Path, program: &str) -> impl Iterator<Item = PathBuf> {
    let dir = dir.to_owned();
    let program = program.to_owned();
    [".exe", ".cmd", ".bat", ".com"]
        .into_iter()
        .map(move |ext| dir.join(format!("{program}{ext}")))
}

#[cfg(not(windows))]
fn candidates(dir: &Path, program: &str) -> impl Iterator<Item = PathBuf> {
    std::iter::once(dir.join(program))
}

#[cfg(unix)]
fn is_executable(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(file)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(file: &Path) -> bool {
    file.is_file()
}

fn build_search_path() -> OsString {
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&inherited).collect();
    if let Some(shell) = login_shell_path() {
        dirs.extend(std::env::split_paths(&shell));
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .filter(|home| home.is_absolute());
    dirs.extend(install_dirs(home.as_deref()));
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|dir| !dir.as_os_str().is_empty() && seen.insert(dir.clone()));
    std::env::join_paths(dirs).unwrap_or(inherited)
}

/// Folders that installers for Node.js, Bun, Homebrew and the agents' own
/// scripts use, newest Node.js version first.
fn install_dirs(home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = home {
        for dir in [
            ".local/bin",
            ".claude/local",
            ".opencode/bin",
            ".bun/bin",
            ".npm-global/bin",
            ".volta/bin",
            ".yarn/bin",
            ".deno/bin",
            ".cargo/bin",
            ".asdf/shims",
            ".local/share/mise/shims",
            ".local/share/pnpm",
            "Library/pnpm",
            "AppData/Roaming/npm",
        ] {
            dirs.push(home.join(dir));
        }
        let mut node: Vec<(Vec<u64>, PathBuf)> = std::fs::read_dir(home.join(".nvm/versions/node"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                let version = name
                    .trim_start_matches('v')
                    .split('.')
                    .map(|part| part.parse().unwrap_or(0))
                    .collect();
                (version, entry.path().join("bin"))
            })
            .collect();
        node.sort_by(|a, b| b.0.cmp(&a.0));
        dirs.extend(node.into_iter().map(|(_, dir)| dir));
    }
    #[cfg(not(windows))]
    dirs.extend(
        [
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/home/linuxbrew/.linuxbrew/bin",
        ]
        .map(PathBuf::from),
    );
    dirs.retain(|dir| dir.is_dir());
    dirs
}

/// The PATH an interactive login shell sets up, where most people add the
/// folders of tools they install. Gives up after a few seconds.
#[cfg(unix)]
fn login_shell_path() -> Option<OsString> {
    use std::io::Read as _;
    use std::os::unix::ffi::OsStringExt as _;
    use std::process::{Command, Stdio};

    if cfg!(test) {
        return None;
    }
    let shell = std::env::var_os("SHELL").filter(|shell| !shell.is_empty())?;
    let mut child = Command::new(shell)
        .args(["-l", "-i", "-c", "/usr/bin/env"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        out
    });
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let out = reader.join().ok()?;
    out.split(|byte| *byte == b'\n')
        .rev()
        .find_map(|line| line.strip_prefix(b"PATH="))
        .map(|path| OsString::from_vec(path.to_vec()))
}

#[cfg(not(unix))]
fn login_shell_path() -> Option<OsString> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);
    impl TempDir {
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn tempdir() -> TempDir {
        let dir = std::env::temp_dir().join(format!("kuery-agents-{}", crate::project::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    fn tool(dir: &Path, name: &str) {
        #[cfg(windows)]
        let name = format!("{name}.exe");
        let file = dir.join(name);
        std::fs::write(&file, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn finds_installed_agents_in_order_and_prefers_the_cli() {
        let first = tempdir();
        let second = tempdir();
        tool(first.path(), "opencode");
        tool(first.path(), "claude");
        tool(second.path(), "claude-agent-acp");
        tool(second.path(), "codex-acp");
        tool(second.path(), "gemini");
        let path = std::env::join_paths([first.path(), second.path()]).unwrap();

        let found = discover_in(&path);
        let commands: Vec<_> = found.iter().map(|f| (f.name, f.command.as_str())).collect();
        assert_eq!(
            commands,
            [
                ("Claude Code", "claude"),
                ("Codex", "codex-acp"),
                ("Gemini CLI", "gemini --acp"),
                ("OpenCode", "opencode acp"),
            ]
        );
    }

    #[test]
    fn a_command_saved_with_npx_becomes_the_installed_cli() {
        let codex = [Found {
            name: "Codex",
            command: "codex".into(),
        }];
        let new = |command| modernize(command, &codex);
        let old = "npx -y @agentclientprotocol/codex-acp@latest";
        assert_eq!(new(old).as_deref(), Some("codex"));
        assert_eq!(new("codex-acp").as_deref(), Some("codex"));
        let with_key = format!("KEY=v {old}");
        assert_eq!(modernize(&with_key, &codex).as_deref(), Some("KEY=v codex"));
        assert_eq!(new("/opt/codex-acp"), None);
        assert_eq!(new("sh codex-acp"), None);
        assert_eq!(new("opencode acp"), None);
        assert_eq!(modernize(old, &[]), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_run_is_not_an_agent() {
        let dir = tempdir();
        std::fs::write(dir.path().join("opencode"), "").unwrap();
        assert!(find("opencode", dir.path().as_os_str()).is_none());
        tool(dir.path(), "opencode");
        assert_eq!(
            find("opencode", dir.path().as_os_str()),
            Some(dir.path().join("opencode"))
        );
    }

    #[test]
    fn install_folders_list_newer_node_versions_first() {
        let home = tempdir();
        for version in ["v18.20.1", "v22.3.0", "v9.11.2"] {
            std::fs::create_dir_all(
                home.path()
                    .join(".nvm/versions/node")
                    .join(version)
                    .join("bin"),
            )
            .unwrap();
        }
        std::fs::create_dir_all(home.path().join(".local/bin")).unwrap();
        let dirs = install_dirs(Some(home.path()));
        let mine: Vec<_> = dirs
            .iter()
            .filter_map(|dir| dir.strip_prefix(home.path()).ok())
            .collect();
        assert_eq!(
            mine,
            [
                Path::new(".local/bin"),
                Path::new(".nvm/versions/node/v22.3.0/bin"),
                Path::new(".nvm/versions/node/v18.20.1/bin"),
                Path::new(".nvm/versions/node/v9.11.2/bin"),
            ]
        );
    }
}
