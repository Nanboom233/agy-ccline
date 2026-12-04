//! Wrapper that enriches Antigravity statusline JSON before running a target statusline command.
//!
//! Reads statusline JSON from stdin and adds local session, Git, and PR metadata.
//! Updates optional `ccline` bridge state, injects an in-memory transcript hook, and runs the target.
mod db;
mod git;
mod hook;
mod metrics;
mod pb;

use serde_json::{json, Map, Value};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Maximum time the target may run before termination.
const TARGET_EXECUTION_LIMIT: Duration = Duration::from_millis(4_500);
/// Maximum stdout bytes retained from the target.
const MAX_TARGET_STDOUT_BYTES: usize = 256 * 1024;

/// FNV-1a offset basis for 64-bit hashes.
pub(crate) const FNV_OFFSET: u64 = 0xcbf29ce484222325;

/// Folds `bytes` into a 64-bit FNV-1a hash.
pub(crate) fn fnv1a_with(bytes: &[u8], mut hash: u64) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Identifies transient I/O errors (`WouldBlock`, `Interrupted`, or Windows `os error 32` sharing violations).
pub(crate) fn is_transient_io(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    ) || (cfg!(windows) && error.raw_os_error() == Some(32))
}

fn is_valid_dir(path: &Path, mode: u32) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.file_type().is_dir() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if mode == 0o700 && (meta.permissions().mode() & 0o077 != 0) {
            return false;
        }
    }
    #[cfg(not(unix))]
    let _ = mode;
    true
}

fn ensure_dir(path: &Path, mode: u32) -> Option<PathBuf> {
    match fs::symlink_metadata(path) {
        Ok(_) => {
            return is_valid_dir(path, mode).then(|| path.to_path_buf());
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return None,
    }
    #[cfg(unix)]
    let created = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.mode(mode);
        builder.create(path)
    };
    #[cfg(not(unix))]
    let created = fs::create_dir(path);
    match created {
        Ok(()) =>
        {
            #[cfg(unix)]
            if mode == 0o1777 {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(mode)).ok()?;
            }
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(_) => return None,
    }
    is_valid_dir(path, mode).then(|| path.to_path_buf())
}

/// Creates `<temp_dir>/agy-ccline/<home_hash>` or a child `<subdir>`.
///
/// On Unix, `agy-ccline/` uses mode `0o1777` and child directories use `0o700`.
pub(crate) fn user_cache_dir(home: Option<&Path>, subdir: Option<&str>) -> Option<PathBuf> {
    let root = ensure_dir(&std::env::temp_dir().join("agy-ccline"), 0o1777)?;
    let short_hash = match home {
        Some(home) => {
            let hash = fnv1a_with(home.as_os_str().as_encoded_bytes(), FNV_OFFSET);
            format!("{:08x}", (hash ^ (hash >> 32)) as u32)
        }
        None => "default".to_owned(),
    };
    let user_root = ensure_dir(&root.join(short_hash), 0o700)?;
    if let Some(subdir) = subdir {
        return ensure_dir(&user_root.join(subdir), 0o700);
    }
    Some(user_root)
}

/// Checks whether `key` is absent or null.
pub(crate) fn absent(map: &Map<String, Value>, key: &str) -> bool {
    map.get(key).is_none_or(Value::is_null)
}

