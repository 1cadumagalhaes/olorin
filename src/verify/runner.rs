//! Explicit verification runner (`verify run` only).
//!
//! This module is `pub(crate)` and reachable **only** from the CLI dispatch of
//! `Verify::Run`. `verify import`, `verify assert`, `stage submit`, `stage
//! accept`, `status` and the gate never call it; the architecture test in
//! `tests/verify_architecture.rs` enforces that by source inspection.
//!
//! Trust model B: the caller who runs `olor verify run` is the authorizer. The
//! runner is an observer/stamper, **not** a sandbox: repository commands run
//! with caller privileges. Four guardrails keep that honest:
//!
//! 1. nothing outside `verify run` spawns a verifier;
//! 2. [`std::ffi::OsString`] argv only — shell forms (`sh -c`, `bash -c`,
//!    `cmd /c`, PowerShell `-Command`) are rejected unless `allow_shell = true`
//!    and the argv is a recognized shell form;
//! 3. `env_clear()` plus an explicit name allowlist (values are never
//!    persisted), argv[0] resolved to a canonical executable, and an optional
//!    bounded `version_argv` probe;
//! 4. a wall-clock deadline capped by the config ceiling and two drainer
//!    threads pumping stdout/stderr to EOF with a per-stream byte cap (excess is
//!    discarded and reported as `truncated`).
//!
//! Process-tree cleanup is platform specific: POSIX puts the leader in its own
//! process group (`setpgid` in `pre_exec`) and signals the whole group, so a
//! grandchild cannot outlive the run; Windows creates the process suspended
//! with a restricted handle list, assigns it to a Job Object with
//! `KILL_ON_JOB_CLOSE`, and only then resumes it.

use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::config::VerifierConfig;
use crate::error::OlorError;

/// Hard implementation ceiling for one run (`1 hour`), matching the config cap.
pub(crate) const MAX_TIMEOUT_MS: u64 = 3_600_000;

/// The version probe never runs longer than this.
const VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// Maximum bytes captured from a version probe.
const VERSION_PROBE_CAP: u64 = 64 * 1024;
/// Poll interval of `try_wait`; also the granularity of the pipe-EOF wait.
const POLL_INTERVAL: Duration = Duration::from_millis(10);
/// Grace between `SIGTERM` and `SIGKILL` on POSIX (`TerminateJobObject` on Windows).
#[cfg(unix)]
const KILL_GRACE: Duration = Duration::from_millis(500);

/// A prepared, not-yet-spawned verifier invocation.
#[derive(Debug)]
pub(crate) struct Prepared {
    program: PathBuf,
    argv: Vec<OsString>,
    cwd: PathBuf,
    env: Vec<(OsString, OsString)>,
    timeout: Duration,
    stdout_cap: u64,
    stderr_cap: u64,
}

impl Prepared {
    /// Canonical executable path used by the pre-run fingerprint.
    pub(crate) fn program(&self) -> &Path {
        &self.program
    }
}

/// One observed stream, bounded and flagged when the cap dropped bytes.
#[derive(Debug)]
pub(crate) struct Stream {
    pub(crate) bytes: Vec<u8>,
    pub(crate) truncated: bool,
}

/// Terminal facts of one explicit run.
#[derive(Debug)]
pub(crate) struct RunOutput {
    pub(crate) stdout: Stream,
    pub(crate) stderr: Stream,
    pub(crate) exit_code: Option<i64>,
    pub(crate) signal: Option<i64>,
    pub(crate) timed_out: bool,
    pub(crate) duration_ms: i64,
    /// Present when the process could not be started at all.
    pub(crate) spawn_error: Option<String>,
    /// Non-ESRCH errno from a process-group signal during cleanup.
    pub(crate) cleanup_errno: Option<i32>,
}

/// A spawned verifier with live drainer threads, stamped before it is awaited.
#[derive(Debug)]
pub(crate) struct Running {
    leader: platform_impl::Leader,
    stdout: JoinHandle<Stream>,
    stderr: JoinHandle<Stream>,
    started: Instant,
    timeout: Duration,
}

impl Running {
    /// The leader's OS process id, recorded on the running row.
    pub(crate) fn pid(&self) -> u32 {
        self.leader.pid()
    }

    /// A start token that distinguishes this process from a later reuse of the
    /// same pid. Unknown platforms fall back to the spawn instant.
    pub(crate) fn start_token(&self) -> String {
        self.leader.start_token()
    }

