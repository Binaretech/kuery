//! Codex and Claude Code do not speak ACP themselves. Kuery keeps a pinned
//! copy of each one's adapter in its cache folder and points it at the CLI
//! already installed here, so the user's own version and sign-in are used.

use std::ffi::{OsStr, OsString};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use agent_client_protocol::{AcpAgent, AcpAgentConfig};

use super::Event;
use super::failure::{Failure, Problem};
use crate::agent_discovery::{find, search_path};

struct Adapter {
    cli: &'static str,
    package: &'static str,
    version: &'static str,
    /// The variable that tells the adapter which CLI to run.
    variable: &'static str,
    /// The oldest CLI this adapter version accepts.
    needs: &'static str,
    node: Option<u64>,
}

// Raise `version` and `needs` together, from the adapter's package.json and README.
const ADAPTERS: [Adapter; 2] = [
    Adapter {
        cli: "claude",
        package: "@agentclientprotocol/claude-agent-acp",
        version: "0.120.1",
        variable: "CLAUDE_CODE_EXECUTABLE",
        needs: "2.1.327",
        node: Some(22),
    },
    Adapter {
        cli: "codex",
        package: "@agentclientprotocol/codex-acp",
        version: "2.18.0",
        variable: "CODEX_PATH",
        needs: "0.166.0",
        node: None,
    },
];

const INSTALL_LIMIT: Duration = Duration::from_secs(300);
const CHECK_LIMIT: Duration = Duration::from_secs(15);

/// One installation at a time: inline completion and the chat may start together.
static INSTALLING: Mutex<()> = Mutex::new(());

pub(super) struct Prepared {
    pub agent: AcpAgent,
    pub adapter: bool,
}

/// Turns a command into the process to start, installing the adapter it
/// needs first. Dropping the future stops the installation.
pub(super) async fn prepare(
    command: &str,
    events: async_channel::Sender<Event>,
) -> Result<Prepared, Failure> {
    struct Cancel(Arc<AtomicBool>);
    impl Drop for Cancel {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    let config = command
        .parse::<AcpAgent>()
        .map_err(|error| Failure::from_error(&error, false))?
        .into_config();
    let cancel = Cancel(Arc::default());
    let cancelled = cancel.0.clone();
    let (output, result) = futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let _ = output.send(resolve(config, &events, &cancelled));
    });
    result
        .await
        .unwrap_or_else(|_| Err(Problem::Stopped(None).into()))
}

fn resolve(
    config: AcpAgentConfig,
    events: &async_channel::Sender<Event>,
    cancelled: &AtomicBool,
) -> Result<Prepared, Failure> {
    // An app opened from the Dock lacks the folders `node` and other helpers
    // live in, so the agent gets the PATH Kuery searched unless it sets one.
    let path = config
        .environment()
        .get("PATH")
        .map_or_else(search_path, OsString::from);
    let config = match path.to_str() {
        Some(path) => config.env("PATH", path),
        None => config,
    };
    if let Some((adapter, cli)) = adapter_for(&config, &path) {
        let config = adapter.launch(&cli, config, &path, events, cancelled)?;
        return Ok(Prepared {
            agent: AcpAgent::new(config),
            adapter: true,
        });
    }
    let program = config.command();
    // Windows resolves extensions in its own way, so leave that to the spawn.
    let bare = program.components().count() == 1;
    let missing = if bare {
        find(&program.to_string_lossy(), &path).is_none()
    } else {
        !program.exists()
    };
    if !cfg!(windows) && missing {
        return Err(Problem::NotFound(program.to_string_lossy().into_owned()).into());
    }
    Ok(Prepared {
        agent: AcpAgent::new(config),
        adapter: false,
    })
}

/// The adapter a command needs and the CLI it should run: the CLI alone, or
/// the npx command earlier versions of Kuery saved.
fn adapter_for(config: &AcpAgentConfig, path: &OsStr) -> Option<(&'static Adapter, PathBuf)> {
    let program = config.command();
    let name = program.file_stem()?.to_str()?;
    if config.arguments().is_empty() {
        let adapter = ADAPTERS.iter().find(|adapter| adapter.cli == name)?;
        let cli = if program.components().count() > 1 {
            program.is_file().then(|| program.to_owned())
        } else {
            find(name, path)
        }?;
        return Some((adapter, cli));
    }
    if name != "npx" {
        return None;
    }
    let [flag, package] = config.arguments() else {
        return None;
    };
    let adapter = ADAPTERS.iter().find(|adapter| {
        flag == "-y" && package.strip_suffix("@latest").unwrap_or(package) == adapter.package
    })?;
    Some((adapter, find(adapter.cli, path)?))
}

