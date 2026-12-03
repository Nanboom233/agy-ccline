//! Enriches Claude Code statusline JSON and runs a target statusline command.
mod db;
mod git;
mod hook;
mod metrics;

use serde_json::{json, Map, Value};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const TARGET_EXECUTION_LIMIT: Duration = Duration::from_millis(4_500);
const MAX_TARGET_STDOUT_BYTES: usize = 256 * 1024;

fn resolve_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let home = non_empty_env("USERPROFILE");
    #[cfg(not(windows))]
    let home = non_empty_env("HOME");
    home.map(PathBuf::from)
}

fn validate_session_id(session_id: &str) -> Option<String> {
    let component = Path::new(session_id).components().next();
    let normal = matches!(component, Some(Component::Normal(_)));
    (normal && !session_id.contains(['/', '\\', ':', '\0'])).then_some(())?;
    let is_device = |name: &str| {
        const DEVICES: [&str; 22] = [
            "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
            "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
        ];
        DEVICES
            .iter()
            .any(|device| name.eq_ignore_ascii_case(device))
    };
    let stem = session_id.split('.').next()?;
    if is_device(stem) {
        return None;
    }
    let safe_session_key: String = session_id
        .chars()
        .filter(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-'))
        .take(80)
        .collect();
    (!safe_session_key.is_empty() && !is_device(&safe_session_key)).then_some(safe_session_key)
}

/// Recomputes `total_input_tokens` from `used_percentage` and returns `[current, window, fallback_usage]`.
fn resolve_input_context(object: &mut Map<String, Value>) -> Option<[u64; 3]> {
    let context = object
        .get_mut("context_window")
        .filter(|value| value.is_object())?;
    let window = context["context_window_size"]
        .as_u64()
        .filter(|window| *window > 0)?;
    if let Some(tokens) = context["used_percentage"]
        .as_f64()
        .filter(|pct| *pct >= 0.0)
        .map(|pct| (pct / 100.0 * window as f64).round())
        .filter(|scaled| *scaled < u64::MAX as f64)
    {
        context["total_input_tokens"] = json!(tokens as u64);
    }
    let usage = &context["current_usage"];
    let uncached = usage.is_object().then(|| {
        usage["input_tokens"]
            .as_u64()
            .unwrap_or(0)
            .saturating_add(usage["cache_creation_input_tokens"].as_u64().unwrap_or(0))
    });
    let current = context["total_input_tokens"].as_u64().unwrap_or_else(|| {
        uncached
            .unwrap_or(0)
            .saturating_add(usage["cache_read_input_tokens"].as_u64().unwrap_or(0))
    });
    Some([
        current,
        window,
        uncached
            .unwrap_or(current)
            .saturating_add(context["total_output_tokens"].as_u64().unwrap_or(0)),
    ])
}

fn current_usage_array(value: &Value) -> Option<[u64; 4]> {
    let usage = value.as_object()?;
    Some(
        [
            "input_tokens",
            "output_tokens",
            "cache_creation_input_tokens",
            "cache_read_input_tokens",
        ]
        .map(|key| usage.get(key).and_then(Value::as_u64).unwrap_or(0)),
    )
}

fn usage_sum(usage: [u64; 4]) -> u64 {
    usage.into_iter().fold(0u64, u64::saturating_add)
}

/// Splits session totals into prior and latest `[input, output, cache creation, cache read]` tokens.
fn split_session_usage(
    session_metrics: Option<&metrics::SessionMetrics>,
    stdin_usage: Option<[u64; 4]>,
    stdin_current: Option<u64>,
) -> (Option<[u64; 4]>, Option<[u64; 4]>) {
    if let Some(metrics) = session_metrics {
        if let Some([latest_input, latest_output, latest_cached]) = metrics.latest_usage {
            let prior = [
                metrics.uncached_input.saturating_sub(latest_input),
                metrics.total_output.saturating_sub(latest_output),
                0,
                metrics.cached_input.saturating_sub(latest_cached),
            ];
            return (
                (usage_sum(prior) > 0).then_some(prior),
                Some([latest_input, latest_output, 0, latest_cached]),
            );
        }
    }
    let latest = stdin_usage
        .filter(|usage| usage_sum(*usage) > 0)
        .or_else(|| {
            stdin_current
                .filter(|current| *current > 0)
                .map(|current| [current, 0, 0, 0])
        });
    (None, latest)
}

enum CostState {
    Writable,
    ValidUpstream { value: f64, fill: bool },
    Blocked,
}

fn valid_cost_usd(value: &Value) -> Option<f64> {
    value.as_f64().filter(|cost| *cost >= 0.0)
}

fn absent(map: &Map<String, Value>, key: &str) -> bool {
    map.get(key).is_none_or(Value::is_null)
}

fn non_empty_str(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

/// Returns `key` from the process environment when its value is non-empty.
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

fn inspect_cost_state(object: &Map<String, Value>) -> CostState {
    if absent(object, "cost") {
        return CostState::Writable;
    }
    let Some(cost) = object.get("cost").and_then(Value::as_object) else {
        return CostState::Blocked;
    };
    for (key, fill) in [("total_cost_usd", false), ("total_usd", true)] {
        if let Some(value) = cost.get(key).filter(|value| !value.is_null()) {
            return match valid_cost_usd(value) {
                Some(value) => CostState::ValidUpstream { value, fill },
                None => CostState::Blocked,
            };
        }
    }
    CostState::Writable
}

fn format_tokens(tokens: u64) -> String {
    if tokens < 1_000 {
        return tokens.to_string();
    }
    if (99_950..999_500).contains(&tokens) {
        return format!("{}k", (tokens as f64 / 1000.0).round() as u64);
    }
    let (divisor, suffix) = if tokens < 99_950 {
        (100.0, "k")
    } else {
        (100_000.0, "M")
    };
    let tenths = (tokens as f64 / divisor).round() as u64;
    if tenths.is_multiple_of(10) {
        format!("{}{suffix}", tenths / 10)
    } else {
        format!("{}.{}{suffix}", tenths / 10, tenths % 10)
    }
}

fn serialize_bridge_context(
    input_context: Option<[u64; 2]>,
    breakdown: Option<&db::ContextBreakdown>,
) -> Option<Value> {
    const CATEGORY_NAMES: [&str; 7] = [
        "System prompt",
        "System tools",
        "Memory files",
        "MCP tools",
        "Skills",
        "Custom agents",
        "Messages",
    ];
    let (used, window, mut categories) =
        if let Some(b) = breakdown.filter(|b| b.categories.iter().any(|&tokens| tokens > 0)) {
            let categories: Vec<Value> = CATEGORY_NAMES
                .into_iter()
                .zip(b.categories)
                .filter(|&(_, tokens)| tokens > 0)
                .map(|(name, tokens)| json!({"name": name, "kind": "used", "tokens": tokens}))
                .collect();
            let used = b
                .estimated_tokens_used
                .or_else(|| input_context.map(|[current, _]| current))
                .unwrap_or_else(|| b.categories.iter().copied().fold(0u64, u64::saturating_add));
            let window = input_context
                .map(|[_, window]| window)
                .or(b.max_context_tokens);
            (used, window, categories)
        } else {
            let [current, window] = input_context?;
            (
                current,
                Some(window),
                vec![json!({"name": "Messages", "kind": "used", "tokens": current})],
            )
        };
    let mut map = Map::new();
    map.insert("auto".to_owned(), json!(true));
    if let Some(threshold) = breakdown.and_then(|b| b.max_context_tokens) {
        map.insert("threshold".to_owned(), json!(threshold));
    }
    if let Some(window) = window {
        map.insert("window".to_owned(), json!(window));
        if window > used {
            categories.push(json!({"name": "Free space", "kind": "free", "tokens": window - used}));
        }
    }
    map.insert("used".to_owned(), json!(used));
    map.insert("categories".to_owned(), Value::Array(categories));
    Some(Value::Object(map))
}

/// Writes JSON atomically through an exclusive sibling temporary file (`0o600` on Unix).
///
/// A stale `<name>.<pid>.tmp` left by a terminated process is removed before one retry.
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
    state: CaptureState,
}

impl PipeCapture {
    /// Waits for pipe EOF or timeout and returns captured bytes plus the EOF state.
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

fn print_spawn_failure(target: &OsStr) {
    let target_label = sanitize_diagnostic(Path::new(target).file_name().unwrap_or(target));
    println!("agy-ccline: failed to start {target_label}");
}

fn spawn_stdin_writer(mut stdin: std::process::ChildStdin, stdin_bytes: Vec<u8>) {
    thread::spawn(move || {
        let mut writer = BufWriter::new(&mut stdin);
        let _ = writer.write_all(&stdin_bytes);
        let _ = writer.flush();
    });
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
            print_spawn_failure(target);
            return;
        }
    };
    if let Some(stdin) = child.stdin.take() {
        spawn_stdin_writer(stdin, stdin_bytes);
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
            let (output, _) = capture.wait_eof_timeout(Duration::from_millis(50));
            let _ = io::stdout().write_all(&output);
        }
    }
}