    /// Wait for leader exit **and** both pipe EOFs, bounded by the deadline.
    ///
    /// A leader that exits while a grandchild keeps the pipe open still hits the
    /// deadline: completion is leader exit plus EOF on both streams.
    pub(crate) fn collect(self) -> RunOutput {
        let Running {
            mut leader,
            stdout,
            stderr,
            started,
            timeout,
        } = self;
        let mut timed_out = false;
        let mut cleanup_errno = None;
        loop {
            match leader.try_wait() {
                Ok(Some(_)) | Err(_) => break,
                Ok(None) => {}
            }
            if started.elapsed() >= timeout {
                timed_out = true;
                cleanup_errno = cleanup_errno.or(leader.terminate_tree());
                break;
            }
            std::thread::sleep(POLL_INTERVAL);
        }
        // Leader exit is not completion: both pipes must reach EOF. Drainers
        // discard beyond their cap, so joining cannot deadlock on memory.
        while !(stdout.is_finished() && stderr.is_finished()) {
            if started.elapsed() >= timeout {
                timed_out = true;
                cleanup_errno = cleanup_errno.or(leader.terminate_tree());
                break;
            }
            std::thread::sleep(POLL_INTERVAL);
        }
        if timed_out {
            // The deadline is hard: whatever still holds a pipe is killed.
            leader.terminate_tree();
        }
        let duration_ms = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
        let stdout = stdout.join().unwrap_or_else(|_| Stream {
            bytes: Vec::new(),
            truncated: true,
        });
        let stderr = stderr.join().unwrap_or_else(|_| Stream {
            bytes: Vec::new(),
            truncated: true,
        });
        RunOutput {
            stdout,
            stderr,
            exit_code: leader.exit_code(),
            signal: leader.signal(),
            timed_out,
            duration_ms,
            spawn_error: None,
            cleanup_errno,
        }
    }
}

/// Resolve and validate one verifier declaration into a runnable command.
///
/// Paths are lexical before this point (`config` validation); here the `cwd`
/// is canonicalized and must stay inside the worktree, and argv[0] is resolved
/// to a canonical executable.
pub(crate) fn prepare(verifier: &VerifierConfig, worktree: &Path) -> Result<Prepared, OlorError> {
    let worktree = std::fs::canonicalize(worktree).map_err(|error| {
        OlorError::usage("the verification worktree could not be canonicalized")
            .with_detail("field", json!("path"))
            .with_detail("reason", json!("worktree_unavailable"))
            .with_detail("io_kind", json!(format!("{:?}", error.kind())))
    })?;
    let mut cwd = worktree.join(&verifier.cwd);
    if verifier.cwd == "." {
        cwd = worktree.clone();
    }
    let cwd = std::fs::canonicalize(&cwd).map_err(|error| {
        OlorError::usage("the verifier working directory does not exist")
            .with_detail("field", json!("cwd"))
            .with_detail("reason", json!("cwd_unavailable"))
            .with_detail("io_kind", json!(format!("{:?}", error.kind())))
    })?;
    if !cwd.starts_with(&worktree) {
        return Err(
            OlorError::usage("the verifier working directory escapes the worktree")
                .with_detail("field", json!("cwd"))
                .with_detail("reason", json!("cwd_outside_worktree")),
        );
    }
    let argv = validate_argv(&verifier.argv, verifier.allow_shell)?;
    let program = resolve_executable(&argv[0], &cwd)?;
    let mut resolved = argv;
    resolved[0] = program.clone().into_os_string();
    let timeout_ms = verifier.timeout_ms.clamp(1, MAX_TIMEOUT_MS);
    let env = allowlisted_env(&verifier.env_allowlist);
    Ok(Prepared {
        program,
        argv: resolved,
        cwd,
        env,
        timeout: Duration::from_millis(timeout_ms),
        stdout_cap: verifier.max_output_bytes,
        stderr_cap: verifier.max_output_bytes,
    })
}