/// Reads a non-empty string value.
pub(crate) fn non_empty_str(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

/// Reads `key` from the process environment when its value is non-empty.
pub(crate) fn non_empty_env(key: &str) -> Option<OsString> {
    std::env::var_os(key).filter(|value| !value.is_empty())
}

/// Derives `effort` from `model.effort` and strips its trailing `(<effort>)` from `display_name`.
fn extract_effort(object: &mut Map<String, Value>) {
    if !absent(object, "effort") {
        return;
    }
    let Some(Value::Object(model)) = object.get_mut("model") else {
        return;
    };
    let Some(effort) = non_empty_str(model.get("effort")).map(str::to_owned) else {
        return;
    };
    if let Some(shortened) = non_empty_str(model.get("display_name"))
        .and_then(|display| display.trim_end().strip_suffix(')'))
        .and_then(|text| text.rsplit_once('('))
        .filter(|(_, inner)| inner.eq_ignore_ascii_case(&effort))
        .map(|(prefix, _)| prefix.trim_end())
        .filter(|shortened| !shortened.is_empty())
    {
        model.insert("display_name".to_owned(), json!(shortened));
    }
    object.insert("effort".to_owned(), json!({"level": effort}));
}

/// Writes JSON atomically through an exclusive sibling temporary file (`0o600` on Unix).
///
/// Removes a stale `<name>.<pid>.tmp` file left by a prior process with the same PID and retries once.
pub(crate) fn write_json_atomic(path: &Path, value: &Value) -> Option<()> {
    let temporary_path = path.with_extension(format!("{}.tmp", std::process::id()));
    let open_temp = || {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(&temporary_path)
    };
    let file = match open_temp() {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let _ = fs::remove_file(&temporary_path);
            open_temp().ok()?
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(path.parent()?).ok()?;
            open_temp().ok()?
        }
        Err(_) => return None,
    };
    let result = (|| {
        let mut writer = BufWriter::new(file);
        serde_json::to_writer(&mut writer, value).ok()?;
        writer.flush().ok()?;
        drop(writer);
        fs::rename(&temporary_path, path).ok()
    })();
    if result.is_none() {
        let _ = fs::remove_file(&temporary_path);
    }
    result
}

type CaptureState = Arc<(Mutex<(Vec<u8>, bool)>, Condvar)>;

/// Bounded prefix capture for a child process pipe.
pub(crate) struct PipeCapture {
    /// Shared captured bytes and end-of-pipe flag.
    state: CaptureState,
}

impl PipeCapture {
    /// Waits for pipe EOF or `timeout` to expire.
    pub(crate) fn wait_eof_timeout(&self, timeout: Duration) -> (Vec<u8>, bool) {
        let (lock, condvar) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let deadline = Instant::now() + timeout;
        while !guard.1 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let (next_guard, result) = match condvar.wait_timeout(guard, remaining) {
                Ok(value) => value,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard = next_guard;
            if result.timed_out() {
                break;
            }
        }
        (guard.0.clone(), guard.1)
    }
}

