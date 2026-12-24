//! Runs decoders of untrusted files as separate processes without a shell, environment,
//! credentials or network, with time, memory, CPU and output limits.
//!
//! The worker starts itself as `sandbox`, which restricts itself and then replaces itself
//! with the real program. Restrictions therefore apply before untrusted data is touched.

use std::{path::Path, process::Stdio, time::Duration};
use tokio::io::AsyncReadExt;

/// Reserved for the sandbox itself: the program was never started.
const SETUP_FAILED: i32 = 125;
const STDOUT_MAX_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub time: Duration,
    pub memory_bytes: u64,
    pub file_bytes: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ToolError {
    /// The host is misconfigured or overloaded; says nothing about the file.
    Unavailable,
    TimedOut,
    /// Non-zero exit, killed by a limit, or too much output.
    Failed,
}

/// Runs `program` with `workdir` as the only writable place and returns its standard output.
/// Error output can quote file contents and is discarded.
pub async fn run(
    sandbox: &Path,
    workdir: &Path,
    limits: Limits,
    program: &str,
    args: &[&str],
) -> Result<Vec<u8>, ToolError> {
    let mut command = tokio::process::Command::new(sandbox);
    command
        .arg("sandbox")
        .arg(workdir)
        .arg(limits.memory_bytes.to_string())
        .arg(limits.time.as_secs().saturating_mul(4).to_string())
        .arg(limits.file_bytes.to_string())
        .arg(program)
        .args(args)
        .env_clear()
        .current_dir(workdir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn().map_err(|_| ToolError::Unavailable)?;
    // Also ends processes the program may have started, including when this future is dropped.
    let _group = ProcessGroup(child.id());
    let stdout = child.stdout.take().ok_or(ToolError::Unavailable)?;
    let mut output = Vec::new();
    let status = tokio::time::timeout(limits.time, async {
        stdout
            .take(STDOUT_MAX_BYTES + 1)
            .read_to_end(&mut output)
            .await?;
        if output.len() as u64 > STDOUT_MAX_BYTES {
            return Err(std::io::Error::other("too much output"));
        }
        child.wait().await
    })
    .await
    .map_err(|_| ToolError::TimedOut)?
    .map_err(|_| ToolError::Failed)?;
    match status.code() {
        Some(0) => Ok(output),
        Some(SETUP_FAILED) => {
            tracing::error!(event = "sandbox_unavailable");
            Err(ToolError::Unavailable)
        }
        _ => Err(ToolError::Failed),
    }
}

struct ProcessGroup(Option<u32>);

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        if let Some(group) = self
            .0
            .and_then(|id| i32::try_from(id).ok())
            .and_then(rustix::process::Pid::from_raw)
        {
            // Fails when every process of the group has already ended.
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = self.0;
    }
}

/// Entry point of the `sandbox` subcommand. Returns only on failure.
pub fn enter(args: &[String]) -> i32 {
    // Not logged through tracing: standard output belongs to the program.
    let _ = restrict_and_exec(args);
    SETUP_FAILED
}

#[cfg(target_os = "linux")]
fn restrict_and_exec(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    use landlock::{
        ABI, Access, AccessFs, AccessNet, CompatLevel, Compatible, PathBeneath, PathFd, Ruleset,
        RulesetAttr, RulesetCreatedAttr, RulesetStatus, Scope,
    };
    use rustix::process::{Resource, Rlimit, setrlimit};
    use std::os::unix::process::CommandExt;

    let [workdir, memory, cpu, file, program, args @ ..] = args else {
        return Err("missing arguments".into());
    };
    let limit = |resource, value: u64| {
        setrlimit(
            resource,
            Rlimit {
                current: Some(value),
                maximum: Some(value),
            },
        )
    };
    limit(Resource::As, memory.parse()?)?;
    limit(Resource::Cpu, cpu.parse()?)?;
    limit(Resource::Fsize, file.parse()?)?;
    limit(Resource::Nofile, 64)?;
    limit(Resource::Core, 0)?;

    let files = AccessFs::from_all(ABI::V3);
    let mut rules = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(files)?
        // Kernels before 6.7 and 6.12 lack these; the container network stays the outer barrier.
        .set_compatibility(CompatLevel::BestEffort)
        .handle_access(AccessNet::from_all(ABI::V4))?
        .scope(Scope::from_all(ABI::V6))?
        .create()?
        .add_rule(PathBeneath::new(PathFd::new(workdir)?, files))?;
    let read = AccessFs::from_read(ABI::V3);
    // Programs, libraries and fonts. Secrets, /proc and other jobs stay unreachable.
    for path in ["/usr", "/lib", "/lib64", "/bin"] {
        if let Ok(directory) = PathFd::new(path) {
            rules = rules.add_rule(PathBeneath::new(directory, read))?;
        }
    }
    let read_file = AccessFs::ReadFile | AccessFs::Execute;
    rules = rules.add_rule(PathBeneath::new(PathFd::new(program)?, read_file))?;
    for device in ["/dev/null", "/dev/urandom"] {
        rules = rules.add_rule(PathBeneath::new(
            PathFd::new(device)?,
            AccessFs::ReadFile | AccessFs::WriteFile,
        ))?;
    }
    if rules.restrict_self()?.ruleset == RulesetStatus::NotEnforced {
        return Err("landlock is not enforced".into());
    }
    Err(std::process::Command::new(program).args(args).exec().into())
}

#[cfg(not(target_os = "linux"))]
fn restrict_and_exec(_: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    Err("the sandbox needs Linux".into())
}