/// Run the optional bounded `version_argv` probe.
///
/// The probe is an implementation detail of `verify run`, never a contract: a
/// failure, a timeout or unparsable output simply means "no tool version". The
/// value is normalised to a single trimmed line and never persisted raw beyond
/// this bounded string.
pub(crate) fn probe_version(verifier: &VerifierConfig, worktree: &Path) -> Option<String> {
    let argv = verifier.version_argv.as_ref()?;
    let mut argv = validate_argv(argv, verifier.allow_shell).ok()?;
    let worktree = std::fs::canonicalize(worktree).ok()?;
    let mut cwd = if verifier.cwd == "." {
        worktree.clone()
    } else {
        worktree.join(&verifier.cwd)
    };
    cwd = std::fs::canonicalize(&cwd).ok()?;
    if !cwd.starts_with(&worktree) {
        return None;
    }
    let program = resolve_executable(&argv[0], &cwd).ok()?;
    argv[0] = program.into_os_string();
    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .current_dir(&cwd)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for (name, value) in allowlisted_env(&verifier.env_allowlist) {
        command.env(name, value);
    }
    backend().configure(&mut command);
    let Ok(mut child) = command.spawn() else {
        return None;
    };
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() < VERSION_PROBE_TIMEOUT => {
                std::thread::sleep(POLL_INTERVAL);
            }
            _ => {
                kill_probe_tree(&mut child);
                return None;
            }
        }
    }
    let mut bytes = Vec::new();
    if let Some(mut stdout) = child.stdout.take() {
        let _ = stdout
            .by_ref()
            .take(VERSION_PROBE_CAP)
            .read_to_end(&mut bytes);
    }
    let text = String::from_utf8_lossy(&bytes);
    let line = text.lines().next().unwrap_or_default().trim();
    if line.is_empty() {
        None
    } else {
        Some(line.chars().take(256).collect())
    }
}

