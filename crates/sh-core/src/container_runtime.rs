//! macOS container runtime check for Pick.
//!
//! Pick's only sandbox on macOS is a container, run through the `docker`
//! command. Docker Desktop, OrbStack and colima all provide one, so any
//! daemon that answers `docker info` passes. Without one Pick runs its tools
//! directly on the Mac, so the check warns and does not block.

use std::path::Path;
use std::time::Duration;

use crate::preflight::{CheckStatus, DAEMON_NOT_RUNNING, PreflightCheck, hidden_command};

const NAME: &str = "Container runtime";

/// `docker info` can hang on a wedged daemon. The wizard polls, so a probe that
/// takes this long is killed and counts as no answer.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

const NO_SANDBOX: &str =
    "Without a running container runtime, Pick runs its tools directly on this Mac, unsandboxed.";

const DOWNLOADS: &str = "Install one of these, open it once, then press Recheck:\n\
     OrbStack: https://orbstack.dev/download\n\
     Docker Desktop: https://www.docker.com/products/docker-desktop/";

/// A runtime StrikeHub knows how to start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Runtime {
    DockerDesktop,
    OrbStack,
    Colima,
}

impl Runtime {
    fn name(self) -> &'static str {
        match self {
            Self::DockerDesktop => "Docker Desktop",
            Self::OrbStack => "OrbStack",
            Self::Colima => "colima",
        }
    }

    /// The docker context each runtime registers.
    fn context(self) -> &'static str {
        match self {
            Self::DockerDesktop => "desktop-linux",
            Self::OrbStack => "orbstack",
            Self::Colima => "colima",
        }
    }

    fn start(self) -> &'static str {
        match self {
            Self::DockerDesktop => "open -a Docker",
            Self::OrbStack => "open -a OrbStack",
            Self::Colima => "colima start",
        }
    }
}

/// What the probes found on this Mac.
#[derive(Debug, Clone, Default)]
struct Facts {
    /// `docker --version` output, when the CLI exists.
    docker_cli: Option<String>,
    daemon_running: bool,
    brew: bool,
    /// Current docker context.
    context: String,
    installed: Vec<Runtime>,
}

impl Facts {
    async fn probe() -> Self {
        let docker_cli = stdout_of("docker", &["--version"], PROBE_TIMEOUT).await;
        // With a daemon answering, nothing else matters.
        if docker_cli.is_some()
            && stdout_of("docker", &["info"], PROBE_TIMEOUT)
                .await
                .is_some()
        {
            return Self {
                docker_cli,
                daemon_running: true,
                ..Self::default()
            };
        }
        let app = |name: &str| {
            Path::new("/Applications").join(name).is_dir()
                || dirs::home_dir().is_some_and(|h| h.join("Applications").join(name).is_dir())
        };
        let installed = [
            (Runtime::DockerDesktop, app("Docker.app")),
            (Runtime::OrbStack, app("OrbStack.app")),
            (
                Runtime::Colima,
                stdout_of("colima", &["version"], PROBE_TIMEOUT)
                    .await
                    .is_some(),
            ),
        ]
        .into_iter()
        .filter_map(|(runtime, found)| found.then_some(runtime))
        .collect();
        Self {
            docker_cli,
            daemon_running: false,
            brew: stdout_of("brew", &["--version"], PROBE_TIMEOUT)
                .await
                .is_some(),
            context: stdout_of("docker", &["context", "show"], PROBE_TIMEOUT)
                .await
                .unwrap_or_default(),
            installed,
        }
    }

    /// The installed runtime to start: the one docker points at, else the first.
    fn preferred(&self) -> Option<Runtime> {
        self.installed
            .iter()
            .find(|r| r.context() == self.context)
            .or(self.installed.first())
            .copied()
    }
}