fn expand_home(target: OsString, home: Option<&Path>) -> OsString {
    let Some(home) = home else { return target };
    match Path::new(&target).strip_prefix("~") {
        Ok(rest) => home.join(rest).into_os_string(),
        Err(_) => target,
    }
}

fn sanitize_diagnostic(value: &OsStr) -> String {
    value
        .to_string_lossy()
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

/// Prints usage or a diagnostic and returns the target command plus its arguments.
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
    home: Option<PathBuf>,
    now_ms: i64,
    session_id: Option<String>,
    model_id: Option<String>,
    model_display: Option<String>,
    cwd: Option<String>,
    /// `workspace.current_dir`, else `cwd`: the directory inspected for Git metadata.
    start_dir: Option<PathBuf>,
    terminal_width: Option<u64>,
    /// `[current, window, fallback_usage]` from `resolve_input_context`.
    input_context: Option<[u64; 3]>,
    session_metrics: Option<metrics::SessionMetrics>,
    /// Prior-turn and latest-turn `[input, output, cache creation, cache read]` tokens.
    prior_usage: Option<[u64; 4]>,
    latest_usage: Option<[u64; 4]>,
    /// Prior-turn and latest-turn cost in USD.
    prior_cost_usd: Option<f64>,
    latest_cost_usd: Option<f64>,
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
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis() as i64)
            .unwrap_or(0);
        Self {
            home: resolve_home_dir(),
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
            input_context: resolve_input_context(object),
            session_metrics: None,
            prior_usage: None,
            latest_usage: None,
            prior_cost_usd: None,
            latest_cost_usd: None,
        }
    }

    fn model_label(&self) -> Option<&str> {
        self.model_display.as_deref().or(self.model_id.as_deref())
    }
}