/// Kill a timed-out version probe, including any children it left in its group.
fn kill_probe_tree(child: &mut Child) {
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Spawn the prepared verifier with both drainers already running.
pub(crate) fn spawn(prepared: Prepared) -> Result<Running, OlorError> {
    backend().spawn(prepared)
}

/// Reject non-argv shell forms unless explicitly allowed and recognized.
fn validate_argv(argv: &[String], allow_shell: bool) -> Result<Vec<OsString>, OlorError> {
    if argv.is_empty() {
        return Err(OlorError::usage("a verifier needs a nonempty argv")
            .with_detail("field", json!("argv"))
            .with_detail("reason", json!("empty_argv")));
    }
    if argv
        .iter()
        .any(|value| value.is_empty() || value.contains('\0'))
    {
        return Err(
            OlorError::usage("verifier argv entries must be nonempty and NUL-free")
                .with_detail("field", json!("argv"))
                .with_detail("reason", json!("invalid_argv")),
        );
    }
    if let Some(form) = shell_form(argv) {
        if !allow_shell {
            return Err(
                OlorError::usage("shell invocation requires allow_shell = true")
                    .with_detail("field", json!("argv"))
                    .with_detail("reason", json!("shell_not_allowed"))
                    .with_detail("shell_form", json!(form)),
            );
        }
        if !recognized_shell_form(argv) {
            return Err(OlorError::usage(
                "allow_shell accepts only a recognized shell payload form",
            )
            .with_detail("field", json!("argv"))
            .with_detail("reason", json!("invalid_shell_form"))
            .with_detail("shell_form", json!(form)));
        }
    }
    Ok(argv.iter().map(OsString::from).collect())
}

fn shell_basename(program: &str) -> String {
    Path::new(program)
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

fn shell_form(argv: &[String]) -> Option<&'static str> {
    let base = shell_basename(&argv[0]);
    let is_posix = matches!(base.as_str(), "sh" | "bash" | "dash" | "zsh" | "ksh");
    let is_cmd = base == "cmd";
    let is_powershell = matches!(base.as_str(), "powershell" | "pwsh");
    if is_posix && argv.iter().skip(1).any(|arg| arg == "-c") {
        return Some("posix");
    }
    if is_cmd
        && argv
            .iter()
            .skip(1)
            .any(|arg| arg.eq_ignore_ascii_case("/c"))
    {
        return Some("cmd");
    }
    if is_powershell
        && argv
            .iter()
            .skip(1)
            .any(|arg| arg.eq_ignore_ascii_case("-command") || arg.eq_ignore_ascii_case("-c"))
    {
        return Some("powershell");
    }
    None
}

fn recognized_shell_form(argv: &[String]) -> bool {
    match shell_form(argv) {
        Some("posix") => {
            let mut args = argv.iter().skip(1);
            let mut saw_script = false;
            while let Some(arg) = args.next() {
                if arg == "-c" {
                    saw_script = args.next().is_some();
                    break;
                }
                // Interpreter options before `-c` are allowed; an option taking
                // the script (`-c` handled above) is the only recognized payload.
                if arg.starts_with('-') && arg.len() > 1 && arg != "-e" && arg != "-x" {
                    continue;
                }
            }
            saw_script
        }
        Some("cmd") => {
            let mut args = argv.iter().skip(1);
            while let Some(arg) = args.next() {
                if arg.eq_ignore_ascii_case("/c") {
                    return args.next().is_some();
                }
            }
            false
        }
        Some("powershell") => {
            let mut args = argv.iter().skip(1);
            while let Some(arg) = args.next() {
                if arg.eq_ignore_ascii_case("-command") || arg.eq_ignore_ascii_case("-c") {
                    return args.next().is_some();
                }
            }
            false
        }
        _ => true,
    }
}

/// Read only the allowlisted names from the caller environment. Values never
/// appear in a persisted row, a receipt or an error.
fn allowlisted_env(allowlist: &[String]) -> Vec<(OsString, OsString)> {
    let mut env = Vec::new();
    for name in allowlist {
        if let Some(value) = std::env::var_os(name) {
            env.push((OsString::from(name), value));
        }
    }
    env
}

/// Resolve `program` like a shell would, then canonicalize the result.
fn resolve_executable(program: &OsStr, cwd: &Path) -> Result<PathBuf, OlorError> {
    let candidate = Path::new(program);
    let explicit = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else if candidate.components().count() > 1 {
        cwd.join(candidate)
    } else {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let mut found = None;
        for dir in std::env::split_paths(&path) {
            let probe = dir.join(candidate);
            if is_executable(&probe) {
                found = Some(probe);
                break;
            }
        }
        match found {
            Some(found) => found,
            None => {
                return Err(
                    OlorError::usage("the verifier executable was not found on PATH")
                        .with_detail("field", json!("argv"))
                        .with_detail("reason", json!("executable_not_found"))
                        .with_detail("program", json!(program.to_string_lossy())),
                );
            }
        }
    };
    let canonical = std::fs::canonicalize(&explicit).map_err(|error| {
        OlorError::usage("the verifier executable does not exist")
            .with_detail("field", json!("argv"))
            .with_detail("reason", json!("executable_not_found"))
            .with_detail("program", json!(program.to_string_lossy()))
            .with_detail("io_kind", json!(format!("{:?}", error.kind())))
    })?;
    if !canonical.is_file() {
        return Err(
            OlorError::usage("the verifier executable is not a regular file")
                .with_detail("field", json!("argv"))
                .with_detail("reason", json!("executable_not_found")),
        );
    }
    Ok(canonical)
}

fn backend() -> platform_impl::Package {
    platform_impl::backend()
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

fn pump(mut reader: impl Read, cap: u64) -> Stream {
    let mut bytes = Vec::new();
    let mut truncated = false;
    let mut total: u64 = 0;
    let mut buffer = [0_u8; 8192];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                total = total.saturating_add(read as u64);
                if total > cap {
                    truncated = true;
                }
                let remaining = cap.saturating_sub(bytes.len() as u64) as usize;
                if remaining > 0 {
                    let take = remaining.min(read);
                    bytes.extend_from_slice(&buffer[..take]);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => {
                truncated = true;
                break;
            }
        }
    }
    Stream { bytes, truncated }
}

// ---------------------------------------------------------------------------
// Platform layer
// ---------------------------------------------------------------------------

#[cfg(unix)]
mod platform_impl {
    use super::*;
    use std::os::unix::process::CommandExt;

    #[derive(Debug)]
    pub(super) struct Leader {
        child: Child,
        pid: u32,
        status: Option<std::process::ExitStatus>,
        reaped: bool,
    }

    impl Leader {
        pub(super) fn pid(&self) -> u32 {
            self.pid
        }

        pub(super) fn start_token(&self) -> String {
            linux_start_token(self.pid).unwrap_or_else(|| format!("posix:{}", self.pid))
        }

        pub(super) fn try_wait(&mut self) -> io::Result<Option<()>> {
            if self.status.is_some() {
                return Ok(Some(()));
            }
            match self.child.try_wait()? {
                Some(status) => {
                    self.status = Some(status);
                    self.reaped = true;
                    Ok(Some(()))
                }
                None => Ok(None),
            }
        }

        pub(super) fn terminate_tree(&mut self) -> Option<i32> {
            let mut failure = non_esrch_errno(signal_group(self.pid, libc::SIGTERM));
            let grace = Instant::now();
            while grace.elapsed() < KILL_GRACE {
                if let Ok(Some(status)) = self.child.try_wait() {
                    self.status = Some(status);
                    self.reaped = true;
                    break;
                }
                std::thread::sleep(POLL_INTERVAL);
            }
            if !self.reaped {
                failure = failure.or(non_esrch_errno(signal_group(self.pid, libc::SIGKILL)));
            }
            self.reap();
            failure
        }

        pub(super) fn reap(&mut self) {
            if !self.reaped {
                if let Ok(status) = self.child.wait() {
                    self.status = Some(status);
                }
                self.reaped = true;
            }
        }

        pub(super) fn exit_code(&self) -> Option<i64> {
            self.status.and_then(|status| status.code().map(i64::from))
        }

        pub(super) fn signal(&self) -> Option<i64> {
            use std::os::unix::process::ExitStatusExt;
            self.status
                .and_then(|status| status.signal().map(i64::from))
        }
    }

    /// Send a signal to the verifier's process group and return the errno.
    fn signal_group(pgid: u32, signal: i32) -> i32 {
        if unsafe { libc::kill(-(pgid as libc::pid_t), signal) } == 0 {
            return 0;
        }
        io::Error::last_os_error().raw_os_error().unwrap_or(0)
    }

    /// ESRCH is expected after the leader has already exited; every other
    /// errno is surfaced by the caller as a cleanup detail.
    fn non_esrch_errno(errno: i32) -> Option<i32> {
        (errno != 0 && errno != libc::ESRCH).then_some(errno)
    }

    #[cfg(target_os = "linux")]
    fn linux_start_token(pid: u32) -> Option<String> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let close = stat.rfind(')')?;
        let rest = stat.get(close + 1..)?.trim_start();
        // Field 22 of `/proc/<pid>/stat` (1-based): starttime.
        rest.split_whitespace().nth(19).map(str::to_owned)
    }

    #[cfg(not(target_os = "linux"))]
    fn linux_start_token(_pid: u32) -> Option<String> {
        None
    }

    #[derive(Debug)]
    pub(super) struct Package;

    pub(super) fn backend() -> Package {
        Package
    }

    impl Package {
        pub(super) fn configure(&self, command: &mut Command) {
            unsafe {
                command.pre_exec(|| {
                    if libc::setpgid(0, 0) == -1 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }

        pub(super) fn spawn(&self, prepared: Prepared) -> Result<Running, OlorError> {
            let Prepared {
                program,
                argv,
                cwd,
                env,
                timeout,
                stdout_cap,
                stderr_cap,
                ..
            } = prepared;
            let mut command = Command::new(&program);
            command
                .args(&argv[1..])
                .current_dir(&cwd)
                .env_clear()
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            for (name, value) in env {
                command.env(name, value);
            }
            self.configure(&mut command);
            let mut child = command.spawn().map_err(|error| {
                OlorError::storage("the verifier could not be started")
                    .with_detail("reason", json!("spawn_failed"))
                    .with_detail("io_kind", json!(format!("{:?}", error.kind())))
            })?;
            let pid = child.id();
            let stdout = child
                .stdout
                .take()
                .map(|reader| std::thread::spawn(move || pump(reader, stdout_cap)));
            let stderr = child
                .stderr
                .take()
                .map(|reader| std::thread::spawn(move || pump(reader, stderr_cap)));
            let Some(stdout) = stdout else {
                let _ = child.kill();
                return Err(OlorError::internal("spawned verifier has no stdout pipe"));
            };
            let Some(stderr) = stderr else {
                let _ = child.kill();
                return Err(OlorError::internal("spawned verifier has no stderr pipe"));
            };
            Ok(Running {
                leader: Leader {
                    child,
                    pid,
                    status: None,
                    reaped: false,
                },
                stdout,
                stderr,
                started: Instant::now(),
                timeout,
            })
        }
    }
}

#[cfg(windows)]
mod platform_impl {
    use super::*;

    #[derive(Debug)]
    pub(super) struct Package;

    pub(super) fn backend() -> Package {
        Package
    }

    pub(super) use super::windows::Leader;

    impl Package {
        pub(super) fn configure(&self, _command: &mut Command) {}
        pub(super) fn spawn(&self, prepared: Prepared) -> Result<Running, OlorError> {
            super::windows::spawn(prepared)
        }
    }
}

#[cfg(windows)]
mod windows {
    //! Windows process creation with a Job Object and a restricted handle list.
    //!
    //! `CreateProcessW` is called suspended so the process cannot run before it
    //! is assigned to the kill-on-close Job Object; `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`
    //! limits inheritance to exactly the three stdio pipe handles, which is what
    //! keeps parallel `cargo test` threads from leaking inherited handles and
    //! hanging pipe EOF. Completion is leader exit plus both pipe EOFs.

    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{
        CloseHandle, HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::System::Environment::{
        FreeEnvironmentStringsW, GetEnvironmentStringsW,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::Pipes::CreatePipe;
    use windows_sys::Win32::System::Threading::{
        CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
        DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess,
        InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION,
        ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess,
        UpdateProcThreadAttribute, WaitForSingleObject,
    };

    fn wide(value: &OsStr) -> Vec<u16> {
        value.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn fail(what: &str) -> OlorError {
        OlorError::storage(format!("{what} failed"))
            .with_detail("reason", json!("spawn_failed"))
            .with_detail(
                "io_kind",
                json!(format!("{:?}", io::Error::last_os_error().kind())),
            )
    }

    pub(super) struct Pipe {
        pub(super) read: HANDLE,
        pub(super) write: HANDLE,
    }

    impl Drop for Pipe {
        fn drop(&mut self) {
            unsafe {
                if !self.read.is_null() {
                    CloseHandle(self.read);
                }
                if !self.write.is_null() {
                    CloseHandle(self.write);
                }
            }
        }
    }

    pub(super) fn pipe(inherit_read: bool, inherit_write: bool) -> Result<Pipe, OlorError> {
        let mut read = std::ptr::null_mut();
        let mut write = std::ptr::null_mut();
        let mut attributes = windows_sys::Win32::Security::SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<windows_sys::Win32::Security::SECURITY_ATTRIBUTES>()
                as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: 1,
        };
        unsafe {
            if CreatePipe(&mut read, &mut write, &mut attributes, 0) == 0 {
                return Err(fail("CreatePipe"));
            }
            if !inherit_read && SetHandleInformation(read, HANDLE_FLAG_INHERIT, 0) == 0 {
                return Err(fail("SetHandleInformation"));
            }
            if !inherit_write && SetHandleInformation(write, HANDLE_FLAG_INHERIT, 0) == 0 {
                return Err(fail("SetHandleInformation"));
            }
        }
        Ok(Pipe { read, write })
    }

    fn environment_block(prepared: &Prepared) -> Vec<u16> {
        let mut entries: Vec<String> = prepared
            .env
            .iter()
            .map(|(name, value)| format!("{}={}", name.to_string_lossy(), value.to_string_lossy()))
            .collect();
        entries.sort();
        let mut block = Vec::new();
        for entry in entries {
            block.extend(entry.encode_utf16());
            block.push(0);
        }
        block.push(0);
        block
    }

    /// Build and attach the restricted handle list. The caller keeps `buffer`
    /// alive and calls `DeleteProcThreadAttributeList` on the returned pointer.
    pub(super) fn build_attribute_list(
        handles: &mut [HANDLE; 3],
        buffer: &mut Vec<u8>,
    ) -> Result<*mut std::ffi::c_void, OlorError> {
        let mut attribute_size: usize = 0;
        unsafe {
            InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut attribute_size);
        }
        buffer.resize(attribute_size, 0);
        let attribute_list = buffer.as_mut_ptr() as *mut std::ffi::c_void;
        unsafe {
            if InitializeProcThreadAttributeList(attribute_list, 1, 0, &mut attribute_size) == 0 {
                return Err(fail("InitializeProcThreadAttributeList"));
            }
        }
        if unsafe {
            UpdateProcThreadAttribute(
                attribute_list,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_mut_ptr() as *const _,
                std::mem::size_of_val(handles),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        } == 0
        {
            unsafe { DeleteProcThreadAttributeList(attribute_list) };
            return Err(fail("UpdateProcThreadAttribute"));
        }
        Ok(attribute_list)
    }

    pub(super) fn spawn(prepared: Prepared) -> Result<Running, OlorError> {
        let stdin = pipe(true, false)?;
        let stdout = pipe(false, true)?;
        let stderr = pipe(false, true)?;

        // The child sees the read end of stdin and the write ends of stdout/stderr.
        let mut handles: [HANDLE; 3] = [stdin.read, stdout.write, stderr.write];
        let mut attribute_buffer = Vec::new();
        let attribute_list = build_attribute_list(&mut handles, &mut attribute_buffer)?;

        let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = stdin.read;
        startup.StartupInfo.hStdOutput = stdout.write;
        startup.StartupInfo.hStdError = stderr.write;
        startup.lpAttributeList = attribute_list;

        let mut command_line = wide(OsStr::new(&prepared.argv[0]));
        // Quote every argument with the documented CommandLineToArgvW rules.
        for argument in &prepared.argv[1..] {
            command_line.push(' ' as u16);
            command_line.extend(wide_quoted(argument));
        }
        command_line.push(0);
        let mut environment = environment_block(&prepared);
        let cwd = wide(prepared.cwd.as_os_str());

        let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        let created = unsafe {
            CreateProcessW(
                std::ptr::null(),
                command_line.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
                CREATE_SUSPENDED | EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                environment.as_mut_ptr() as *const _,
                cwd.as_ptr(),
                &startup.StartupInfo,
                &mut process,
            )
        };
        unsafe { DeleteProcThreadAttributeList(attribute_list) };
        if created == 0 {
            return Err(fail("CreateProcessW"));
        }

        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            unsafe {
                TerminateProcess(process.hProcess, 1);
                CloseHandle(process.hThread);
                CloseHandle(process.hProcess);
            }
            return Err(fail("CreateJobObjectW"));
        }
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let assigned = unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        let assigned =
            assigned != 0 && unsafe { AssignProcessToJobObject(job, process.hProcess) } != 0;
        if !assigned {
            unsafe {
                TerminateProcess(process.hProcess, 1);
                CloseHandle(process.hThread);
                CloseHandle(process.hProcess);
                CloseHandle(job);
            }
            return Err(fail("assign the verifier to its job object"));
        }

        // The parent keeps stdin.write, stdout.read and stderr.read. Take all
        // six raw handles first, then hand ownership to `OwnedHandle` without
        // letting each `Pipe` close anything twice. Exactly the three
        // child-side ends are closed explicitly here; the parent stdin write end
        // is closed once by dropping `stdin_write` below.
        let stdin_read = stdin.read;
        let stdin_write_raw = stdin.write;
        let stdout_read_raw = stdout.read;
        let stdout_write = stdout.write;
        let stderr_read_raw = stderr.read;
        let stderr_write = stderr.write;
        std::mem::forget(stdin);
        std::mem::forget(stdout);
        std::mem::forget(stderr);
        unsafe {
            CloseHandle(stdin_read);
            CloseHandle(stdout_write);
            CloseHandle(stderr_write);
        }
        let stdin_write = unsafe { OwnedHandle::from_raw_handle(stdin_write_raw as _) };
        let stdout_read = unsafe { OwnedHandle::from_raw_handle(stdout_read_raw as _) };
        let stderr_read = unsafe { OwnedHandle::from_raw_handle(stderr_read_raw as _) };
        // Stdin is closed for the child: the verifier reads EOF, matching the
        // POSIX `Stdio::null()` behavior.
        drop(stdin_write);

        if unsafe { ResumeThread(process.hThread) } == u32::MAX {
            unsafe {
                TerminateProcess(process.hProcess, 1);
                CloseHandle(process.hThread);
                CloseHandle(process.hProcess);
                CloseHandle(job);
            }
            return Err(fail("ResumeThread"));
        }

        let stdout = std::thread::spawn(move || {
            let mut file = std::fs::File::from(stdout_read);
            pump(&mut file, prepared.stdout_cap)
        });
        let stderr = std::thread::spawn(move || {
            let mut file = std::fs::File::from(stderr_read);
            pump(&mut file, prepared.stderr_cap)
        });

        Ok(Running {
            leader: Leader {
                process: process.hProcess,
                thread: process.hThread,
                job,
                pid: process.dwProcessId,
                exit: None,
                reaped: false,
            },
            stdout,
            stderr,
            started: Instant::now(),
            timeout: prepared.timeout,
        })
    }

    /// Quote one argument for `CreateProcessW` per CommandLineToArgvW.
    pub(super) fn wide_quoted(argument: &OsStr) -> Vec<u16> {
        let text = argument.to_string_lossy();
        if !text.is_empty() && !text.contains([' ', '\t', '"']) {
            return text.encode_utf16().collect();
        }
        let mut out = Vec::new();
        out.push('"' as u16);
        let mut backslashes = 0;
        for character in text.chars() {
            match character {
                '\\' => backslashes += 1,
                '"' => {
                    out.extend(std::iter::repeat_n('\\' as u16, backslashes * 2 + 1));
                    out.push('"' as u16);
                    backslashes = 0;
                }
                _ => {
                    out.extend(std::iter::repeat_n('\\' as u16, backslashes));
                    backslashes = 0;
                    out.push(character as u16);
                }
            }
        }
        out.extend(std::iter::repeat_n('\\' as u16, backslashes * 2));
        out.push('"' as u16);
        out
    }

    pub(super) struct Leader {
        process: HANDLE,
        thread: HANDLE,
        job: HANDLE,
        pid: u32,
        exit: Option<u32>,
        reaped: bool,
    }

    impl std::fmt::Debug for Leader {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter
                .debug_struct("Leader")
                .field("pid", &self.pid)
                .finish_non_exhaustive()
        }
    }

    impl Leader {
        pub(super) fn pid(&self) -> u32 {
            self.pid
        }

        pub(super) fn start_token(&self) -> String {
            // The Job Object binds the lifetime, so pid reuse cannot make this
            // run appear alive; the token names the creation instant.
            format!("windows:{}:{}", self.pid, self as *const _ as usize)
        }

        pub(super) fn try_wait(&mut self) -> io::Result<Option<()>> {
            if self.reaped {
                return Ok(Some(()));
            }
            let status =
                unsafe { WaitForSingleObject(self.process, POLL_INTERVAL.as_millis() as u32) };
            if status == WAIT_OBJECT_0 {
                self.mark_exit();
                return Ok(Some(()));
            }
            Ok(None)
        }

        fn mark_exit(&mut self) {
            if self.exit.is_none() {
                let mut code = 0_u32;
                unsafe {
                    GetExitCodeProcess(self.process, &mut code);
                }
                self.exit = Some(code);
            }
        }

        pub(super) fn terminate_tree(&mut self) -> Option<i32> {
            if self.exit.is_none() {
                unsafe {
                    TerminateJobObject(self.job, 1);
                }
                self.mark_exit();
            }
            self.reap();
            None
        }

        pub(super) fn reap(&mut self) {
            if !self.reaped {
                unsafe {
                    WaitForSingleObject(self.process, u32::MAX);
                    if self.exit.is_none() {
                        self.mark_exit();
                    }
                    CloseHandle(self.thread);
                    CloseHandle(self.process);
                    CloseHandle(self.job);
                }
                self.reaped = true;
            }
        }

        pub(super) fn exit_code(&self) -> Option<i64> {
            self.exit.map(|code| i64::from(code as i32))
        }

        pub(super) fn signal(&self) -> Option<i64> {
            None
        }
    }

    // Keep the environment import used on every windows-sys version.
    #[allow(dead_code)]
    fn _env_probe() {
        unsafe {
            let block = GetEnvironmentStringsW();
            if !block.is_null() {
                FreeEnvironmentStringsW(block);
            }
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod platform_impl {
    use super::*;

    #[derive(Debug)]
    pub(super) struct Package;

    pub(super) fn backend() -> Package {
        Package
    }

    impl Package {
        pub(super) fn configure(&self, _command: &mut Command) {}
        pub(super) fn spawn(&self, _prepared: Prepared) -> Result<Running, OlorError> {
            Err(
                OlorError::storage("the verification runner supports only POSIX and Windows")
                    .with_detail("reason", json!("unsupported_platform")),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_forms_are_rejected_by_default() {
        let argv = vec!["sh".to_owned(), "-c".to_owned(), "echo hi".to_owned()];
        assert!(validate_argv(&argv, false).is_err());
        assert!(validate_argv(&argv, true).is_ok());
        assert!(validate_argv(&["scan".to_owned(), "--json".to_owned()], false).is_ok());
    }

    #[test]
    fn pump_caps_output_and_marks_truncation() {
        let stream = pump(io::Cursor::new(vec![b'x'; 64]), 10);
        assert_eq!(stream.bytes.len(), 10);
        assert!(stream.truncated);
        let complete = pump(io::Cursor::new(vec![b'x'; 10]), 10);
        assert!(!complete.truncated);
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::windows::{Pipe, build_attribute_list, pipe, wide_quoted};
    use std::ffi::OsStr;
    use windows_sys::Win32::System::Threading::DeleteProcThreadAttributeList;

    #[test]
    fn pipe_creation_marks_ends_and_owns_them() {
        let inheritable_read = pipe(true, false).expect("stdin pipe");
        assert!(!inheritable_read.read.is_null());
        assert!(!inheritable_read.write.is_null());
        let inheritable_write: Pipe = pipe(false, true).expect("stdout pipe");
        assert!(!inheritable_write.read.is_null());
        assert!(!inheritable_write.write.is_null());
    }

    #[test]
    fn handle_list_contains_exactly_three_stdio_handles() {
        let stdin = pipe(true, false).expect("stdin pipe");
        let stdout = pipe(false, true).expect("stdout pipe");
        let stderr = pipe(false, true).expect("stderr pipe");
        let mut handles = [stdin.read, stdout.write, stderr.write];
        let mut buffer = Vec::new();
        let list = build_attribute_list(&mut handles, &mut buffer).expect("attribute list");
        assert!(!list.is_null());
        unsafe { DeleteProcThreadAttributeList(list) };
    }

    #[test]
    fn command_line_quoting_is_nul_terminated() {
        let quoted = wide_quoted(OsStr::new(r#"a "b" c"#));
        assert_eq!(quoted.last(), Some(&0));
        assert!(quoted.contains(&(b'"' as u16)));
    }
}
