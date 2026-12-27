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
    /// An adapter with its own executable. When only the CLI is installed,
    /// npx runs the adapter package instead.
    Adapter {
        program: &'static str,
        cli: &'static str,
        package: &'static str,
    },
}

// From the ACP registry (cdn.agentclientprotocol.com/registry/v1), limited
// to programs whose name nothing else on a typical machine uses.
const KNOWN: &[(&str, Launch, &str)] = &[
    (
        "Claude Code",
        Launch::Adapter {
            program: "claude-agent-acp",
            cli: "claude",
            package: "@agentclientprotocol/claude-agent-acp@latest",
        },
        "https://github.com/agentclientprotocol/claude-agent-acp",
    ),
    (
        "Codex",
        Launch::Adapter {
            program: "codex-acp",
            cli: "codex",
            package: "@agentclientprotocol/codex-acp@latest",
        },
        "https://github.com/agentclientprotocol/codex-acp",
    ),
    (
        "Gemini CLI",
        Launch::Native("gemini", "--acp"),
        "https://geminicli.com",
    ),
    (
        "GitHub Copilot",
        Launch::Native("copilot", "--acp"),
        "https://github.com/features/copilot/cli/",
    ),
    (
        "OpenCode",
        Launch::Native("opencode", "acp"),
        "https://opencode.ai",
    ),
    (
        "Cursor",
        Launch::Native("cursor-agent", "acp"),
        "https://cursor.com/docs/cli/acp",
    ),
    (
        "Google Antigravity",
        Launch::Native("agy", "acp"),
        "https://antigravity.google/docs/ide/extensions",
    ),
    (
        "Kiro CLI",
        Launch::Native("kiro-cli", "acp"),
        "https://kiro.dev/docs/cli/acp/",
    ),
    (
        "Qwen Code",
        Launch::Native("qwen", "--acp"),
        "https://qwenlm.github.io/qwen-code-docs/en/users/overview",
    ),
    (
        "Devin",
        Launch::Native("devin", "acp"),
        "https://docs.devin.ai/cli",
    ),
    (
        "Kimi CLI",
        Launch::Native("kimi", "acp"),
        "https://moonshotai.github.io/kimi-cli/",
    ),
    (
        "Mistral Vibe",
        Launch::Native("vibe-acp", ""),
        "https://mistral.ai/products/vibe",
    ),
];

/// Every agent Kuery looks for, with the page that explains how to install it.
pub fn known() -> impl Iterator<Item = (&'static str, &'static str)> {
    KNOWN.iter().map(|(name, _, url)| (*name, *url))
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
    let npx = has("npx");
    KNOWN
        .iter()
        .filter_map(|(name, launch, _)| {
            let command = match *launch {
                Launch::Native(program, args) if has(program) => {
                    format!("{program} {args}").trim_end().to_owned()
                }
                Launch::Adapter { program, .. } if has(program) => program.to_owned(),
                Launch::Adapter { cli, package, .. } if npx && has(cli) => {
                    format!("npx -y {package}")
                }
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
    fn finds_installed_agents_in_order_and_adapts_bare_clis_with_npx() {
        let first = tempdir();
        let second = tempdir();
        tool(first.path(), "opencode");
        tool(first.path(), "claude");
        tool(second.path(), "codex-acp");
        tool(second.path(), "npx");
        tool(second.path(), "gemini");
        let path = std::env::join_paths([first.path(), second.path()]).unwrap();

        let found = discover_in(&path);
        let commands: Vec<_> = found.iter().map(|f| (f.name, f.command.as_str())).collect();
        assert_eq!(
            commands,
            [
                (
                    "Claude Code",
                    "npx -y @agentclientprotocol/claude-agent-acp@latest"
                ),
                ("Codex", "codex-acp"),
                ("Gemini CLI", "gemini --acp"),
                ("OpenCode", "opencode acp"),
            ]
        );
    }

    #[test]
    fn a_cli_without_its_adapter_or_npx_is_not_offered() {
        let dir = tempdir();
        tool(dir.path(), "claude");
        tool(dir.path(), "codex");
        assert!(discover_in(dir.path().as_os_str()).is_empty());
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