/// Folds planner session steps and keeps the ccline bridge file in sync with them.
fn load_session_metrics(run: &RunContext) -> Option<metrics::SessionMetrics> {
    let session_id = run.session_id.as_deref()?;
    let safe_session_key = validate_session_id(session_id)?;
    let home = run.home.as_deref()?;
    let ccline_home = non_empty_env("CCLINE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".claude").join("ccline"));
    let bridge_path = ccline_home.is_dir().then(|| {
        ccline_home
            .join("bridge")
            .join(format!("{safe_session_key}.json"))
    });
    let conversations = home.join(".gemini/antigravity-cli/conversations");
    let db_path = conversations.join(format!("{session_id}.db"));
    let folded = db::fold_session_steps(
        &db_path,
        bridge_path.is_some(),
        |modified_ms| metrics::MetricsAccumulator::new(modified_ms, run.now_ms),
        |accumulator, step| accumulator.fold(step),
    )
    .inspect_err(|error| {
        if let Some(path) = &bridge_path {
            if !db::is_sqlite_busy(error) {
                let _ = fs::remove_file(path);
            }
        }
    })
    .ok()?;
    let (metrics, breakdown) = folded
        .map(|(accumulator, breakdown)| (accumulator.finish(), breakdown))
        .unwrap_or_default();
    if let Some(bridge_path) = &bridge_path {
        let bridge_context = serialize_bridge_context(
            run.input_context
                .map(|[current, window, _]| [current, window]),
            breakdown.as_ref(),
        );
        if bridge_context.is_some() || metrics.turn.is_some() {
            let mut bridge = json!({"v": 1, "session": session_id, "updated_at": run.now_ms});
            if let Some(turn) = &metrics.turn {
                let mut value = json!({
                    "model": run.model_label(),
                    "ttft_ms": turn.ttft_ms,
                    "tps": turn.tps,
                });
                if let Some((duration_ms, output_tokens, ended_at)) = turn.completed {
                    value["duration_ms"] = json!(duration_ms);
                    value["output_tokens"] = json!(output_tokens);
                    value["ended_at"] = json!(ended_at);
                }
                bridge["turn"] = value;
            }
            if let Some(context) = bridge_context {
                bridge["context"] = context;
            }
            let prior = fs::read(bridge_path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
            let unchanged = prior.as_ref().is_some_and(|prior| {
                ["v", "session", "context", "turn"]
                    .into_iter()
                    .all(|key| prior[key] == bridge[key])
                    && prior["updated_at"]
                        .as_i64()
                        .is_some_and(|updated_at| run.now_ms.saturating_sub(updated_at) < 3_600_000)
            });
            if !unchanged {
                write_json_atomic(bridge_path, &bridge);
            }
        } else {
            let _ = fs::remove_file(bridge_path);
        }
    }
    Some(metrics)
}

/// Fills `session_name`, `rate_limits`, `prompt_cache`, and `output_style`.
fn enrich_session_fields(object: &mut Map<String, Value>, run: &RunContext) {
    let state = run.session_metrics.as_ref();
    object.insert("version".to_owned(), json!("2.1.295"));
    let now_secs = (run.now_ms / 1000) as u64;
    let needs_name = object
        .get("session_name")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty);
    if needs_name {
        if let Some(title) = non_empty_str(object.get("conversation_title")) {
            object.insert("session_name".to_owned(), json!(title));
        }
    }
    if absent(object, "rate_limits") {
        let model_bytes = run.model_label().unwrap_or("").as_bytes();
        let prefer_gemini = model_bytes
            .windows(6)
            .any(|part| part.eq_ignore_ascii_case(b"gemini"));
        let mut limits = Map::new();
        if let Some(quota) = object.get("quota").filter(|quota| quota.is_object()) {
            for (target, gemini_key, third_party_key) in [
                ("five_hour", "gemini-5h", "3p-5h"),
                ("seven_day", "gemini-weekly", "3p-weekly"),
            ] {
                let mut keys = [gemini_key, third_party_key];
                if !prefer_gemini {
                    keys.reverse();
                }
                let valid_window = keys.into_iter().find_map(|key| {
                    let window = quota.get(key)?;
                    let remaining = window["remaining_fraction"].as_f64()?;
                    let reset = window["reset_in_seconds"].as_i64()?;
                    ((0.0..=1.0).contains(&remaining) && reset > 0).then_some((remaining, reset))
                });
                if let Some((remaining, reset)) = valid_window {
                    limits.insert(
                        target.to_owned(),
                        json!({
                            "used_percentage": (1.0 - remaining) * 100.0,
                            "resets_at": now_secs.saturating_add(reset as u64)
                        }),
                    );
                }
            }
        }
        if !limits.is_empty() {
            object.insert("rate_limits".to_owned(), Value::Object(limits));
        }
    }
    if absent(object, "prompt_cache") {
        if let Some(state) = state.filter(|state| state.requests > 0) {
            let mut cache = json!({
                "caching_observed": true,
                "requests": state.requests,
                "hit_ratio": state.cached_input as f64
                    / (state.uncached_input as f64 + state.cached_input as f64),
                "misses": state.misses,
                "expected_rebuilds": state.expected_rebuilds,
                "last_miss_at": state.last_miss.map(|(seconds, _, _)| seconds),
            });
            if let Some((miss_seconds, lost_tokens, latest)) = state.last_miss {
                if let Ok(miss_secs) = u64::try_from(miss_seconds) {
                    let tokens = format_tokens(lost_tokens);
                    let elapsed = now_secs.saturating_sub(miss_secs);
                    let age = match elapsed {
                        ..60 if latest => "just".to_owned(),
                        ..60 => format!("{}s ago", elapsed.max(1)),
                        60..3600 => format!("{}m ago", elapsed / 60),
                        3600..86400 => format!("{}h ago", elapsed / 3600),
                        _ => format!("{}d ago", elapsed / 86400),
                    };
                    cache["last_miss_cause"] =
                        json!({"causes": [format!("{age} missed {tokens}")]});
                }
            }
            object.insert("prompt_cache".to_owned(), cache);
        }
    }
    let session_used = state
        .map(|metrics| metrics.session_used)
        .filter(|&used| used > 0)
        .or_else(|| run.input_context.map(|[_, _, fallback]| fallback))
        .unwrap_or(0);
    if absent(object, "output_style") && session_used > 0 {
        object.insert(
            "output_style".to_owned(),
            json!({"name": format!("{} used", format_tokens(session_used))}),
        );
    }
}

/// Fills `context_window` percentages and usage.
fn enrich_context_window(object: &mut Map<String, Value>, run: &RunContext) {
    if let Some(Value::Object(context)) = object.get_mut("context_window") {
        let used_percentage = context
            .get("used_percentage")
            .and_then(Value::as_f64)
            .filter(|pct| *pct >= 0.0);
        if absent(context, "remaining_percentage") {
            if let Some(pct) = used_percentage {
                context.insert(
                    "remaining_percentage".to_owned(),
                    json!((100.0 - pct).clamp(0.0, 100.0)),
                );
            }
        }
        if absent(context, "current_usage") && used_percentage != Some(0.0) {
            if let Some([input, output, cached]) = run
                .session_metrics
                .as_ref()
                .and_then(|metrics| metrics.latest_usage)
            {
                context.insert(
                    "current_usage".to_owned(),
                    json!({
                        "input_tokens": input,
                        "output_tokens": output,
                        "cache_creation_input_tokens": 0,
                        "cache_read_input_tokens": cached,
                    }),
                );
            } else if let Some(current) = run
                .input_context
                .map(|[current, _, _]| current)
                .filter(|current| *current > 0)
            {
                context.insert(
                    "current_usage".to_owned(),
                    json!({
                        "input_tokens": current,
                        "output_tokens": 0,
                        "cache_creation_input_tokens": 0,
                        "cache_read_input_tokens": 0,
                    }),
                );
            }
        }
    }
}

/// Fills `exceeds_200k_tokens` and official model costs, and records per-turn costs.
fn fill_cost(object: &mut Map<String, Value>, run: &mut RunContext) {
    let stdin_usage = object
        .get("context_window")
        .and_then(|context| context.get("current_usage"))
        .and_then(current_usage_array);
    if absent(object, "exceeds_200k_tokens") {
        let usage_exceeds = stdin_usage.map(|usage| usage_sum(usage) > 200_000);
        let exceeds =
            usage_exceeds.or_else(|| run.input_context.map(|[current, _, _]| current > 200_000));
        if let Some(exceeds) = exceeds {
            object.insert("exceeds_200k_tokens".to_owned(), json!(exceeds));
        }
    }
    let (prior_usage, latest_usage) = split_session_usage(
        run.session_metrics.as_ref(),
        stdin_usage,
        run.input_context.map(|[current, _, _]| current),
    );
    let cost_state = inspect_cost_state(object);
    let (prior_cost_usd, latest_cost_usd, fill_cost) = match cost_state {
        CostState::ValidUpstream { value, fill } => {
            let fill_cost = fill.then_some(value);
            (Some(0.0), Some(value), fill_cost)
        }
        CostState::Writable => {
            let model_rate = metrics::resolve_official_model_rate(
                run.model_id.as_deref(),
                run.model_display.as_deref(),
            );
            let estimated = |usage: Option<[u64; 4]>| -> Option<f64> {
                let rate = model_rate?;
                let usage = usage?;
                Some(rate.cost_usd(usage))
            };
            let prior_cost = estimated(prior_usage);
            let latest_cost = estimated(latest_usage);
            let total = match (prior_cost, latest_cost) {
                (None, None) => None,
                (prior, latest) => Some(prior.unwrap_or(0.0) + latest.unwrap_or(0.0)),
            };
            (prior_cost, latest_cost, total)
        }
        CostState::Blocked => (None, None, None),
    };
    run.prior_usage = prior_usage;
    run.latest_usage = latest_usage;
    run.prior_cost_usd = prior_cost_usd;
    run.latest_cost_usd = latest_cost_usd;
    let api_duration = run
        .session_metrics
        .as_ref()
        .map(|metrics| metrics.total_api_duration_ms)
        .filter(|duration| *duration > 0);
    let fill_cost_fields = |cost: &mut Map<String, Value>| {
        if let Some(total) = fill_cost {
            cost.insert("total_cost_usd".to_owned(), json!(total));
        }
        if absent(cost, "total_api_duration_ms") {
            if let Some(duration) = api_duration {
                cost.insert("total_api_duration_ms".to_owned(), json!(duration));
            }
        }
    };
    match object.get_mut("cost") {
        Some(Value::Object(cost)) => fill_cost_fields(cost),
        Some(Value::Null) | None => {
            let mut cost = Map::new();
            fill_cost_fields(&mut cost);
            if !cost.is_empty() {
                object.insert("cost".to_owned(), Value::Object(cost));
            }
        }
        Some(_) => {}
    }
}

/// Backfills `cwd` and `workspace.current_dir` from each other.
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

/// Adds the virtual transcript path and returns the child environment overrides.
fn child_env(object: &mut Map<String, Value>, run: &RunContext) -> Vec<(OsString, OsString)> {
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
        prior_usage: run.prior_usage,
        latest_usage: run.latest_usage,
        step_time_bounds: run
            .session_metrics
            .as_ref()
            .and_then(|metrics| metrics.step_time_bounds),
        prior_cost_usd: run.prior_cost_usd,
        latest_cost_usd: run.latest_cost_usd,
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
    let target = expand_home(target, run.home.as_deref());
    run.session_metrics = load_session_metrics(&run);
    enrich_session_fields(object, &run);
    enrich_context_window(object, &run);
    fill_cost(object, &mut run);
    backfill_workspace(object, &mut run);
    enrich_git(object, &run);
    let env_overrides = child_env(object, &run);
    let Ok(stdin_bytes) = serde_json::to_vec(&input) else {
        return;
    };
    run_target(target.as_os_str(), &args, &env_overrides, stdin_bytes);
}