/// Trimmed stdout, or `None` when the command is missing, fails or outlasts
/// `limit`.
async fn stdout_of(program: &str, args: &[&str], limit: Duration) -> Option<String> {
    let mut command = tokio::process::Command::from(hidden_command(program));
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(limit, command.output())
        .await
        .ok()?
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Run `command`, then succeed only once the docker daemon answers. The apps
/// return from `open` long before their daemon is up.
fn and_wait_for_daemon(command: &str) -> String {
    format!(
        "{command} || exit 1\n\
         i=0\n\
         while [ $i -lt 60 ]; do\n\
         docker info >/dev/null 2>&1 && echo 'Container runtime is running.' && exit 0\n\
         i=$((i+1)); sleep 2\n\
         done\n\
         echo 'The container runtime is not ready yet. Finish any setup window it opened, then press Recheck.'\n\
         exit 1"
    )
}

fn warning(description: String, hint: String, command: Option<&str>) -> PreflightCheck {
    PreflightCheck {
        name: NAME.into(),
        description,
        status: CheckStatus::Warning,
        install_hint: format!("{NO_SANDBOX}\n\n{hint}"),
        install_command: command.map(and_wait_for_daemon),
    }
}

fn evaluate(facts: &Facts) -> PreflightCheck {
    if facts.daemon_running {
        return PreflightCheck {
            name: NAME.into(),
            description: format!(
                "{} (daemon running)",
                facts.docker_cli.as_deref().unwrap_or("docker")
            ),
            status: CheckStatus::Passed,
            install_hint: String::new(),
            install_command: None,
        };
    }

    match facts.preferred() {
        // Homebrew's colima does not bring the docker command with it.
        Some(Runtime::Colima) if facts.docker_cli.is_none() => {
            let command = "brew install docker && colima start";
            warning(
                "colima is installed, but the docker command is missing".into(),
                command.into(),
                facts.brew.then_some(command),
            )
        }
        Some(runtime) => warning(
            format!("{} is installed {DAEMON_NOT_RUNNING}", runtime.name()),
            runtime.start().into(),
            Some(runtime.start()),
        ),
        None => {
            let description = if facts.docker_cli.is_some() {
                "docker is installed, but no daemon is answering"
            } else {
                "No container runtime found"
            };
            if facts.brew {
                let command = "brew install colima docker && colima start";
                warning(
                    description.into(),
                    format!(
                        "{command}\n\nThis takes a few minutes. If you use another runtime, \
                         start it and press Recheck instead."
                    ),
                    Some(command),
                )
            } else {
                warning(description.into(), DOWNLOADS.into(), None)
            }
        }
    }
}

/// Check for a running container runtime on macOS. Never `Failed`.
pub(crate) async fn check_macos_runtime() -> PreflightCheck {
    evaluate(&Facts::probe().await)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stopped(cli: bool, brew: bool, context: &str, installed: &[Runtime]) -> PreflightCheck {
        evaluate(&Facts {
            docker_cli: cli.then(|| "Docker version 29".to_string()),
            daemon_running: false,
            brew,
            context: context.into(),
            installed: installed.to_vec(),
        })
    }

    fn command(check: &PreflightCheck) -> &str {
        check.install_command.as_deref().unwrap_or_default()
    }

    #[test]
    fn any_running_daemon_passes() {
        let check = evaluate(&Facts {
            docker_cli: Some("Docker version 29".into()),
            daemon_running: true,
            ..Facts::default()
        });
        assert_eq!(check.status, CheckStatus::Passed);
        assert_eq!(check.install_command, None);
    }

    #[test]
    fn a_stopped_runtime_is_named_and_offers_start() {
        for (runtime, name, start) in [
            (Runtime::DockerDesktop, "Docker Desktop", "open -a Docker "),
            (Runtime::OrbStack, "OrbStack", "open -a OrbStack "),
            (Runtime::Colima, "colima", "colima start "),
        ] {
            let check = stopped(true, true, "", &[runtime]);
            assert_eq!(check.status, CheckStatus::Warning);
            assert!(check.description.starts_with(name), "{}", check.description);
            assert!(check.is_start_action());
            assert!(command(&check).starts_with(start), "{}", command(&check));
        }
    }

    #[test]
    fn the_runtime_docker_points_at_is_started_first() {
        let all = [Runtime::DockerDesktop, Runtime::OrbStack, Runtime::Colima];
        assert!(command(&stopped(true, true, "colima", &all)).starts_with("colima start"));
        assert!(command(&stopped(true, true, "orbstack", &all)).starts_with("open -a OrbStack"));
    }

    #[test]
    fn colima_without_the_docker_command_installs_it() {
        let check = stopped(false, true, "", &[Runtime::Colima]);
        assert!(!check.is_start_action());
        assert!(command(&check).starts_with("brew install docker && colima start"));
    }

    #[test]
    fn nothing_installed_offers_colima_through_homebrew() {
        let check = stopped(false, true, "", &[]);
        assert_eq!(check.status, CheckStatus::Warning);
        assert!(!check.is_start_action());
        assert!(command(&check).starts_with("brew install colima docker && colima start"));
    }

    #[test]
    fn nothing_installed_without_homebrew_links_downloads() {
        let check = stopped(false, false, "", &[]);
        assert_eq!(check.status, CheckStatus::Warning);
        assert_eq!(check.install_command, None);
        assert!(check.install_hint.contains("https://orbstack.dev/download"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_hung_probe_is_killed_and_counts_as_no_answer() {
        let pid_file =
            std::env::temp_dir().join(format!("strikehub-hung-probe-{}", std::process::id()));
        let script = format!("echo $$ > '{}'; exec sleep 30", pid_file.display());
        let answer = stdout_of("sh", &["-c", &script], Duration::from_secs(1)).await;
        assert_eq!(answer, None);

        let pid = std::fs::read_to_string(&pid_file).unwrap();
        std::fs::remove_file(&pid_file).unwrap();
        let alive = || {
            std::process::Command::new("kill")
                .args(["-0", pid.trim()])
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap()
                .success()
        };
        for _ in 0..50 {
            if !alive() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the hung probe is still running");
    }

    /// Run the fix command with a fake `docker` on PATH.
    #[cfg(unix)]
    fn run_fix(fix: &str, docker_exit: i32) -> bool {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "strikehub-runtime-{}-{docker_exit}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, body) in [
            ("docker", format!("#!/bin/sh\nexit {docker_exit}\n")),
            ("sleep", "#!/bin/sh\nexit 0\n".to_string()),
        ] {
            let path = dir.join(name);
            std::fs::write(&path, body).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", &and_wait_for_daemon(fix)])
            .env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
            .output()
            .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        output.status.success()
    }

    #[cfg(unix)]
    #[test]
    fn a_fix_succeeds_only_once_the_daemon_answers() {
        assert!(run_fix("true", 0));
        assert!(!run_fix("true", 1), "the daemon never came up");
        assert!(!run_fix("true && false", 0), "the install itself failed");
    }
}