/// Deletes Kuery's copy of the adapter a command uses, so the next
/// connection installs it again.
pub fn forget(command: &str) -> std::io::Result<()> {
    let Ok(agent) = command.parse::<AcpAgent>() else {
        return Ok(());
    };
    let config = agent.into_config();
    let path = search_path();
    let Some((adapter, _)) = adapter_for(&config, &path) else {
        return Ok(());
    };
    match adapter.folder().map(std::fs::remove_dir_all) {
        Some(Err(error)) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

impl Adapter {
    fn folder(&self) -> Option<PathBuf> {
        let name = self.package.rsplit('/').next()?;
        Some(
            crate::paths::cache_dir()?
                .join("agents")
                .join(format!("{name}-{}", self.version)),
        )
    }

    fn entry(&self, folder: &Path) -> PathBuf {
        folder
            .join("node_modules")
            .join(self.package)
            .join("dist/index.js")
    }

    fn launch(
        &self,
        cli: &Path,
        config: AcpAgentConfig,
        path: &OsStr,
        events: &async_channel::Sender<Event>,
        cancelled: &AtomicBool,
    ) -> Result<AcpAgentConfig, Failure> {
        let node = find("node", path).ok_or(Problem::NeedsNode(self.node))?;
        if let Some(needed) = self.node
            && let Some(found) = version_of(&node, path, cancelled)
            && version(&found).is_some_and(|found| found[0] < needed)
        {
            return Err(Problem::NeedsNode(self.node).into());
        }
        // A CLI that does not say its version gets the benefit of the doubt.
        if let Some(found) = version_of(cli, path, cancelled)
            && version(&found) < version(self.needs)
            && version(&found).is_some()
        {
            return Err(Problem::OldCli {
                found,
                needs: self.needs,
            }
            .into());
        }
        let folder = self.folder().ok_or(Problem::Setup)?;
        let entry = self.entry(&folder);
        if !entry.is_file() {
            let _ = events.send_blocking(Event::Preparing(true));
            let _one = INSTALLING.lock().unwrap_or_else(|e| e.into_inner());
            if !entry.is_file() {
                self.install(&folder, path, cancelled)?;
            }
            let _ = events.send_blocking(Event::Preparing(false));
        }
        let mut launch = AcpAgentConfig::new(node)
            .arg(entry.to_string_lossy())
            .envs(config.environment().clone());
        if !config.environment().contains_key(self.variable) {
            launch = launch.env(self.variable, cli.to_string_lossy());
        }
        Ok(launch)
    }

    /// Installs beside `folder` and renames, so an interrupted installation
    /// is never taken for a complete one.
    fn install(&self, folder: &Path, path: &OsStr, cancelled: &AtomicBool) -> Result<(), Failure> {
        let setup = |detail: String| Failure {
            problem: Problem::Setup,
            detail: Some(detail),
        };
        let npm = find("npm", path).ok_or(Problem::NeedsNode(self.node))?;
        let staging = folder.with_file_name(format!(".new-{}", crate::project::new_id()));
        std::fs::create_dir_all(&staging).map_err(|error| setup(error.to_string()))?;
        let result = (|| {
            let mut command = Command::new(npm);
            command
                .args(["install", "--prefix"])
                .arg(&staging)
                // The optional packages are the CLI's own binaries, which
                // the user already has.
                .args([
                    "--omit=optional",
                    "--ignore-scripts",
                    "--no-audit",
                    "--no-fund",
                    "--loglevel=error",
                ])
                .arg(format!("{}@{}", self.package, self.version))
                .current_dir(&staging);
            let (ok, output) = run(command, path, INSTALL_LIMIT, cancelled)
                .map_err(|error| setup(error.to_string()))?;
            if !ok || !self.entry(&staging).is_file() {
                return Err(setup(output));
            }
            if folder.exists() {
                std::fs::remove_dir_all(folder).map_err(|error| setup(error.to_string()))?;
            }
            std::fs::rename(&staging, folder).map_err(|error| setup(error.to_string()))
        })();
        if result.is_err() {
            let _ = std::fs::remove_dir_all(&staging);
        }
        result
    }
}

/// Runs a program to its end, or stops it when cancelled or out of time.
/// Returns whether it succeeded and what it printed.
fn run(
    mut command: Command,
    path: &OsStr,
    limit: Duration,
    cancelled: &AtomicBool,
) -> std::io::Result<(bool, String)> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .env("PATH", path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let reader = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = stdout.read_to_end(&mut text);
        text
    });
    let errors = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = stderr.read_to_end(&mut text);
        text
    });
    let deadline = Instant::now() + limit;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if cancelled.load(Ordering::Relaxed) || Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "It took too long and Kuery stopped it.",
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut output = reader.join().unwrap_or_default();
    output.extend(errors.join().unwrap_or_default());
    Ok((
        status.success(),
        String::from_utf8_lossy(&output).trim().to_owned(),
    ))
}