/// Starts a reader thread that retains at most `limit` bytes and drains the rest.
pub(crate) fn spawn_pipe_capture<R: Read + Send + 'static>(
    mut pipe: R,
    limit: usize,
) -> PipeCapture {
    let state = Arc::new((Mutex::new((Vec::new(), false)), Condvar::new()));
    let thread_state = Arc::clone(&state);
    thread::spawn(move || {
        let mut buffer = [0u8; 8192];
        loop {
            match pipe.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => {
                    let reached_limit = {
                        let (lock, _) = &*thread_state;
                        let mut guard =
                            lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                        let available = limit.saturating_sub(guard.0.len());
                        let keep = available.min(count);
                        if keep > 0 {
                            guard.0.extend_from_slice(&buffer[..keep]);
                        }
                        guard.0.len() >= limit
                    };
                    if reached_limit {
                        let _ = io::copy(&mut pipe, &mut io::sink());
                        break;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        let (lock, condvar) = &*thread_state;
        let mut guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.1 = true;
        condvar.notify_all();
    });
    PipeCapture { state }
}

/// Terminates a Unix process group or a Windows process tree after validating the process identifier.
pub(crate) fn terminate_process_tree(pid: u32) {
    if pid <= 1 || pid == std::process::id() {
        return;
    }
    #[cfg(unix)]
    {
        if pid > i32::MAX as u32 {
            return;
        }
        use std::os::unix::process::CommandExt;
        let group = format!("-{pid}");
        let _ = Command::new("/bin/kill")
            .args(["-s", "KILL", "--", &group])
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let taskkill = non_empty_env("SystemRoot")
            .map(|root| PathBuf::from(root).join("System32").join("taskkill.exe"))
            .unwrap_or_else(|| PathBuf::from("taskkill"));
        let _ = Command::new(taskkill)
            .args(["/F", "/T", "/PID", &pid.to_string()])
            // CREATE_NO_WINDOW prevents a flash console window when spawning taskkill.
            .creation_flags(0x08000000)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Polls `child` with exponential backoff until it exits or `deadline` passes.
///
/// Sleeps grow from 1 ms to 25 ms and never pass `deadline`.
pub(crate) fn wait_child_until(
    child: &mut Child,
    deadline: Instant,
) -> io::Result<Option<ExitStatus>> {
    let mut poll_ms: u64 = 1;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(poll_ms).min(deadline.saturating_duration_since(now)));
        poll_ms = (poll_ms * 2).min(25);
    }
}

fn run_target(
    target: &OsStr,
    args: &[OsString],
    env_overrides: &[(OsString, OsString)],
    stdin_bytes: Vec<u8>,
) {
    let mut command = Command::new(target);
    command
        .args(args)
        .env_remove("AGY_CCLINE_PR_WORKER")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    for (key, value) in env_overrides {
        command.env(key, value);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(_) => {
            let target_label = sanitize_diagnostic(Path::new(target).file_name().unwrap_or(target));
            println!("agy-ccline: failed to start {target_label}");
            return;
        }
    };
    if let Some(mut stdin) = child.stdin.take() {
        thread::spawn(move || {
            let mut writer = BufWriter::new(&mut stdin);
            let _ = writer.write_all(&stdin_bytes);
            let _ = writer.flush();
        });
    }
    let capture = child
        .stdout
        .take()
        .map(|stdout| spawn_pipe_capture(stdout, MAX_TARGET_STDOUT_BYTES));
    let deadline = Instant::now() + TARGET_EXECUTION_LIMIT;
    let status = wait_child_until(&mut child, deadline).ok().flatten();
    let Some(status) = status else {
        terminate_process_tree(child.id());
        let _ = child.kill();
        let _ = child.wait();
        return;
    };
    if status.success() {
        if let Some(capture) = capture {
            // Bound stdout EOF wait so detached grandchildren that inherit stdout cannot stall exit.
            let (output, _) = capture.wait_eof_timeout(Duration::from_millis(50));
            let _ = io::stdout().write_all(&output);
        }
    }
}

fn sanitize_diagnostic(value: &OsStr) -> String {
    value
        .to_string_lossy()
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

/// Parses the target command and its arguments.
///
/// Prints usage or a diagnostic on failure.
fn parse_target() -> Option<(OsString, Vec<OsString>)> {
    let mut args = std::env::args_os().skip(1);
    let target = match args.next() {
        Some(arg) if arg == OsStr::new("--") => args.next(),
        Some(arg) if arg == OsStr::new("-h") || arg == OsStr::new("--help") => {
            println!("usage: agy-ccline [--] <target> [args...]");
            return None;
        }
        Some(arg) if arg.as_encoded_bytes().starts_with(b"-") && arg != OsStr::new("-") => {
            let option = sanitize_diagnostic(&arg);
            println!(
                "agy-ccline: unknown option '{option}'; use agy-ccline [--] <target> [args...]"
            );
            return None;
        }
        target => target,
    };
    let Some(target) = target.filter(|arg| !arg.is_empty()) else {
        println!("agy-ccline: missing target command; use agy-ccline [--] <target> [args...]");
        return None;
    };
    Some((target, args.collect()))
}

/// Per-run facts shared by the stdin transforms.
struct RunContext {
    /// User home directory from `HOME` or `USERPROFILE`.
    home: Option<PathBuf>,
    /// Current Unix time in milliseconds.
    now_ms: i64,
    /// Upstream session identifier from stdin.
    session_id: Option<String>,
    /// Model identifier from stdin.
    model_id: Option<String>,
    /// Model display name from stdin.
    model_display: Option<String>,
    /// Current working directory from stdin.
    cwd: Option<String>,
    /// Directory inspected for Git metadata, preferring `workspace.current_dir` over `cwd`.
    start_dir: Option<PathBuf>,
    /// Terminal width from stdin when positive.
    terminal_width: Option<u64>,
}

impl RunContext {
    /// Reads the session header from stdin JSON, the clock, and the environment.
    fn new(object: &mut Map<String, Value>) -> Self {
        extract_effort(object);
        let model = object.get("model");
        let model_id = model
            .and_then(|model| model.get("id"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let model_display = model
            .and_then(|model| model.get("display_name"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let cwd = non_empty_str(object.get("cwd")).map(str::to_owned);
        let start_dir = non_empty_str(
            object
                .get("workspace")
                .and_then(|workspace| workspace.get("current_dir")),
        )
        .or(cwd.as_deref())
        .map(PathBuf::from);
        #[cfg(windows)]
        let home = non_empty_env("USERPROFILE");
        #[cfg(not(windows))]
        let home = non_empty_env("HOME");
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis() as i64)
            .unwrap_or(0);
        Self {
            home: home.map(PathBuf::from),
            now_ms,
            session_id: object
                .get("session_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            model_id,
            model_display,
            cwd,
            start_dir,
            terminal_width: object
                .get("terminal_width")
                .and_then(Value::as_u64)
                .filter(|width| *width > 0),
        }
    }

    fn model_label(&self) -> Option<&str> {
        self.model_display.as_deref().or(self.model_id.as_deref())
    }
}

fn backfill_workspace(object: &mut Map<String, Value>, run: &mut RunContext) {
    let workspace_dir = non_empty_str(
        object
            .get("workspace")
            .and_then(|workspace| workspace.get("current_dir")),
    )
    .map(str::to_owned);
    if run.cwd.is_none() {
        if let Some(dir) = workspace_dir {
            object.insert("cwd".to_owned(), json!(dir));
            run.cwd = Some(dir);
        }
    } else if let Some(dir) = run.cwd.as_deref() {
        let create_workspace = absent(object, "workspace");
        let insert_into_workspace = !create_workspace
            && object
                .get("workspace")
                .and_then(|workspace| workspace.as_object())
                .is_some_and(|workspace| match workspace.get("current_dir") {
                    None | Some(Value::Null) => true,
                    Some(Value::String(value)) => value.is_empty(),
                    Some(_) => false,
                });
        if create_workspace {
            object.insert("workspace".to_owned(), json!({"current_dir": dir}));
        } else if insert_into_workspace {
            if let Some(Value::Object(workspace)) = object.get_mut("workspace") {
                workspace.insert("current_dir".to_owned(), json!(dir));
            }
        }
    }
    if let Some(workspace) = object.get_mut("workspace").and_then(Value::as_object_mut) {
        if absent(workspace, "added_dirs") {
            // Default added_dirs to [] on object workspaces because Claude Code and ccline expect an array.
            workspace.insert("added_dirs".to_owned(), json!([]));
        }
    }
}

/// Adds worktree, repository, and pull-request metadata for the start directory.
fn enrich_git(object: &mut Map<String, Value>, run: &RunContext) {
    let Some(meta) = run
        .start_dir
        .as_deref()
        .and_then(git::read_workspace_metadata)
    else {
        return;
    };
    if meta.worktree.is_some() || meta.repo.is_some() {
        if let Some(workspace) = object.get_mut("workspace").and_then(Value::as_object_mut) {
            if let Some(worktree) = &meta.worktree {
                if absent(workspace, "git_worktree") {
                    workspace.insert("git_worktree".to_owned(), json!(worktree.name));
                }
            }
            if let Some((host, owner, name)) = &meta.repo {
                if absent(workspace, "repo") {
                    workspace.insert(
                        "repo".to_owned(),
                        json!({"host": host, "owner": owner, "name": name}),
                    );
                }
            }
        }
    }
    if absent(object, "worktree") {
        if let Some(worktree) = &meta.worktree {
            let mut map = Map::new();
            map.insert("name".to_owned(), json!(worktree.name));
            map.insert(
                "path".to_owned(),
                json!(meta.checkout_root.to_string_lossy()),
            );
            if let Some(branch) = meta.branch.as_deref() {
                map.insert("branch".to_owned(), json!(branch));
            }
            if let Some(cwd) = worktree.original_cwd.as_deref() {
                map.insert("original_cwd".to_owned(), json!(cwd.to_string_lossy()));
            }
            if let Some(branch) = worktree.original_branch.as_deref() {
                map.insert("original_branch".to_owned(), json!(branch));
            }
            object.insert("worktree".to_owned(), Value::Object(map));
        }
    }
    if absent(object, "pr") {
        let now_secs = (run.now_ms / 1000) as u64;
        if let Some(pr_value) = git::resolve_pr(&meta, run.home.as_deref(), now_secs) {
            object.insert("pr".to_owned(), pr_value);
        }
    }
}

/// Builds child environment overrides and adds the virtual transcript path.
fn child_env(
    object: &mut Map<String, Value>,
    run: &RunContext,
    outcome: &metrics::SessionOutcome,
) -> Vec<(OsString, OsString)> {
    let mut env_overrides: Vec<(OsString, OsString)> = Vec::new();
    if let Some(width) = run.terminal_width {
        env_overrides.push(("COLUMNS".into(), width.to_string().into()));
    }
    let plan = hook::prepare(hook::HookInput {
        session_id: run.session_id.as_deref(),
        session_name: non_empty_str(object.get("session_name")),
        cwd: run.cwd.as_deref(),
        model: run.model_label(),
        home: run.home.as_deref(),
        prior_usage: outcome.prior_usage,
        latest_usage: outcome.latest_usage,
        step_time_bounds: outcome
            .session_metrics
            .as_ref()
            .and_then(|metrics| metrics.step_time_bounds),
        prior_cost_usd: outcome.prior_cost_usd,
        latest_cost_usd: outcome.latest_cost_usd,
        now_ms: run.now_ms,
    });
    if let Some(plan) = plan {
        object.insert(
            "transcript_path".to_owned(),
            json!(plan.transcript_path.as_str()),
        );
        env_overrides.push(("NODE_OPTIONS".into(), plan.node_options.into()));
        env_overrides.push(("AGY_CLAUDE_HOOK_PAYLOAD".into(), plan.payload_env.into()));
    }
    env_overrides
}

fn main() {
    // Internal PR worker dispatch runs before CLI parsing.
    if std::env::var_os("AGY_CCLINE_PR_WORKER").as_deref() == Some(OsStr::new("1")) {
        git::run_pr_worker();
        return;
    }
    let Some((target, args)) = parse_target() else {
        return;
    };
    let mut raw_input = Vec::new();
    if std::io::stdin().lock().read_to_end(&mut raw_input).is_err() {
        return;
    }
    let Ok(mut input) = serde_json::from_slice::<Value>(&raw_input) else {
        return;
    };
    let Some(object) = input.as_object_mut() else {
        return;
    };
    let mut run = RunContext::new(object);
    let target = if let Some(home) = run.home.as_deref() {
        if let Ok(rest) = Path::new(&target).strip_prefix("~") {
            home.join(rest).into_os_string()
        } else {
            target
        }
    } else {
        target
    };
    let outcome = metrics::enrich_session(
        object,
        run.home.as_deref(),
        run.session_id.as_deref(),
        run.model_id.as_deref(),
        run.model_display.as_deref(),
        run.now_ms,
    );
    backfill_workspace(object, &mut run);
    enrich_git(object, &run);
    let env_overrides = child_env(object, &run, &outcome);
    let Ok(stdin_bytes) = serde_json::to_vec(&input) else {
        return;
    };
    run_target(target.as_os_str(), &args, &env_overrides, stdin_bytes);
}