/// The first thing that looks like a version in `program --version`.
fn version_of(program: &Path, path: &OsStr, cancelled: &AtomicBool) -> Option<String> {
    let mut command = Command::new(program);
    command.arg("--version");
    let (ok, output) = run(command, path, CHECK_LIMIT, cancelled).ok()?;
    let found = output
        .split_whitespace()
        .map(|word| word.trim_start_matches('v'))
        .find(|word| version(word).is_some())?;
    ok.then(|| found.to_owned())
}

fn version(text: &str) -> Option<[u64; 3]> {
    let core = text.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|part| part.parse().ok());
    let version = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn config(command: &str) -> AcpAgentConfig {
        command.parse::<AcpAgent>().unwrap().into_config()
    }

    #[test]
    fn versions_compare_by_number() {
        assert!(version("0.169.0") > version("0.166.0"));
        assert!(version("2.1.327") > version("2.1.99"));
        assert_eq!(version("0.170.0-alpha.1"), Some([0, 170, 0]));
        assert_eq!(version("codex-cli"), None);
    }

    #[cfg(unix)]
    #[test]
    fn only_the_cli_alone_or_the_old_npx_command_uses_an_adapter() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("kuery-adapter-{}", crate::project::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let codex = dir.join("codex");
        std::fs::write(&codex, "#!/bin/sh\necho codex-cli 0.12.0\n").unwrap();
        std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = dir.as_os_str();
        let cli = |command: &str| adapter_for(&config(command), path).map(|(_, cli)| cli);
        assert_eq!(cli("codex"), Some(codex.clone()));
        assert_eq!(cli("KEY=value codex"), Some(codex.clone()));
        assert_eq!(cli(codex.to_str().unwrap()), Some(codex.clone()));
        assert_eq!(
            cli("npx -y @agentclientprotocol/codex-acp@latest"),
            Some(codex.clone())
        );
        assert_eq!(
            cli("npx -y @agentclientprotocol/claude-agent-acp@latest"),
            None
        );
        assert_eq!(cli("npx -y another-agent"), None);
        assert_eq!(cli("codex exec"), None);
        assert_eq!(cli("claude"), None);
        assert_eq!(
            version_of(&codex, path, &AtomicBool::new(false)).as_deref(),
            Some("0.12.0")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_is_not_installed_is_named() {
        let (events, _output) = async_channel::bounded(1);
        let failure = resolve(
            config("PATH=/nowhere my-agent --acp"),
            &events,
            &AtomicBool::new(false),
        )
        .err()
        .unwrap();
        assert_eq!(failure.problem, Problem::NotFound("my-agent".into()));
    }

    #[cfg(unix)]
    #[test]
    fn cancelling_stops_the_running_program() {
        let mut command = Command::new("/bin/sleep");
        command.arg("30");
        let started = Instant::now();
        let result = run(
            command,
            OsStr::new("/bin"),
            Duration::from_secs(20),
            &AtomicBool::new(true),
        );
        assert!(result.is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
