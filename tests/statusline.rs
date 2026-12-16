//! Integration tests for `agy-ccline` against a stub target and optional `CCLINE_TEST_BIN`.
#[path = "support/pb_fixtures.rs"]
mod pb_fixtures;
#[allow(dead_code)]
#[path = "support/stub.rs"]
mod stub;
use pb_fixtures::*;

use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::fs;
#[cfg(unix)]
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Temporary session fixture rooted in a unique directory.
struct Fixture {
    /// Temporary user home directory.
    home: PathBuf,
    /// CCLINE_HOME directory for bridge files.
    ccline: PathBuf,
    /// Antigravity conversations directory.
    conversations: PathBuf,
    /// Fixed fixture timestamp in milliseconds.
    now_ms: i64,
}

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let mut temp = std::env::temp_dir();
        if temp.ancestors().any(|path| path.join(".git").exists()) {
            temp = PathBuf::from(if cfg!(windows) {
                r"C:\Windows\Temp"
            } else {
                "/tmp"
            });
        }
        let home = temp.join(format!(
            "agy-ccline-{}-{}-{} # %",
            std::process::id(),
            now.as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        #[cfg(unix)]
        let home = home.with_extension(r"literal\home");
        assert!(home.ancestors().all(|path| !path.join(".git").exists()));
        let ccline = home.join(".claude").join("ccline");
        let conversations = home.join(".gemini/antigravity-cli/conversations");
        fs::create_dir_all(&ccline).unwrap();
        fs::create_dir_all(&conversations).unwrap();
        Self {
            home,
            ccline,
            conversations,
            now_ms: now.as_millis() as i64,
        }
    }

    fn input(&self, model: &str) -> Value {
        json!({
            "version": "1.5.14", "session_id": "fixture-session", "terminal_width": 240,
            "cwd": self.home, "workspace": {"current_dir": self.home, "project_dir": self.home},
            "conversation_title": "Fixture session", "model": {"id": model, "display_name": model, "effort": "high"},
            "context_window": {"context_window_size": 524288, "used_percentage": 25.0, "total_input_tokens": 999999},
            "cost": {"total_usd": 0.42}, "subagents": [{"output": "unused"}],
            "quota": {
                "gemini-5h": {"remaining_fraction": 0.75, "reset_in_seconds": 1800},
                "gemini-weekly": {"remaining_fraction": 0.50, "reset_in_seconds": 86400},
                "3p-5h": {"remaining_fraction": 0.25, "reset_in_seconds": 3600},
                "3p-weekly": {"remaining_fraction": 0.10, "reset_in_seconds": 172800}
            }
        })
    }

    fn input_in(&self, model: &str, dir: &Path) -> Value {
        let mut input = self.input(model);
        input["cwd"] = json!(dir);
        input["workspace"]["current_dir"] = json!(dir);
        input
    }

    fn database(&self, wal: bool) -> Connection {
        let conn = Connection::open(self.conversations.join("fixture-session.db")).unwrap();
        if wal {
            conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;")
                .unwrap();
        }
        conn.execute_batch("CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, status INTEGER, metadata BLOB);").unwrap();
        conn
    }

    fn capture_path(&self) -> PathBuf {
        self.home.join("capture.json")
    }

    fn columns_path(&self) -> PathBuf {
        self.home.join("columns.txt")
    }

    fn args_path(&self) -> PathBuf {
        self.home.join("args.txt")
    }

    fn base_command(&self) -> Command {
        let mut command = Command::new(wrapper_binary());
        let empty_bin = self.home.join("empty-bin");
        fs::create_dir_all(&empty_bin).unwrap();
        command.env("HOME", &self.home);
        command.env("USERPROFILE", &self.home);
        command
            .env_remove("CCLINE_HOME")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("NODE_OPTIONS")
            .env_remove("AGY_CLAUDE_HOOK_PAYLOAD")
            .env_remove("AGY_CCLINE_PR_WORKER")
            .env_remove("AGY_BIN")
            .env_remove("LOCALAPPDATA")
            .env("TMPDIR", &self.home)
            .env("TMP", &self.home)
            .env("TEMP", &self.home)
            .env("PATH", &empty_bin)
            .current_dir(&self.home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn command(&self, extra_args: &[&str]) -> Command {
        let stub = stub_binary();
        let mut command = self.base_command();
        command
            .arg("--")
            .arg(&stub)
            .arg("--capture")
            .arg(self.capture_path())
            .args(extra_args);
        command
    }

    fn render_json(&self, input: &Value) -> Value {
        let output = run_command(self.command(&[]), input);
        assert!(output.status.success());
        read_json(self.capture_path())
    }
}

fn wrapper_binary() -> PathBuf {
    Path::new(env!("CARGO_BIN_EXE_agy-ccline")).to_path_buf()
}

fn stub_binary() -> PathBuf {
    static STUB: std::sync::LazyLock<PathBuf> = std::sync::LazyLock::new(|| {
        let out_dir = wrapper_binary().parent().unwrap().to_path_buf();
        let lock = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(out_dir.join("test-stub.lock"))
            .expect("stub lock file");
        lock.lock().expect("stub compilation lock");
        let dst = out_dir.join(format!("test-stub{}", std::env::consts::EXE_SUFFIX));
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/stub.rs");
        let fresh = fs::metadata(&dst)
            .and_then(|d| d.modified())
            .ok()
            .zip(fs::metadata(&source).and_then(|s| s.modified()).ok())
            .is_some_and(|(dst_mtime, src_mtime)| dst_mtime >= src_mtime);
        if !fresh {
            let rustc =
                std::env::var_os("RUSTC").unwrap_or_else(|| std::ffi::OsString::from("rustc"));
            let status = Command::new(rustc)
                .args(["--edition=2021", "-o"])
                .args([dst.as_os_str(), source.as_os_str()])
                .status()
                .expect("rustc spawn");
            assert!(status.success(), "stub compilation failed");
        }
        dst
    });
    STUB.clone()
}

fn run_command(mut command: Command, input: &Value) -> std::process::Output {
    let mut child = command.spawn().unwrap();
    serde_json::to_writer(child.stdin.take().unwrap(), input).unwrap();
    child.wait_with_output().unwrap()
}

#[cfg(unix)]
fn kill_pid(pid: u32) {
    if pid <= 1 || pid == std::process::id() {
        return;
    }
    let _ = Command::new("/bin/kill")
        .args(["-s", "KILL", "--", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(unix)]
fn collect_descendants(pid: u32, descendants: &mut Vec<u32>) {
    let Ok(output) = Command::new("/usr/bin/pgrep")
        .args(["-P", &pid.to_string()])
        .output()
    else {
        return;
    };
    for child in String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.parse::<u32>().ok())
    {
        if child > 1 && child != std::process::id() && !descendants.contains(&child) {
            descendants.push(child);
            collect_descendants(child, descendants);
        }
    }
}

#[cfg(unix)]
fn kill_process_tree(pid: u32) {
    let mut descendants = Vec::new();
    collect_descendants(pid, &mut descendants);
    for descendant in descendants.iter().rev() {
        kill_pid(*descendant);
    }
    kill_pid(pid);
}

#[cfg(unix)]
fn run_command_timeout(
    mut command: Command,
    input: &Value,
    timeout: Duration,
) -> std::process::Output {
    let mut child = command.spawn().unwrap();
    let mut child_stdin = child.stdin.take().unwrap();
    let input_bytes = serde_json::to_vec(input).unwrap();
    let writer = std::thread::spawn(move || {
        let _ = child_stdin.write_all(&input_bytes);
    });
    let mut child_stdout = child.stdout.take().unwrap();
    let mut child_stderr = child.stderr.take().unwrap();
    let (stdout_sender, stdout_receiver) = std::sync::mpsc::channel();
    let (stderr_sender, stderr_receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = child_stdout.read_to_end(&mut bytes);
        let _ = stdout_sender.send(bytes);
    });
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = child_stderr.read_to_end(&mut bytes);
        let _ = stderr_sender.send(bytes);
    });
    let deadline = std::time::Instant::now() + timeout;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    timed_out = true;
                    kill_process_tree(child.id());
                    let _ = child.kill();
                    break child.wait().unwrap();
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => break child.wait().unwrap(),
        }
    };
    if timed_out {
        drop(writer);
    } else {
        let _ = writer.join();
    }
    let stdout = if timed_out {
        stdout_receiver
            .recv_timeout(Duration::from_millis(200))
            .unwrap_or_default()
    } else {
        stdout_receiver.recv().unwrap_or_default()
    };
    let stderr = if timed_out {
        stderr_receiver
            .recv_timeout(Duration::from_millis(200))
            .unwrap_or_default()
    } else {
        stderr_receiver.recv().unwrap_or_default()
    };
    std::process::Output {
        status,
        stdout,
        stderr,
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.home);
    }
}

/// Temporary directory for Node.js probe files.
#[cfg(unix)]
struct ProbeTempDir(
    /// Temporary directory path.
    PathBuf,
);

#[cfg(unix)]
impl ProbeTempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "agy-node-probe-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

#[cfg(unix)]
impl Drop for ProbeTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
fn can_test_permissions() -> bool {
    Command::new("id").arg("-u").output().unwrap().stdout != b"0\n"
}

fn read_hook_env(path: &Path) -> (String, String) {
    let text = fs::read_to_string(path).unwrap();
    let mut node_options = String::new();
    let mut payload = String::new();
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("NODE_OPTIONS=") {
            node_options = value.to_owned();
        } else if let Some(value) = line.strip_prefix("AGY_CLAUDE_HOOK_PAYLOAD=") {
            payload = value.to_owned();
        }
    }
    (node_options, payload)
}

fn read_hook_lines(path: &Path) -> Vec<Value> {
    let (_node_options, payload) = read_hook_env(path);
    let payload: Value = serde_json::from_str(&payload).unwrap();
    payload["records"].as_array().unwrap().clone()
}

fn official_cost(
    input: u64,
    output: u64,
    cache_creation: u64,
    cache_read: u64,
    rates: (f64, f64, f64, f64),
) -> f64 {
    let (input_rate, output_rate, cache_creation_rate, cache_read_rate) = rates;
    (input as f64 * input_rate
        + output as f64 * output_rate
        + cache_creation as f64 * cache_creation_rate
        + cache_read as f64 * cache_read_rate)
        / 1_000_000.0
}

fn hook_capture_command(fixture: &Fixture, separator: bool, env_path: &Path) -> Command {
    let mut command = fixture.base_command();
    if separator {
        command.arg("--");
    }
    command
        .arg(stub_binary())
        .arg("--capture")
        .arg(fixture.capture_path())
        .arg("--env-hook")
        .arg(env_path);
    command
}

#[cfg(unix)]
fn node_executable(name: &str) -> Option<PathBuf> {
    let output = Command::new(name)
        .args(["--print", "process.execPath"])
        .env_remove("NODE_OPTIONS")
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    let path = String::from_utf8(output.stdout).ok()?;
    let path = path.trim();
    (!path.is_empty()).then(|| PathBuf::from(path))
}

#[cfg(unix)]
fn node_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    for name in ["node", "/opt/homebrew/bin/node"] {
        let Some(path) = node_executable(name) else {
            continue;
        };
        let resolved = fs::canonicalize(&path).unwrap_or(path);
        if !candidates.iter().any(|existing| {
            fs::canonicalize(existing)
                .map(|value| value == resolved)
                .unwrap_or(false)
        }) {
            candidates.push(resolved);
        }
    }
    candidates
}

#[cfg(unix)]
fn node_supports_import(node: &Path) -> bool {
    let Some(output) = Command::new(node)
        .arg("--version")
        .env_remove("NODE_OPTIONS")
        .output()
        .ok()
        .filter(|output| output.status.success())
    else {
        return false;
    };
    let version = String::from_utf8_lossy(&output.stdout);
    let mut parts = version
        .trim()
        .trim_start_matches('v')
        .split('.')
        .filter_map(|part| part.parse::<u64>().ok());
    match (parts.next(), parts.next()) {
        (Some(major), Some(minor)) => major > 18 || (major == 18 && minor >= 18),
        _ => false,
    }
}
fn read_json(path: impl AsRef<std::path::Path>) -> Value {
    serde_json::from_reader(fs::File::open(path).unwrap()).unwrap()
}

fn modified(path: &Path) -> SystemTime {
    path.metadata().unwrap().modified().unwrap()
}

fn add_gen_metadata(conn: &Connection, index: i64, blob: &[u8]) {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS gen_metadata (idx INTEGER PRIMARY KEY, data BLOB, size INTEGER);",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO gen_metadata VALUES (?1, ?2, ?3)",
        params![index, blob, blob.len() as i64],
    )
    .unwrap();
}

fn insert_step(conn: &Connection, index: i64, step_type: i64, status: i64, metadata: &[u8]) {
    conn.execute(
        "INSERT INTO steps VALUES (?1, ?2, ?3, ?4)",
        params![index, step_type, status, metadata],
    )
    .unwrap();
}

fn add_step(
    conn: &Connection,
    index: i64,
    finished: i64,
    input: u64,
    cached: u64,
    output: u64,
    fallback: bool,
) {
    let blob = encode_step(finished, input, cached, output, fallback);
    insert_step(conn, index, 15, 3, &blob);
}

fn pb_path(fixture: &Fixture) -> PathBuf {
    fixture.conversations.join("fixture-session.pb")
}

fn write_pb(fixture: &Fixture, bytes: &[u8]) -> PathBuf {
    let path = pb_path(fixture);
    fs::write(&path, bytes).unwrap();
    path
}

fn user_cache_files(home: &Path, subdir: Option<&str>, file_name: Option<&str>) -> Vec<PathBuf> {
    let mut entries = Vec::new();
    if let Ok(users) = fs::read_dir(home.join("agy-ccline")) {
        for user in users.flatten() {
            let directory = match subdir {
                Some(subdir) => user.path().join(subdir),
                None => user.path(),
            };
            match file_name {
                Some(file_name) => {
                    let path = directory.join(file_name);
                    if path.is_file() {
                        entries.push(path);
                    }
                }
                None => {
                    if let Ok(files) = fs::read_dir(&directory) {
                        entries.extend(files.flatten().map(|entry| entry.path()));
                    }
                }
            }
        }
    }
    entries
}

fn cache_value(home: &Path, subdir: Option<&str>, file_name: &str) -> Option<Value> {
    let entries = user_cache_files(home, subdir, Some(file_name));
    assert!(entries.len() <= 1, "duplicate caches: {entries:?}");
    entries.first().map(read_json)
}

fn pb_cache_value(home: &Path, file_name: &str) -> Option<Value> {
    cache_value(home, Some("pb"), file_name)
}

fn key_cache_value(home: &Path) -> Option<Value> {
    cache_value(home, None, "agy-key.json")
}

fn set_file_modified_ms(path: &Path, time_ms: i64) {
    let time = UNIX_EPOCH + Duration::from_millis(time_ms as u64);
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(time)
        .unwrap();
}

fn rewrite_preserving_mtime(path: &Path, bytes: &[u8]) {
    let modified = fs::metadata(path).unwrap().modified().unwrap();
    fs::write(path, bytes).unwrap();
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(modified)
        .unwrap();
}

fn render_pb_with_binary(fixture: &Fixture, binary: &Path, input: &Value) -> Value {
    let mut command = fixture.command(&[]);
    command.env("AGY_BIN", binary);
    let output = run_command(command, input);
    assert!(output.status.success(), "{output:?}");
    read_json(fixture.capture_path())
}

fn encrypted_sample_pb(finished: i64, key: &[u8; 32]) -> Vec<u8> {
    encrypt_pb(key, &sample_pb_plaintext(finished))
}

fn write_fixture_binary_with(
    fixture: &Fixture,
    container: Container,
    corruptions: Corruptions,
) -> PathBuf {
    let path = fixture.home.join("agy-test-binary");
    write_test_binary(&path, container, corruptions);
    path
}

fn write_fixture_binary(fixture: &Fixture, container: Container) -> PathBuf {
    write_fixture_binary_with(fixture, container, Corruptions::default())
}

fn render_valid_encrypted_pb(fixture: &Fixture, container: Container) -> (PathBuf, PathBuf, Value) {
    let binary = write_fixture_binary(fixture, container);
    let path = write_pb(
        fixture,
        &encrypted_sample_pb(fixture.now_ms - 1000, PB_TEST_KEY),
    );
    let captured = render_pb_with_binary(fixture, &binary, &fixture.input("Gemini Fixture"));
    (binary, path, captured)
}

fn assert_simple_pb_metrics(captured: &Value) {
    let cache = &captured["prompt_cache"];
    assert_eq!(cache["caching_observed"], true);
    assert_eq!(cache["requests"], 1);
    assert_eq!(cache["misses"], 0);
    assert_eq!(cache["expected_rebuilds"], 0);
    assert!((cache["hit_ratio"].as_f64().unwrap() - 0.9).abs() < 1e-6);
    assert_eq!(captured["cost"]["total_api_duration_ms"], 3250);
    assert_eq!(captured["output_style"]["name"], "200 used");
    assert_eq!(
        captured["context_window"]["current_usage"],
        json!({
            "input_tokens": 100,
            "output_tokens": 100,
            "cache_creation_input_tokens": 0,
            "cache_read_input_tokens": 900,
        })
    );
}

fn assert_no_pb_metrics(captured: &Value) {
    assert!(captured.get("prompt_cache").is_none(), "{captured}");
    assert!(
        captured["cost"].get("total_api_duration_ms").is_none(),
        "{captured}"
    );
}

fn remove_key_caches(home: &Path) {
    for path in user_cache_files(home, None, Some("agy-key.json")) {
        fs::remove_file(path).unwrap();
    }
}

fn hex_bytes(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
        .collect()
}

fn render_dual_format(
    fixture: &Fixture,
    wal: bool,
    db_step: bool,
    pb_bytes: Option<&[u8]>,
    times: (Option<i64>, Option<i64>, Option<i64>),
) -> Value {
    let conn = if db_step {
        let conn = fixture.database(wal);
        add_step(&conn, 1, fixture.now_ms - 1000, 5_000, 0, 500, false);
        Some(conn)
    } else {
        None
    };
    let db_path = fixture.conversations.join("fixture-session.db");
    if let Some(ms) = times.0 {
        set_file_modified_ms(&db_path, ms);
    }
    if let Some(ms) = times.1 {
        let wal_path = wal_path_for(&db_path);
        if wal_path.exists() {
            set_file_modified_ms(&wal_path, ms);
        }
    }
    if let Some(bytes) = pb_bytes {
        write_pb(fixture, bytes);
        if let Some(ms) = times.2 {
            set_file_modified_ms(&pb_path(fixture), ms);
        }
    }
    let captured = fixture.render_json(&fixture.input("Gemini Fixture"));
    drop(conn);
    captured
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn hex_text(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(unix)]
fn test_mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
}

fn wal_path_for(db_path: &Path) -> PathBuf {
    let mut os = db_path.as_os_str().to_os_string();
    os.push("-wal");
    PathBuf::from(os)
}

fn assert_db_metrics(captured: &Value) {
    assert_eq!(captured["output_style"]["name"], "5.5k used");
    assert_eq!(captured["prompt_cache"]["requests"], 1);
    assert_eq!(captured["cost"]["total_api_duration_ms"], 3250);
}

fn write_git_repo(root: &Path, oid: &str, origin_url: Option<&str>) {
    let git = root.join(".git");
    fs::create_dir_all(git.join("refs/heads")).unwrap();
    fs::create_dir_all(git.join("refs/remotes/origin")).unwrap();
    fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(git.join("refs/heads/main"), format!("{oid}\n")).unwrap();
    let config = match origin_url {
        Some(url) => format!("[remote \"origin\"]\n\turl = {url}\n"),
        None => String::new(),
    };
    fs::write(git.join("config"), config).unwrap();
}

fn write_worktree(main_repo: &Path, checkout: &Path, id: &str, head: &str) {
    let git = main_repo.join(".git");
    let admin = git.join(format!("worktrees/{id}"));
    fs::create_dir_all(&admin).unwrap();
    fs::write(admin.join("HEAD"), format!("{head}\n")).unwrap();
    fs::write(admin.join("commondir"), "../..\n").unwrap();
    fs::create_dir_all(checkout).unwrap();
    let marker = checkout.join(".git");
    fs::write(&marker, format!("gitdir: {}\n", admin.display())).unwrap();
    fs::write(admin.join("gitdir"), format!("{}\n", marker.display())).unwrap();
}

fn assert_worktree(
    captured: &Value,
    name: &str,
    checkout_path: &Path,
    branch: &str,
    main_repo: &Path,
) {
    assert_eq!(captured["workspace"]["git_worktree"], name);
    let worktree = &captured["worktree"];
    assert_eq!(worktree["name"], name);
    assert_eq!(worktree["path"], json!(checkout_path.to_string_lossy()));
    assert_eq!(worktree["branch"], branch);
    assert_eq!(
        fs::canonicalize(worktree["original_cwd"].as_str().unwrap()).unwrap(),
        fs::canonicalize(main_repo).unwrap()
    );
    assert_eq!(worktree["original_branch"], "main");
}

fn find_cache_record(home: &Path) -> Option<Value> {
    let path = cache_dir_entries(home)
        .into_iter()
        .find(|path| path.extension().is_some_and(|ext| ext == "json"))?;
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn find_cache_record_named(home: &Path, name: &str) -> Option<Value> {
    cache_dir_entries(home).into_iter().find_map(|path| {
        (path.extension().is_some_and(|ext| ext == "json")).then(|| {
            serde_json::from_slice::<Value>(&fs::read(&path).ok()?)
                .ok()
                .filter(|record| record["name"] == name)
        })?
    })
}

fn cache_dir_entries(home: &Path) -> Vec<PathBuf> {
    user_cache_files(home, Some("pr"), None)
}

fn wait_until(mut predicate: impl FnMut() -> bool, timeout: Duration) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < timeout {
        if predicate() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    predicate()
}

#[test]
fn cli_validation_prints_stdout_usage_and_exits_zero() {
    let fixture = Fixture::new();
    for (args, expected) in [
        (
            &[][..],
            "agy-ccline: missing target command; use agy-ccline [--] <target> [args...]\n",
        ),
        (
            &["--"][..],
            "agy-ccline: missing target command; use agy-ccline [--] <target> [args...]\n",
        ),
        (
            &[""][..],
            "agy-ccline: missing target command; use agy-ccline [--] <target> [args...]\n",
        ),
        (
            &["--", ""][..],
            "agy-ccline: missing target command; use agy-ccline [--] <target> [args...]\n",
        ),
        (&["-h"][..], "usage: agy-ccline [--] <target> [args...]\n"),
        (
            &["--help"][..],
            "usage: agy-ccline [--] <target> [args...]\n",
        ),
        (
            &["--json"][..],
            "agy-ccline: unknown option '--json'; use agy-ccline [--] <target> [args...]\n",
        ),
        (
            &["--bad\n\r\t\u{1b}flag"][..],
            "agy-ccline: unknown option '--bad    flag'; use agy-ccline [--] <target> [args...]\n",
        ),
    ] {
        let mut command = fixture.base_command();
        command.args(args);
        let output = command.stdin(Stdio::null()).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            expected,
            "args: {args:?}"
        );
        assert!(output.stderr.is_empty());
        assert!(!fixture.capture_path().exists());
    }
}

#[test]
fn child_receives_forwarded_args_columns_and_stripped_worker_env() {
    for separator in [false, true] {
        let fixture = Fixture::new();
        let mut command = fixture.base_command();
        if separator {
            command.arg("--");
        }
        command
            .arg(stub_binary())
            .arg("--args")
            .arg(fixture.args_path())
            .arg("--env-columns")
            .arg(fixture.columns_path())
            .arg("--env-worker")
            .arg(fixture.home.join("worker-env.txt"))
            .args(["--help", "--", "--flag", "positional-one", "two words"])
            .env("AGY_CCLINE_PR_WORKER", "foreign-value");
        let output = run_command(command, &fixture.input("Gemini Fixture"));
        assert!(output.status.success());
        assert!(output.stdout.is_empty());
        assert!(output.stderr.is_empty());
        assert_eq!(fs::read_to_string(fixture.columns_path()).unwrap(), "240");
        let args = fs::read_to_string(fixture.args_path()).unwrap();
        assert_eq!(args, "--help\n--\n--flag\npositional-one\ntwo words\n");
        assert_eq!(
            fs::read_to_string(fixture.home.join("worker-env.txt")).unwrap(),
            "absent"
        );
    }
}

#[test]
fn separator_allows_dash_prefixed_target() {
    let fixture = Fixture::new();
    let name = format!("-stub{}", std::env::consts::EXE_SUFFIX);
    fs::copy(stub_binary(), fixture.home.join(&name)).unwrap();
    let mut command = fixture.base_command();
    command
        .arg("--")
        .arg(name)
        .arg("--args")
        .arg(fixture.args_path())
        .arg("--help")
        .env("PATH", &fixture.home);
    let output = run_command(command, &fixture.input("Gemini Fixture"));
    assert!(output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
    assert_eq!(fs::read_to_string(fixture.args_path()).unwrap(), "--help\n");
}

#[test]
fn worker_env_dispatch_never_reaches_child() {
    let fixture = Fixture::new();
    let mut command = fixture.base_command();
    command
        .arg(fixture.home.join("agy-ccline/00000000/pr"))
        .arg(&fixture.home)
        .env("AGY_CCLINE_PR_WORKER", "1");
    let output = command.stdin(Stdio::null()).output().unwrap();
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
}

#[test]
fn spawn_failure_prints_safe_single_line_diagnostic() {
    let fixture = Fixture::new();
    let mut command = fixture.base_command();
    command
        .arg("--")
        .arg(fixture.home.join("does-not-exist-bin"));
    let output = run_command(command, &fixture.input("Gemini Fixture"));
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "agy-ccline: failed to start does-not-exist-bin\n"
    );
    assert!(output.stderr.is_empty());
    #[cfg(unix)]
    {
        let mut command = fixture.base_command();
        command
            .arg("--")
            .arg(fixture.home.join("bad\ncontrol\rbin"));
        let output = run_command(command, &fixture.input("Gemini Fixture"));
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "agy-ccline: failed to start bad control bin\n"
        );
    }
}

#[test]
fn tilde_target_expands_to_home() {
    let fixture = Fixture::new();
    let inner = fixture.home.join("inner");
    fs::create_dir_all(&inner).unwrap();
    let name = format!("mystub{}", std::env::consts::EXE_SUFFIX);
    let target = inner.join(&name);
    fs::copy(stub_binary(), &target).unwrap();
    #[cfg(unix)]
    fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
    let mut command = fixture.base_command();
    command
        .arg("--")
        .arg(format!("~/inner/{name}"))
        .arg("--capture")
        .arg(fixture.capture_path());
    let output = run_command(command, &fixture.input("Gemini Fixture"));
    assert!(output.status.success(), "{output:?}");
    assert!(fixture.capture_path().exists());
}

#[test]
fn nonzero_exit_child_output_is_not_forwarded() {
    let fixture = Fixture::new();
    let output = run_command(
        fixture.command(&["--out", "secret-output\n", "--exit", "3"]),
        &fixture.input("Gemini Fixture"),
    );
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
}

#[test]
fn successful_child_output_is_forwarded_verbatim() {
    let fixture = Fixture::new();
    let output = run_command(
        fixture.command(&["--out", "line one\nline two\n"]),
        &fixture.input("Gemini Fixture"),
    );
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "line one\nline two\n"
    );
}

#[test]
#[cfg(unix)]
fn child_exit_returns_output_before_inherited_stdout_closes() {
    let fixture = Fixture::new();
    let gate = fixture.home.join("hold-child-gate.txt");
    let ack = fixture.home.join("hold-child-ack.txt");
    let mut command = fixture.command(&[
        "--out",
        "first line\nsecond line\n",
        "--hold-stdout",
        "--trickle-stdout",
    ]);
    command
        .env("STUB_HOLD_GATE", &gate)
        .env("STUB_HOLD_ACK", &ack);
    let input = fixture.input("Gemini Fixture");
    let start = std::time::Instant::now();
    let output = run_command(command, &input);
    let elapsed = start.elapsed();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).starts_with("first line\nsecond line\n"));
    assert!(elapsed < Duration::from_millis(2_500), "{elapsed:?}");
    assert!(!ack.exists(), "helper must wait for the post-return gate");
    fs::write(&gate, b"open").unwrap();
    assert!(
        wait_until(|| ack.exists(), Duration::from_millis(500)),
        "normal exit must leave legitimate background helpers alive"
    );
}

#[test]
fn unified_transforms_apply_without_database() {
    let fixture = Fixture::new();
    let mut input = fixture.input("Gemini Fixture");
    input["vim"] = json!({"mode": "NORMAL"});
    input["agent"] = json!({"name": "scout"});
    input["exceeds_200k_tokens"] = json!(true);
    input["custom_future_field"] = json!({"nested": [1, 2, 3]});
    let captured = fixture.render_json(&input);
    assert_eq!(captured["version"], "2.1.336");
    assert_eq!(captured["effort"]["level"], "high");
    assert_eq!(captured["session_name"], "Fixture session");
    assert!(captured.get("subagents").is_some());
    assert!(captured.get("quota").is_some());
    let five_hour = &captured["rate_limits"]["five_hour"];
    assert_eq!(five_hour["used_percentage"], 25.0);
    let seven_day = &captured["rate_limits"]["seven_day"];
    assert_eq!(seven_day["used_percentage"], 50.0);
    assert_eq!(captured["cost"]["total_cost_usd"], 0.42);
    assert_eq!(captured["context_window"]["total_input_tokens"], 131072);
    assert!(captured["prompt_cache"].is_null());
    assert!(captured["cost"].get("total_api_duration_ms").is_none());
    assert_eq!(captured["vim"]["mode"], "NORMAL");
    assert_eq!(captured["agent"]["name"], "scout");
    assert_eq!(captured["exceeds_200k_tokens"], true);
    assert_eq!(captured["custom_future_field"]["nested"], json!([1, 2, 3]));
}

#[test]
fn effort_is_unconditional_even_when_display_name_embeds_it() {
    let fixture = Fixture::new();
    let mut input = fixture.input("Gemini 4 Neon (XHigh)");
    input["model"]["effort"] = json!("xhigh");
    let captured = fixture.render_json(&input);
    assert_eq!(captured["effort"]["level"], "xhigh");
    assert_eq!(captured["model"]["display_name"], "Gemini 4 Neon");
    let captured = fixture.render_json(&fixture.input("Gemini Fixture (High)"));
    assert_eq!(captured["effort"]["level"], "high");
    assert_eq!(captured["model"]["display_name"], "Gemini Fixture");
    let mut input = fixture.input("Gemini 4 Neon (Beta)");
    input["model"]["effort"] = json!("xhigh");
    let captured = fixture.render_json(&input);
    assert_eq!(captured["effort"]["level"], "xhigh");
    assert_eq!(captured["model"]["display_name"], "Gemini 4 Neon (Beta)");
    let mut input = fixture.input("(XHigh)");
    input["model"]["effort"] = json!("xhigh");
    let captured = fixture.render_json(&input);
    assert_eq!(captured["effort"]["level"], "xhigh");
    assert_eq!(captured["model"]["display_name"], "(XHigh)");
    let mut input = fixture.input("Gemini 4 Neon");
    input["model"]["effort"] = json!("xhigh");
    let captured = fixture.render_json(&input);
    assert_eq!(captured["effort"]["level"], "xhigh");
    assert_eq!(captured["model"]["display_name"], "Gemini 4 Neon");
    let mut input = fixture.input("Gemini Fixture");
    input["model"]["effort"] = Value::Null;
    let captured = fixture.render_json(&input);
    assert!(captured["effort"].is_null());
    let mut input = fixture.input("Gemini Fixture");
    input["effort"] = json!({"level": "low"});
    let captured = fixture.render_json(&input);
    assert_eq!(captured["effort"]["level"], "low");
}

#[test]
fn bridge_turn_model_uses_stripped_display_name() {
    let fixture = Fixture::new();
    let conn = fixture.database(false);
    add_step(&conn, 1, fixture.now_ms - 1_000, 100, 900, 100, false);
    drop(conn);
    let mut input = fixture.input("Gemini 4 Neon (XHigh)");
    input["model"]["effort"] = json!("xhigh");
    let captured = fixture.render_json(&input);
    assert_eq!(captured["model"]["display_name"], "Gemini 4 Neon");
    let bridge = read_json(fixture.ccline.join("bridge/fixture-session.json"));
    assert_eq!(bridge["turn"]["model"], "Gemini 4 Neon");
    let env_path = fixture.home.join("hook-env-model.txt");
    let output = run_command(hook_capture_command(&fixture, true, &env_path), &input);
    assert!(output.status.success());
    let lines = read_hook_lines(&env_path);
    assert_eq!(lines[0]["message"]["model"], "Gemini 4 Neon");
}

#[test]
fn existing_rate_limits_and_cost_survive_untouched() {
    let fixture = Fixture::new();
    let mut input = fixture.input("Gemini Fixture");
    input["rate_limits"] = json!({"five_hour": {"used_percentage": 9}});
    input["cost"]["total_cost_usd"] = json!(1.25);
    input["context_window"] = json!({
        "context_window_size": 524288,
        "current_usage": {"input_tokens": 10, "cache_creation_input_tokens": 20, "cache_read_input_tokens": 90},
        "total_output_tokens": 5
    });
    let captured = fixture.render_json(&input);
    assert_eq!(captured["rate_limits"]["five_hour"]["used_percentage"], 9);
    assert!(captured["rate_limits"].get("seven_day").is_none());
    assert_eq!(captured["cost"]["total_cost_usd"], 1.25);
    assert!(captured["context_window"]
        .get("total_input_tokens")
        .is_none());
}

#[test]
fn invalid_quota_windows_are_rejected_and_third_party_fallback_applies() {
    let fixture = Fixture::new();
    let mut input = fixture.input("Claude Fixture");
    input["quota"]["3p-5h"]["remaining_fraction"] = json!(1.1);
    input["quota"]["3p-weekly"]["reset_in_seconds"] = json!(0);
    let captured = fixture.render_json(&input);
    assert_eq!(
        captured["rate_limits"]["five_hour"]["used_percentage"],
        25.0
    );
    assert_eq!(
        captured["rate_limits"]["seven_day"]["used_percentage"],
        50.0
    );

    let mut disabled = fixture.input("Claude Fixture");
    disabled["quota"]["3p-5h"]["disabled"] = json!(true);
    let captured = fixture.render_json(&disabled);
    assert_eq!(
        captured["rate_limits"]["five_hour"]["used_percentage"],
        25.0
    );

    let mut null_fraction = fixture.input("Claude Fixture");
    null_fraction["quota"]["3p-5h"]["remaining_fraction"] = Value::Null;
    let captured = fixture.render_json(&null_fraction);
    assert_eq!(
        captured["rate_limits"]["five_hour"]["used_percentage"],
        25.0
    );

    let mut amount_only = fixture.input("Claude Fixture");
    amount_only["quota"]["3p-5h"]
        .as_object_mut()
        .unwrap()
        .remove("remaining_fraction");
    amount_only["quota"]["3p-5h"]["remaining_amount"] = json!(10);
    let captured = fixture.render_json(&amount_only);
    assert_eq!(
        captured["rate_limits"]["five_hour"]["used_percentage"],
        25.0
    );

    let mut omitted = fixture.input("Claude Fixture");
    omitted["quota"]["3p-5h"]
        .as_object_mut()
        .unwrap()
        .remove("remaining_fraction");
    let captured = fixture.render_json(&omitted);
    assert_eq!(
        captured["rate_limits"]["five_hour"]["used_percentage"],
        100.0
    );

    let mut non_object = fixture.input("Claude Fixture");
    non_object["quota"]["3p-5h"] = json!(0.5);
    let captured = fixture.render_json(&non_object);
    assert_eq!(
        captured["rate_limits"]["five_hour"]["used_percentage"],
        25.0
    );
}

#[test]
fn git_origin_url_shapes_parse_hosts_and_subgroups() {
    let fixture = Fixture::new();
    for (url, host, owner, name) in [
        (
            "git@gitlab.com:group/sub/project.git",
            "gitlab.com",
            "group/sub",
            "project",
        ),
        (
            "ssh://git@github.com:22/owner/project.git",
            "github.com",
            "owner",
            "project",
        ),
        (
            "https://user:pass@gitlab.example.com/org/proj",
            "gitlab.example.com",
            "org",
            "proj",
        ),
        (
            "https://github.com/owner/project/",
            "github.com",
            "owner",
            "project",
        ),
    ] {
        let repo = fixture
            .home
            .join(format!("repo-{}", owner.replace('/', "-")));
        write_git_repo(&repo, "abc123", Some(url));
        let mut input = fixture.input_in("Gemini Fixture", &repo);
        input["pr"] = json!({});
        let captured = fixture.render_json(&input);
        assert_eq!(
            captured["workspace"]["repo"],
            json!({"host": host, "owner": owner, "name": name}),
            "url: {url}"
        );
        assert!(captured["workspace"].get("git_worktree").is_none());
        assert!(captured["worktree"].is_null());
    }
}

#[test]
fn unsupported_and_missing_origins_produce_no_repo() {
    let fixture = Fixture::new();
    for (label, url) in [
        ("windows", "C:\\Users\\x\\project"),
        ("file", "file:///srv/git/project.git"),
        ("local", "/srv/git/project"),
        ("ipv6", "git://2001:db8::1/a/b"),
    ] {
        let repo = fixture.home.join(format!("bad-{label}"));
        write_git_repo(&repo, "abc123", Some(url));
        let input = fixture.input_in("Gemini Fixture", &repo);
        let captured = fixture.render_json(&input);
        assert!(
            captured["workspace"].get("repo").is_none(),
            "url {url} must not parse"
        );
    }
    let repo = fixture.home.join("no-origin");
    write_git_repo(&repo, "abc123", None);
    let input = fixture.input_in("Gemini Fixture", &repo);
    let captured = fixture.render_json(&input);
    assert!(captured["workspace"].get("repo").is_none());
}

#[test]
fn linked_worktree_emits_full_metadata() {
    let fixture = Fixture::new();
    let main_repo = fixture.home.join("mainrepo");
    write_git_repo(
        &main_repo,
        "111aaa",
        Some("git@github.com:owner/project.git"),
    );
    let git = main_repo.join(".git");
    fs::write(git.join("refs/heads/feature"), "222bbb\n").unwrap();
    let checkout = fixture.home.join("checkout-wt");
    write_worktree(
        &main_repo,
        &checkout,
        "feature-wt",
        "ref: refs/heads/feature",
    );
    let mut input = fixture.input_in("Gemini Fixture", &checkout);
    input["pr"] = json!({});
    let captured = fixture.render_json(&input);
    assert_worktree(&captured, "feature-wt", &checkout, "feature", &main_repo);
}

#[test]
#[cfg(unix)]
fn symlinked_checkout_path_resolves_worktree_metadata() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new();
    let data = fixture.home.join("data");
    let main_repo = data.join("linkedmain");
    write_git_repo(
        &main_repo,
        "111aaa",
        Some("git@github.com:owner/project.git"),
    );
    let checkout = fixture.home.join("linkedwt");
    write_worktree(
        &main_repo,
        &checkout,
        "linked-wt",
        "ref: refs/heads/feature",
    );
    let link = fixture.home.join("linkedwt-symlink");
    symlink(&checkout, &link).unwrap();
    let mut input = fixture.input_in("Gemini Fixture", &link);
    input["pr"] = json!({});
    let captured = fixture.render_json(&input);
    assert_worktree(&captured, "linked-wt", &link, "feature", &main_repo);
    let rel_checkout = data.join("trees/relwt");
    let rel_admin = main_repo.join(".git/worktrees/rel-wt");
    fs::create_dir_all(&rel_admin).unwrap();
    fs::create_dir_all(&rel_checkout).unwrap();
    fs::write(rel_admin.join("HEAD"), "ref: refs/heads/rel-feat\n").unwrap();
    fs::write(rel_admin.join("commondir"), "../..\n").unwrap();
    fs::write(
        rel_checkout.join(".git"),
        "gitdir: ../../linkedmain/.git/worktrees/rel-wt\n",
    )
    .unwrap();
    fs::write(rel_admin.join("gitdir"), "../../../../trees/relwt/.git\n").unwrap();
    let view_dir = fixture.home.join("view");
    fs::create_dir_all(&view_dir).unwrap();
    let view_link = view_dir.join("wt");
    symlink(&rel_checkout, &view_link).unwrap();
    let mut input = fixture.input_in("Gemini Fixture", &view_link);
    input["pr"] = json!({});
    let captured = fixture.render_json(&input);
    assert_worktree(&captured, "rel-wt", &view_link, "rel-feat", &main_repo);
}

#[test]
fn detached_head_and_bare_repo_have_no_branch_or_originals() {
    let fixture = Fixture::new();
    let main_repo = fixture.home.join("detachedmain");
    write_git_repo(&main_repo, "111aaa", None);
    let git = main_repo.join(".git");
    fs::write(git.join("config"), "[core]\n\tbare = true\n").unwrap();
    let checkout = fixture.home.join("checkout-detached");
    write_worktree(&main_repo, &checkout, "detached-wt", "333ccc");
    let input = fixture.input_in("Gemini Fixture", &checkout);
    let captured = fixture.render_json(&input);
    assert_eq!(captured["workspace"]["git_worktree"], "detached-wt");
    let worktree = &captured["worktree"];
    assert_eq!(worktree["name"], "detached-wt");
    assert!(worktree.get("branch").is_none(), "{worktree}");
    assert!(worktree.get("original_cwd").is_none(), "{worktree}");
    assert!(worktree.get("original_branch").is_none(), "{worktree}");
}

#[test]
fn plain_worktrees_folder_and_submodule_gitfiles_are_not_worktrees() {
    let fixture = Fixture::new();
    let repo = fixture.home.join("foldercase");
    fs::create_dir_all(repo.join(".git/worktrees")).unwrap();
    write_git_repo(&repo, "111aaa", None);
    let nested = fixture.home.join("nestedcheckout");
    fs::create_dir_all(&nested).unwrap();
    fs::write(
        nested.join(".git"),
        format!("gitdir: {}\n", repo.join(".git/worktrees").display()),
    )
    .unwrap();
    let input = fixture.input_in("Gemini Fixture", &nested);
    let captured = fixture.render_json(&input);
    assert!(captured["workspace"].get("git_worktree").is_none());
    assert!(captured["worktree"].is_null());
    let superproject = fixture.home.join("superproject");
    write_git_repo(&superproject, "444ddd", None);
    let module_git = superproject.join(".git/modules/sub");
    fs::create_dir_all(&module_git).unwrap();
    fs::write(module_git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    let submodule = superproject.join("sub");
    fs::create_dir_all(&submodule).unwrap();
    fs::write(
        submodule.join(".git"),
        format!("gitdir: {}\n", module_git.display()),
    )
    .unwrap();
    let input = fixture.input_in("Gemini Fixture", &submodule);
    let captured = fixture.render_json(&input);
    assert!(captured["workspace"].get("git_worktree").is_none());
}

#[test]
fn config_comments_quoting_and_missing_workspace_are_handled() {
    let fixture = Fixture::new();
    let repo = fixture.home.join("quotedrepo");
    write_git_repo(&repo, "111aaa", None);
    fs::write(
        repo.join(".git/config"),
        "# comment line\n; another comment\n[core]\n\tbare = false\n[remote \"origin\"] ; tail\n\turl = \"git@github.com:owner/quoted.git\" # trailing\n",
    )
    .unwrap();
    let mut input = fixture.input("Gemini Fixture");
    input["cwd"] = json!(repo);
    input["pr"] = json!({});
    input.as_object_mut().unwrap().remove("workspace");
    let captured = fixture.render_json(&input);
    assert_eq!(captured["workspace"]["repo"]["name"], "quoted");
    assert_eq!(captured["workspace"]["repo"]["host"], "github.com");
    let mut input = fixture.input("Gemini Fixture");
    input["cwd"] = json!(repo);
    input["pr"] = json!({});
    input["workspace"] = json!("not-an-object");
    let captured = fixture.render_json(&input);
    assert_eq!(captured["workspace"], "not-an-object");
}

#[test]
fn nested_subdirectory_discovers_git_metadata_upward() {
    let fixture = Fixture::new();
    let repo = fixture.home.join("nestedrepo");
    write_git_repo(&repo, "111aaa", Some("git@github.com:owner/project.git"));
    let nested = repo.join("nested/sub");
    fs::create_dir_all(&nested).unwrap();
    let mut input = fixture.input_in("Gemini Fixture", &nested);
    input["pr"] = json!({});
    let captured = fixture.render_json(&input);
    assert_eq!(captured["workspace"]["repo"]["host"], "github.com");
    assert_eq!(captured["workspace"]["repo"]["name"], "project");
    assert_eq!(captured["workspace"]["repo"]["owner"], "owner");
}

#[test]
fn section_names_are_case_insensitive_but_subsections_keep_case() {
    let fixture = Fixture::new();
    let repo = fixture.home.join("caserepo");
    write_git_repo(&repo, "111aaa", None);
    fs::write(
        repo.join(".git/config"),
        "[Remote   \"origin\"]\n\turl = git@github.com:owner/lower.git\n",
    )
    .unwrap();
    let mut input = fixture.input_in("Gemini Fixture", &repo);
    input["pr"] = json!({});
    let captured = fixture.render_json(&input);
    assert_eq!(captured["workspace"]["repo"]["name"], "lower");
    fs::write(
        repo.join(".git/config"),
        "[remote \"ORIGIN\"]\n\turl = git@github.com:owner/upper.git\n",
    )
    .unwrap();
    let captured = fixture.render_json(&input);
    assert!(captured["workspace"].get("repo").is_none());
}

#[test]
fn planner_rows_synthesize_prompt_cache_and_api_duration() {
    let fixture = Fixture::new();
    let conn = fixture.database(true);
    add_step(&conn, 1, fixture.now_ms - 1000, 100, 900, 100, false);
    drop(conn);
    let captured = fixture.render_json(&fixture.input("Gemini Fixture"));
    let cache = &captured["prompt_cache"];
    assert_eq!(cache["caching_observed"], true);
    assert_eq!(cache["requests"], 1);
    assert_eq!(cache["misses"], 0);
    assert_eq!(cache["expected_rebuilds"], 0);
    assert!((cache["hit_ratio"].as_f64().unwrap() - 0.9).abs() < 1e-6);
    assert!(cache["last_miss_at"].is_null());
    assert_eq!(cache["recache_tokens_if_cold"], 1000);
    assert_eq!(captured["cost"]["total_api_duration_ms"], 3250);
}

#[test]
fn checkpoint_counts_one_rebuild_and_api_duration_survives_token_filter() {
    let fixture = Fixture::new();
    let conn = fixture.database(true);
    add_step(&conn, 1, fixture.now_ms - 5000, 100, 900, 100, false);
    conn.execute("INSERT INTO steps VALUES (2, 23, 3, NULL)", [])
        .unwrap();
    add_step(&conn, 3, fixture.now_ms - 1000, 100, 900, 100, false);
    add_step(&conn, 4, fixture.now_ms - 500, 10_000_001, 900, 100, false);
    drop(conn);
    let captured = fixture.render_json(&fixture.input("Gemini Fixture"));
    assert_eq!(captured["prompt_cache"]["expected_rebuilds"], 1);
    assert_eq!(captured["prompt_cache"]["requests"], 2);
    assert_eq!(captured["prompt_cache"]["recache_tokens_if_cold"], 1000);
    assert_eq!(captured["cost"]["total_api_duration_ms"], 3250 * 3);

    let fixture = Fixture::new();
    let conn = fixture.database(true);
    add_step(&conn, 1, fixture.now_ms - 1000, 100, 900, 100, false);
    conn.execute("INSERT INTO steps VALUES (2, 23, 3, NULL)", [])
        .unwrap();
    drop(conn);
    let captured = fixture.render_json(&fixture.input("Gemini Fixture"));
    assert_eq!(captured["prompt_cache"]["requests"], 1);
    assert!(captured["prompt_cache"]["recache_tokens_if_cold"].is_null());
}

#[test]
fn partial_and_output_only_rows_count_session_usage_without_cache_state() {
    let fixture = Fixture::new();
    let conn = fixture.database(true);
    for (index, status, input, cached, output) in [
        (1, 3, 0, 0, 400),
        (2, 5, 1_000, 9_000, 100),
        (3, 6, 2_000, 0, 200),
        (4, 7, 3_000, 500, 300),
    ] {
        insert_step(
            &conn,
            index,
            15,
            status,
            &encode_step(fixture.now_ms - 1000, input, cached, output, false),
        );
    }
    drop(conn);
    let captured = fixture.render_json(&fixture.input("Gemini Fixture"));
    assert_eq!(captured["output_style"]["name"], "7k used");
    assert!(captured["prompt_cache"].is_null());
    assert_eq!(captured["cost"]["total_api_duration_ms"], 3250);
    let bridge = read_json(fixture.ccline.join("bridge/fixture-session.json"));
    assert_eq!(bridge["turn"]["output_tokens"], 400);

    let fixture = Fixture::new();
    let conn = fixture.database(true);
    add_step(
        &conn,
        1,
        fixture.now_ms - 4_000,
        10_000,
        1_190_000,
        100,
        false,
    );
    add_step(&conn, 2, fixture.now_ms - 1_000, 1_500_000, 0, 100, false);
    insert_step(
        &conn,
        3,
        15,
        3,
        &encode_step(fixture.now_ms - 500, 0, 0, 400, false),
    );
    insert_step(
        &conn,
        4,
        15,
        5,
        &encode_step(fixture.now_ms - 400, 100, 100, 100, false),
    );
    drop(conn);
    let captured = fixture.render_json(&fixture.input("Gemini Fixture"));
    let cache = &captured["prompt_cache"];
    assert_eq!(cache["requests"], 2);
    assert_eq!(cache["misses"], 1);
    assert_eq!(captured["cost"]["total_api_duration_ms"], 3250 * 3);
    let cause = cache["last_miss_cause"]["causes"][0].as_str().unwrap();
    assert!(cause.contains("just missed 1.2M"), "{cause}");
}

#[test]
fn checkpoint_usage_reads_top_level_fallback_and_deduplicates() {
    let fixture = Fixture::new();
    let conn = fixture.database(true);
    let checkpoint_metadata = |top: Option<&[u8]>, fallback: Option<&[u8]>| {
        let mut metadata = Vec::new();
        if let Some(usage) = top {
            proto_bytes(&mut metadata, 9, usage);
        }
        if let Some(usage) = fallback {
            let mut container = Vec::new();
            proto_bytes(&mut container, 2, usage);
            proto_bytes(&mut metadata, 28, &container);
        }
        metadata
    };
    let top_usage = encode_usage(100, 1_000, 10, false);
    let fallback_usage = encode_usage(200, 2_000, 20, false);
    let preferred_usage = encode_usage(300, 3_000, 30, false);
    let duplicate_usage = encode_usage(999, 9_999, 99, false);
    insert_step(
        &conn,
        1,
        23,
        3,
        &checkpoint_metadata(Some(&top_usage), None),
    );
    insert_step(
        &conn,
        2,
        23,
        5,
        &checkpoint_metadata(None, Some(&fallback_usage)),
    );
    insert_step(
        &conn,
        3,
        23,
        3,
        &checkpoint_metadata(Some(&preferred_usage), Some(&duplicate_usage)),
    );
    drop(conn);
    let captured = fixture.render_json(&fixture.input("Gemini Fixture"));
    assert_eq!(captured["output_style"]["name"], "660 used");
    assert!(captured["prompt_cache"].is_null());
}

#[test]
fn overflowing_timestamp_keeps_usage_but_skips_api_duration() {
    let fixture = Fixture::new();
    let conn = fixture.database(true);
    let mut timestamp = Vec::new();
    proto_varint(&mut timestamp, 1, 1 << 60);
    let mut overflow = Vec::new();
    for field in [1, 6, 7] {
        proto_bytes(&mut overflow, field, &timestamp);
    }
    proto_bytes(&mut overflow, 9, &encode_usage(1_000, 9_000, 100, false));
    insert_step(&conn, 1, 15, 3, &overflow);
    drop(conn);
    let captured = fixture.render_json(&fixture.input("Gemini Fixture"));
    assert_eq!(captured["output_style"]["name"], "1.1k used");
    assert_eq!(captured["prompt_cache"]["requests"], 1);
    assert!(captured["cost"].get("total_api_duration_ms").is_none());
}

#[test]
fn miss_cause_and_last_miss_at_render_epoch_seconds() {
    let fixture = Fixture::new();
    let conn = fixture.database(true);
    add_step(
        &conn,
        1,
        fixture.now_ms - 400000,
        10000,
        1190000,
        100,
        false,
    );
    add_step(&conn, 2, fixture.now_ms - 300000, 1500000, 0, 100, false);
    drop(conn);
    let captured = fixture.render_json(&fixture.input("Gemini Fixture"));
    let cache = &captured["prompt_cache"];
    assert_eq!(cache["misses"], 1);
    let miss_at = cache["last_miss_at"].as_i64().unwrap();
    let expected = (fixture.now_ms - 300000) / 1000;
    assert!((miss_at - expected).abs() <= 1, "{miss_at} vs {expected}");
    let cause = cache["last_miss_cause"]["causes"][0].as_str().unwrap();
    assert!(cause.contains("5m ago missed 1.2M"), "{cause}");
}

#[test]
fn streaming_ttft_and_speed_write_bridge() {
    let fixture = Fixture::new();
    let conn = fixture.database(true);
    conn.execute(
        "INSERT INTO steps VALUES (1, 15, 8, ?1)",
        [encode_timestamps(&[
            (1, fixture.now_ms - 3250),
            (6, fixture.now_ms - 2000),
        ])],
    )
    .unwrap();
    drop(conn);
    let captured = fixture.render_json(&fixture.input("Gemini Fixture"));
    assert!(captured["prompt_cache"].is_null());
    let bridge = read_json(fixture.ccline.join("bridge/fixture-session.json"));
    assert_eq!(
        bridge["turn"],
        json!({"model": "Gemini Fixture", "ttft_ms": 1250, "tps": null})
    );
}

#[test]
fn completed_rows_write_exact_speed_and_output_tokens() {
    let fixture = Fixture::new();
    let conn = fixture.database(true);
    add_step(&conn, 1, fixture.now_ms - 1000, 100, 900, 200, false);
    drop(conn);
    let captured = fixture.render_json(&fixture.input("Gemini Fixture"));
    assert_eq!(captured["output_style"]["name"], "300 used");
    let bridge = read_json(fixture.ccline.join("bridge/fixture-session.json"));
    assert_eq!(bridge["turn"]["tps"], 100.0);
    assert_eq!(bridge["turn"]["output_tokens"], 200);
    assert_eq!(bridge["turn"]["ttft_ms"], 1250);
    assert_eq!(bridge["context"]["auto"], true);
    assert_eq!(
        bridge["context"]["categories"],
        json!([
            {"name": "Messages", "kind": "used", "tokens": 131072},
            {"name": "Free space", "kind": "free", "tokens": 393216}
        ])
    );
}

#[test]
fn fast_completed_step_clears_stale_turn_tps() {
    let fixture = Fixture::new();
    let conn = fixture.database(false);
    add_step(&conn, 1, fixture.now_ms - 1_000, 100, 900, 200, false);
    let mut fast = encode_timestamps(&[
        (1, fixture.now_ms - 3_750),
        (6, fixture.now_ms - 550),
        (7, fixture.now_ms - 500),
    ]);
    proto_bytes(&mut fast, 9, &encode_usage(100, 900, 100, false));
    insert_step(&conn, 2, 15, 3, &fast);
    drop(conn);
    fixture.render_json(&fixture.input("Gemini Fixture"));
    let bridge = read_json(fixture.ccline.join("bridge/fixture-session.json"));
    assert_eq!(
        bridge["turn"],
        json!({
            "model": "Gemini Fixture",
            "ttft_ms": 3_200,
            "tps": null,
            "duration_ms": 3_250,
            "output_tokens": 100,
            "ended_at": fixture.now_ms - 500,
        })
    );
}

#[test]
fn bridge_dedup_and_hourly_refresh() {
    let fixture = Fixture::new();
    let conn = fixture.database(false);
    add_step(&conn, 1, fixture.now_ms - 1000, 100, 900, 100, false);
    drop(conn);
    fixture.render_json(&fixture.input("Gemini Fixture"));
    let bridge = fixture.ccline.join("bridge/fixture-session.json");
    let bridge_time = modified(&bridge);
    fixture.render_json(&fixture.input("Gemini Fixture"));
    assert_eq!(modified(&bridge), bridge_time);
    let stale_time = fixture.now_ms - 3_600_001;
    let mut stale_bridge = read_json(&bridge);
    stale_bridge["updated_at"] = json!(stale_time);
    fs::write(&bridge, stale_bridge.to_string()).unwrap();
    fixture.render_json(&fixture.input("Gemini Fixture"));
    let refreshed = read_json(&bridge)["updated_at"].as_i64().unwrap();
    assert!(refreshed >= fixture.now_ms);
    for key in ["v", "session", "context", "turn"] {
        let mut invalid = read_json(&bridge);
        invalid[key] = Value::Null;
        fs::write(&bridge, invalid.to_string()).unwrap();
        fixture.render_json(&fixture.input("Gemini Fixture"));
        assert!(!read_json(&bridge)[key].is_null());
    }
}

#[test]
fn busy_database_keeps_bridge_and_drops_cache_synthesis() {
    let fixture = Fixture::new();
    let conn = fixture.database(false);
    add_step(&conn, 1, fixture.now_ms - 1000, 100, 900, 100, false);
    drop(conn);
    let input = fixture.input("Gemini Fixture");
    let captured = fixture.render_json(&input);
    assert_eq!(captured["prompt_cache"]["requests"], 1);
    let bridge = fixture.ccline.join("bridge/fixture-session.json");
    let before = fs::read(&bridge).unwrap();
    let bridge_time = modified(&bridge);
    fs::write(fixture.conversations.join("fixture-session.db-wal"), []).unwrap();
    fs::File::options()
        .write(true)
        .open(fixture.conversations.join("fixture-session.db"))
        .unwrap()
        .set_modified(SystemTime::now() + Duration::from_secs(1))
        .unwrap();
    let lock_conn = Connection::open(fixture.conversations.join("fixture-session.db")).unwrap();
    lock_conn.execute_batch("BEGIN EXCLUSIVE;").unwrap();
    let captured = fixture.render_json(&input);
    assert!(captured["prompt_cache"].is_null());
    assert_eq!(fs::read(&bridge).unwrap(), before);
    assert_eq!(modified(&bridge), bridge_time);
    lock_conn.execute_batch("ROLLBACK;").unwrap();
    let captured = fixture.render_json(&input);
    assert_eq!(captured["prompt_cache"]["requests"], 1);
    Connection::open(fixture.conversations.join("fixture-session.db"))
        .unwrap()
        .execute_batch("DROP TABLE steps;")
        .unwrap();
    let captured = fixture.render_json(&input);
    assert!(captured["prompt_cache"].is_null());
    assert!(!fixture.ccline.join("bridge/fixture-session.json").exists());
}

#[test]
fn empty_home_skips_bridge_but_still_spawns_child() {
    let fixture = Fixture::new();
    let conn = fixture.database(false);
    add_step(&conn, 1, fixture.now_ms - 1000, 100, 900, 100, false);
    drop(conn);
    let input = fixture.input("Gemini Fixture");
    let mut command = fixture.command(&[]);
    #[cfg(windows)]
    command.env("USERPROFILE", "").env("HOME", &fixture.home);
    #[cfg(not(windows))]
    command.env("HOME", "");
    let output = run_command(command, &input);
    assert!(output.status.success());
    let captured = read_json(fixture.capture_path());
    assert_eq!(captured["version"], "2.1.336");
    assert!(!fixture.ccline.join("bridge").exists());
}

#[test]
fn session_path_boundary_and_cleaned_name_collisions() {
    let fixture = Fixture::new();
    let conn = fixture.database(false);
    add_step(&conn, 1, fixture.now_ms - 1000, 100, 900, 100, false);
    drop(conn);
    let db = fixture.conversations.join("fixture-session.db");
    #[cfg(unix)]
    for session in ["a\\b", "..\\x", "a:b", "nul.txt", "lPt9.log"] {
        fs::copy(&db, fixture.conversations.join(format!("{session}.db"))).unwrap();
    }
    let captured = fixture.render_json(&fixture.input("Gemini Fixture"));
    assert_eq!(captured["prompt_cache"]["requests"], 1);
    for session in [
        "../../../outside",
        "",
        ".",
        "..",
        "foo/bar",
        "fixture-session/",
        "a\\b",
        "..\\x",
        "a:b",
        "a\0b",
        "nul.txt",
        "lPt9.log",
        "C!ON",
    ] {
        let mut input = fixture.input("Gemini Fixture");
        input["session_id"] = json!(session);
        let captured = fixture.render_json(&input);
        assert!(
            captured["prompt_cache"].is_null(),
            "session {session:?} must be rejected"
        );
    }
    fs::copy(&db, fixture.conversations.join("fixture-!session.db")).unwrap();
    fixture.render_json(&fixture.input("Gemini Fixture"));
    let mut input = fixture.input("Claude Fixture");
    input["session_id"] = json!("fixture-!session");
    fixture.render_json(&input);
    let bridge_path = fixture.ccline.join("bridge/fixture-session.json");
    assert_eq!(read_json(&bridge_path)["session"], "fixture-!session");
}

#[test]
fn atomic_write_failures_remove_bridge_temporary_files() {
    let fixture = Fixture::new();
    let conn = fixture.database(false);
    add_step(&conn, 1, fixture.now_ms - 1000, 100, 900, 100, false);
    drop(conn);
    let target = fixture.ccline.join("bridge");
    fs::create_dir_all(&target).unwrap();
    fs::create_dir(target.join("fixture-session.json")).unwrap();
    let mut child = fixture.command(&[]).spawn().unwrap();
    let temp = target.join(format!("fixture-session.{}.tmp", child.id()));
    serde_json::to_writer(
        child.stdin.take().unwrap(),
        &fixture.input("Gemini Fixture"),
    )
    .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success() && output.stderr.is_empty());
    assert!(temp.symlink_metadata().is_err());
}

#[test]
fn context_only_bridges_and_database_lifecycles() {
    let fixture = Fixture::new();
    let mut input = fixture.input("Claude Fixture");
    input["context_window"] = json!({"context_window_size": 524288, "current_usage": {"input_tokens": 10, "cache_creation_input_tokens": 20, "cache_read_input_tokens": 90}, "total_output_tokens": 5});
    let bridge = fixture.ccline.join("bridge/fixture-session.json");
    let captured = fixture.render_json(&input);
    assert_eq!(captured["output_style"]["name"], "35 used");
    let context_bridge = read_json(&bridge);
    assert!(context_bridge.get("turn").is_none());
    let context = &context_bridge["context"];
    assert_eq!(context["auto"], true);
    assert_eq!(context["window"], 524288);
    assert_eq!(context["used"], 120);
    assert_eq!(
        context["categories"],
        json!([
            {"name": "Messages", "kind": "used", "tokens": 120},
            {"name": "Free space", "kind": "free", "tokens": 524168}
        ])
    );
    drop(fixture.database(false));
    fixture.render_json(&input);
    assert!(read_json(&bridge)["turn"].is_null());
    input["context_window"] = json!({"context_window_size": 524288, "used_percentage": 0});
    let captured = fixture.render_json(&input);
    assert!(captured["output_style"].is_null());
    let context = read_json(&bridge)["context"].clone();
    assert_eq!(context["auto"], true);
    assert_eq!(
        context["categories"],
        json!([
            {"name": "Messages", "kind": "used", "tokens": 0},
            {"name": "Free space", "kind": "free", "tokens": 524288}
        ])
    );
    input["context_window"] = Value::Null;
    fixture.render_json(&input);
    assert!(!bridge.exists());
    for failure in ["corrupt", "directory", "unreadable", "wal-only"] {
        let fixture = Fixture::new();
        let conn = fixture.database(false);
        add_step(&conn, 1, fixture.now_ms, 100, 900, 100, false);
        drop(conn);
        let input = fixture.input("Gemini Fixture");
        assert_eq!(fixture.render_json(&input)["prompt_cache"]["requests"], 1);
        let db = fixture.conversations.join("fixture-session.db");
        match failure {
            "corrupt" => fs::write(&db, b"not SQLite").unwrap(),
            "directory" => {
                fs::remove_file(&db).unwrap();
                fs::create_dir(&db).unwrap();
            }
            "wal-only" => {
                fs::remove_file(&db).unwrap();
                fs::write(
                    fixture.conversations.join("fixture-session.db-wal"),
                    b"orphaned WAL",
                )
                .unwrap();
            }
            _ => {
                #[cfg(unix)]
                if can_test_permissions() {
                    fs::set_permissions(&db, fs::Permissions::from_mode(0o000)).unwrap();
                } else {
                    continue;
                }
                #[cfg(not(unix))]
                continue;
            }
        }
        let captured = fixture.render_json(&input);
        #[cfg(unix)]
        if failure == "unreadable" {
            fs::set_permissions(&db, fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert!(
            captured["prompt_cache"].is_null(),
            "{failure} must drop cache synthesis"
        );
        assert!(!fixture.ccline.join("bridge/fixture-session.json").exists());
    }
}

fn install_mock_cli(fixture: &Fixture, command: &mut Command, record_dir: &Path) {
    let bin_dir = fixture.home.join("mockbin");
    fs::create_dir_all(&bin_dir).unwrap();
    let stub = stub_binary();
    for name in ["gh", "glab"] {
        let target = bin_dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        if !target.exists() {
            fs::copy(&stub, &target).unwrap();
            #[cfg(unix)]
            fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    command.env("PATH", &bin_dir);
    command.env("STUB_CLI_RECORD_DIR", record_dir);
}

fn setup_pr_repo(
    fixture: &Fixture,
    name: &str,
    origin_url: &str,
    pushed: bool,
) -> (PathBuf, Value) {
    let repo = fixture.home.join(name);
    write_git_repo(&repo, "111aaa", Some(origin_url));
    if pushed {
        fs::write(repo.join(".git/refs/remotes/origin/main"), "111aaa\n").unwrap();
    }
    let input = fixture.input_in("Gemini Fixture", &repo);
    (repo, input)
}

fn run_pr_tick(
    fixture: &Fixture,
    input: &Value,
    record_dir: &Path,
    payload_file: Option<&Path>,
    envs: &[(&str, &str)],
) {
    let mut command = fixture.command(&[]);
    install_mock_cli(fixture, &mut command, record_dir);
    if let Some(path) = payload_file {
        command.env("STUB_CLI_STDOUT_FILE", path);
    }
    for &(key, value) in envs {
        command.env(key, value);
    }
    let output = run_command(command, input);
    assert!(output.status.success());
}

fn github_open_payload(url: &str, draft: bool, review: &str) -> String {
    let number: u64 = url
        .rsplit('/')
        .next()
        .and_then(|tail| tail.parse().ok())
        .unwrap_or(1);
    json!([{
        "number": number, "url": url,
        "isDraft": draft, "reviewDecision": review
    }])
    .to_string()
}

#[test]
fn github_open_pr_flow_caches_and_injects() {
    let fixture = Fixture::new();
    let (_repo, input) = setup_pr_repo(&fixture, "repo", "git@github.com:owner/project.git", true);
    let record_dir = fixture.home.join("records");
    let payload_file = fixture.home.join("gh-out.json");
    fs::write(
        &payload_file,
        github_open_payload(
            "https://github.com/owner/project/pull/1287",
            false,
            "APPROVED",
        ),
    )
    .unwrap();
    run_pr_tick(
        &fixture,
        &input,
        &record_dir,
        Some(&payload_file),
        &[("GH_REPO", "wrong/repo")],
    );
    let first = read_json(fixture.capture_path());
    assert!(first["pr"].is_null());
    assert!(
        wait_until(
            || find_cache_record(&fixture.home).is_some(),
            Duration::from_secs(8)
        ),
        "worker never wrote the cache"
    );
    let record = find_cache_record(&fixture.home).unwrap();
    assert_eq!(record["state"], "open");
    assert_eq!(record["pr"]["number"], 1287);
    assert_eq!(
        record["pr"]["url"],
        "https://github.com/owner/project/pull/1287"
    );
    assert_eq!(record["pr"]["review_state"], "approved");
    run_pr_tick(
        &fixture,
        &input,
        &record_dir,
        Some(&payload_file),
        &[("GH_REPO", "wrong/repo")],
    );
    let second = read_json(fixture.capture_path());
    assert_eq!(second["pr"]["number"], 1287);
    assert_eq!(second["pr"]["review_state"], "approved");
    assert!(!fixture.ccline.join("state").exists());
    assert!(!fixture.ccline.join("pr").exists());
    assert!(!fixture.home.join(".cache").exists());
    let log = fs::read_to_string(record_dir.join("gh.log")).unwrap();
    assert!(log.contains("auth\ntoken\n--no-refresh"), "{log}");
    assert!(
        log.contains("pr\nlist\n--repo\ngithub.com/owner/project\n--head\nmain\n--limit\n1\n"),
        "{log}"
    );
    assert!(
        log.contains("--json\nnumber,url,isDraft,reviewDecision\n"),
        "{log}"
    );
    assert!(!log.contains("wrong/repo"), "{log}");
    let cache_file = cache_dir_entries(&fixture.home)
        .into_iter()
        .find(|path| path.extension().is_some_and(|ext| ext == "json"))
        .unwrap();
    let pr_dir = cache_file.parent().unwrap();
    assert_eq!(pr_dir.file_name().unwrap().to_string_lossy(), "pr");
    assert_eq!(
        pr_dir.parent().unwrap().parent().unwrap().to_path_buf(),
        fixture.home.join("agy-ccline")
    );
    assert_eq!(
        pr_dir
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .len(),
        8
    );
    let mut corrupt = record;
    corrupt["pr"] = Value::Null;
    fs::write(&cache_file, corrupt.to_string()).unwrap();
    run_pr_tick(
        &fixture,
        &input,
        &record_dir,
        Some(&payload_file),
        &[("GH_REPO", "wrong/repo")],
    );
    assert!(read_json(fixture.capture_path())["pr"].is_null());
    assert!(
        wait_until(
            || {
                find_cache_record(&fixture.home)
                    .is_some_and(|r| r["state"] == "open" && r["pr"]["number"] == 1287)
            },
            Duration::from_secs(8),
        ),
        "corrupt open+null cache record never refreshed"
    );
}

#[test]
fn github_draft_and_pending_review_states_map() {
    let fixture = Fixture::new();
    let (repo, input) = setup_pr_repo(&fixture, "repo", "git@github.com:owner/project.git", true);
    let record_dir = fixture.home.join("records");
    let payload_file = fixture.home.join("gh-out.json");
    fs::write(
        &payload_file,
        github_open_payload("https://github.com/owner/project/pull/77", true, ""),
    )
    .unwrap();
    run_pr_tick(&fixture, &input, &record_dir, Some(&payload_file), &[]);
    assert!(wait_until(
        || find_cache_record(&fixture.home).is_some(),
        Duration::from_secs(8)
    ));
    assert_eq!(
        find_cache_record(&fixture.home).unwrap()["pr"]["review_state"],
        "draft"
    );
    fs::write(
        &payload_file,
        github_open_payload("https://github.com/owner/project/pull/77", false, ""),
    )
    .unwrap();
    fs::write(repo.join(".git/refs/heads/main"), "222bbb\n").unwrap();
    run_pr_tick(&fixture, &input, &record_dir, Some(&payload_file), &[]);
    assert!(wait_until(
        || {
            find_cache_record(&fixture.home)
                .is_some_and(|record| record["pr"]["review_state"] == "pending")
        },
        Duration::from_secs(8),
    ));
}

#[test]
fn github_no_pr_uses_uniform_five_minute_refresh() {
    let fixture = Fixture::new();
    let record_dir = fixture.home.join("records");
    let payload_file = fixture.home.join("gh-empty.json");
    fs::write(&payload_file, "[]").unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    for (name, pushed) in [("pushed", true), ("unpushed", false)] {
        let (_repo, input) = setup_pr_repo(
            &fixture,
            name,
            &format!("git@github.com:owner/{name}.git"),
            pushed,
        );
        run_pr_tick(&fixture, &input, &record_dir, Some(&payload_file), &[]);
        assert!(wait_until(
            || find_cache_record_named(&fixture.home, name).is_some(),
            Duration::from_secs(8)
        ));
        let record = find_cache_record_named(&fixture.home, name).unwrap();
        assert_eq!(record["state"], "none", "{name}");
        let refresh_at = record["refresh_at"].as_u64().unwrap();
        assert!(
            refresh_at >= now + 290 && refresh_at <= now + 310,
            "{name}: {refresh_at}"
        );
    }
}

#[test]
fn auth_failure_caches_unavailable_for_one_hour() {
    let fixture = Fixture::new();
    let (repo, input) = setup_pr_repo(&fixture, "repo", "git@github.com:owner/project.git", true);
    let record_dir = fixture.home.join("records");
    run_pr_tick(
        &fixture,
        &input,
        &record_dir,
        None,
        &[("STUB_CLI_AUTH_EXIT", "4")],
    );
    assert!(wait_until(
        || find_cache_record(&fixture.home).is_some(),
        Duration::from_secs(8)
    ));
    let record = find_cache_record(&fixture.home).unwrap();
    assert_eq!(record["state"], "unavailable");
    assert!(record["pr"].is_null());
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let refresh_at = record["refresh_at"].as_u64().unwrap();
    assert!(
        refresh_at >= now + 3500 && refresh_at <= now + 3700,
        "{refresh_at}"
    );
    let log = fs::read_to_string(record_dir.join("gh.log")).unwrap();
    assert!(log.contains("auth"), "{log}");
    assert!(!log.contains("pr\nlist"), "{log}");
    let invocations_before = log.matches("---").count();
    fs::write(repo.join(".git/refs/heads/main"), "222bbb\n").unwrap();
    run_pr_tick(
        &fixture,
        &input,
        &record_dir,
        None,
        &[("STUB_CLI_AUTH_EXIT", "4")],
    );
    std::thread::sleep(Duration::from_millis(150));
    let log_after = fs::read_to_string(record_dir.join("gh.log")).unwrap_or_default();
    assert_eq!(
        log_after.matches("---").count(),
        invocations_before,
        "{log_after}"
    );
}

#[test]
fn gitlab_mr_flow_writes_kind_mr() {
    let fixture = Fixture::new();
    let (_repo, input) = setup_pr_repo(
        &fixture,
        "repo",
        "git@gitlab.com:group/sub/project.git",
        true,
    );
    let record_dir = fixture.home.join("records");
    let payload_file = fixture.home.join("glab-out.json");
    fs::write(
        &payload_file,
        json!([{"iid": 77, "web_url": "https://gitlab.com/group/sub/project/-/merge_requests/77", "state": "opened"}]).to_string(),
    )
    .unwrap();
    run_pr_tick(&fixture, &input, &record_dir, Some(&payload_file), &[]);
    assert!(wait_until(
        || find_cache_record_named(&fixture.home, "project").is_some(),
        Duration::from_secs(8)
    ));
    let record = find_cache_record_named(&fixture.home, "project").unwrap();
    assert_eq!(record["state"], "open");
    assert_eq!(record["pr"]["number"], 77);
    assert_eq!(record["pr"]["kind"], "mr");
    let log = fs::read_to_string(record_dir.join("glab.log")).unwrap();
    assert!(
        log.contains("mr\nlist\n-R\ngitlab.com/group/sub/project\n--source-branch\nmain"),
        "{log}"
    );
    for (repo_name, payload) in [
        (
            "nostate",
            json!([{"iid": 78, "web_url": "https://gitlab.com/group/sub/nostate/-/merge_requests/78"}]),
        ),
        (
            "badstate",
            json!([{"iid": 79, "web_url": "https://gitlab.com/group/sub/badstate/-/merge_requests/79", "state": 123}]),
        ),
    ] {
        let (_bad_repo, bad_input) = setup_pr_repo(
            &fixture,
            repo_name,
            &format!("git@gitlab.com:group/sub/{repo_name}.git"),
            true,
        );
        let bad_payload = fixture.home.join(format!("glab-{repo_name}.json"));
        fs::write(&bad_payload, payload.to_string()).unwrap();
        run_pr_tick(&fixture, &bad_input, &record_dir, Some(&bad_payload), &[]);
        assert!(wait_until(
            || find_cache_record_named(&fixture.home, repo_name).is_some(),
            Duration::from_secs(8)
        ));
        let bad_record = find_cache_record_named(&fixture.home, repo_name).unwrap();
        assert_eq!(bad_record["state"], "error", "{repo_name}: {bad_record}");
        assert!(bad_record["pr"].is_null());
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let refresh_at = bad_record["refresh_at"].as_u64().unwrap();
        assert!(
            refresh_at >= now + 50 && refresh_at <= now + 65,
            "{repo_name}: {refresh_at}"
        );
    }
}

#[test]
fn lookup_error_caches_sixty_second_retry() {
    let fixture = Fixture::new();
    let (_repo, input) = setup_pr_repo(&fixture, "repo", "git@github.com:owner/project.git", true);
    let record_dir = fixture.home.join("records");
    run_pr_tick(
        &fixture,
        &input,
        &record_dir,
        None,
        &[
            ("STUB_CLI_AUTH_EXIT", "0"),
            ("STUB_CLI_EXIT", "2"),
            ("STUB_CLI_STDERR", "unexpected boom"),
        ],
    );
    assert!(wait_until(
        || find_cache_record_named(&fixture.home, "project").is_some(),
        Duration::from_secs(8)
    ));
    let record = find_cache_record_named(&fixture.home, "project").unwrap();
    assert_eq!(record["state"], "error");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let refresh_at = record["refresh_at"].as_u64().unwrap();
    assert!(
        refresh_at >= now + 55 && refresh_at <= now + 65,
        "{refresh_at}"
    );
    let (_repo2, input2) = setup_pr_repo(
        &fixture,
        "badjson",
        "git@github.com:owner/badjson.git",
        false,
    );
    let payload_file = fixture.home.join("truncated.json");
    fs::write(&payload_file, "{truncated").unwrap();
    run_pr_tick(&fixture, &input2, &record_dir, Some(&payload_file), &[]);
    assert!(wait_until(
        || find_cache_record_named(&fixture.home, "badjson").is_some(),
        Duration::from_secs(8)
    ));
    let bad_record = find_cache_record_named(&fixture.home, "badjson").unwrap();
    assert_eq!(bad_record["state"], "error");
    assert_ne!(bad_record["refresh_at"], json!(u64::MAX));
}

#[test]
fn commit_invalidates_open_cache_and_refetches() {
    let fixture = Fixture::new();
    let (repo, input) = setup_pr_repo(&fixture, "repo", "git@github.com:owner/project.git", true);
    let record_dir = fixture.home.join("records");
    let payload_file = fixture.home.join("gh-out.json");
    fs::write(
        &payload_file,
        github_open_payload("https://github.com/owner/project/pull/5", false, "APPROVED"),
    )
    .unwrap();
    run_pr_tick(&fixture, &input, &record_dir, Some(&payload_file), &[]);
    assert!(wait_until(
        || find_cache_record(&fixture.home).is_some(),
        Duration::from_secs(8)
    ));
    let first = find_cache_record(&fixture.home).unwrap();
    let log_len_before = fs::read_to_string(record_dir.join("gh.log"))
        .map(|l| l.len())
        .unwrap_or(0);
    fs::write(repo.join(".git/refs/heads/main"), "999fff\n").unwrap();
    run_pr_tick(&fixture, &input, &record_dir, Some(&payload_file), &[]);
    assert_eq!(read_json(fixture.capture_path())["pr"]["number"], 5);
    assert!(
        wait_until(
            || {
                find_cache_record(&fixture.home)
                    .is_some_and(|record| record["git_token"] != first["git_token"])
            },
            Duration::from_secs(8),
        ),
        "worker never refreshed after the commit"
    );
    let log_after = fs::read_to_string(record_dir.join("gh.log")).unwrap_or_default();
    assert!(log_after.len() > log_len_before, "no new lookup ran");
}

#[test]
fn unknown_host_and_missing_repo_skip_worker_entirely() {
    let fixture = Fixture::new();
    let (_repo, input) = setup_pr_repo(
        &fixture,
        "repo",
        "git@bitbucket.org:owner/project.git",
        false,
    );
    let record_dir = fixture.home.join("records");
    run_pr_tick(&fixture, &input, &record_dir, None, &[]);
    assert!(cache_dir_entries(&fixture.home).is_empty());
    assert!(!record_dir.join("gh.log").exists());
    let plain = fixture.home.join("plain");
    fs::create_dir_all(&plain).unwrap();
    let plain_input = fixture.input_in("Gemini Fixture", &plain);
    run_pr_tick(&fixture, &plain_input, &record_dir, None, &[]);
    assert!(cache_dir_entries(&fixture.home).is_empty());
    assert!(!record_dir.join("gh.log").exists());
}

#[test]
fn lock_file_prevents_worker_stampede_under_slow_cli() {
    let fixture = Fixture::new();
    let (_repo, input) = setup_pr_repo(&fixture, "repo", "git@github.com:owner/project.git", true);
    let record_dir = fixture.home.join("records");
    let payload_file = fixture.home.join("gh-out.json");
    fs::write(
        &payload_file,
        github_open_payload("https://github.com/owner/project/pull/9", false, "APPROVED"),
    )
    .unwrap();
    for _ in 0..2 {
        run_pr_tick(
            &fixture,
            &input,
            &record_dir,
            Some(&payload_file),
            &[("STUB_CLI_SLEEP_MS", "300")],
        );
    }
    assert!(wait_until(
        || find_cache_record(&fixture.home).is_some(),
        Duration::from_secs(8)
    ));
    let log = fs::read_to_string(record_dir.join("gh.log")).unwrap_or_default();
    assert_eq!(
        log.matches("---").count(),
        2,
        "exactly one auth precheck plus one lookup: {log}"
    );
}

#[test]
fn fetch_head_and_packed_refs_invalidate_git_token() {
    let fixture = Fixture::new();
    let (repo, input) = setup_pr_repo(&fixture, "repo", "git@github.com:owner/project.git", true);
    let record_dir = fixture.home.join("records");
    let payload_file = fixture.home.join("gh-out.json");
    fs::write(
        &payload_file,
        github_open_payload("https://github.com/owner/project/pull/3", false, ""),
    )
    .unwrap();
    run_pr_tick(&fixture, &input, &record_dir, Some(&payload_file), &[]);
    assert!(wait_until(
        || find_cache_record(&fixture.home).is_some(),
        Duration::from_secs(8)
    ));
    let first = find_cache_record(&fixture.home).unwrap();
    fs::remove_file(repo.join(".git/refs/remotes/origin/main")).unwrap();
    fs::write(
        repo.join(".git/packed-refs"),
        "# pack-refs with: peeled fully-peeled sorted \n222bbb refs/remotes/origin/main\n",
    )
    .unwrap();
    fs::write(
        repo.join(".git/FETCH_HEAD"),
        "222bbb\t\tbranch 'main' of github.com:owner/project\n",
    )
    .unwrap();
    run_pr_tick(&fixture, &input, &record_dir, Some(&payload_file), &[]);
    assert!(
        wait_until(
            || {
                find_cache_record(&fixture.home)
                    .is_some_and(|record| record["git_token"] != first["git_token"])
            },
            Duration::from_secs(8),
        ),
        "packed-refs move plus FETCH_HEAD never invalidated the token"
    );
    let (repo2, input2) = setup_pr_repo(
        &fixture,
        "repo2",
        "git@github.com:owner/project-two.git",
        false,
    );
    fs::create_dir_all(repo2.join(".git/refs/remotes/origin/feat")).unwrap();
    fs::write(repo2.join(".git/refs/remotes/origin/feat/main"), "444ddd\n").unwrap();
    let empty_payload = fixture.home.join("gh-empty.json");
    fs::write(&empty_payload, "[]").unwrap();
    run_pr_tick(
        &fixture,
        &input2,
        &fixture.home.join("records2"),
        Some(&empty_payload),
        &[],
    );
    assert!(wait_until(
        || find_cache_record_named(&fixture.home, "project-two").is_some(),
        Duration::from_secs(8),
    ));
    let record = find_cache_record_named(&fixture.home, "project-two").unwrap();
    assert_eq!(record["state"], "none", "{record}");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let refresh_at = record["refresh_at"].as_u64().unwrap();
    assert!(
        refresh_at >= now + 290 && refresh_at <= now + 310,
        "{refresh_at}"
    );
}

#[test]
fn null_cost_is_created_with_api_duration() {
    let fixture = Fixture::new();
    let conn = fixture.database(false);
    add_step(&conn, 1, fixture.now_ms - 1000, 100, 900, 100, false);
    drop(conn);
    let mut input = fixture.input("Gemini Fixture");
    input["cost"] = Value::Null;
    let captured = fixture.render_json(&input);
    assert_eq!(captured["cost"]["total_api_duration_ms"], 3250);
    let mut input = fixture.input("Gemini Fixture");
    input["cost"] = json!("custom");
    let captured = fixture.render_json(&input);
    assert_eq!(captured["cost"], "custom");
}

#[test]
fn null_total_cost_with_invalid_total_usd_is_preserved() {
    let fixture = Fixture::new();
    let conn = fixture.database(false);
    add_step(&conn, 1, fixture.now_ms - 30_000, 100, 900, 100, false);
    add_step(&conn, 2, fixture.now_ms - 1_000, 420_000, 0, 100, true);
    drop(conn);
    let mut input = fixture.input("Gemini 4 Neon");
    input["cost"] = json!({"total_cost_usd": null, "total_usd": -2.0});
    let captured = fixture.render_json(&input);
    assert!(captured["cost"]["total_cost_usd"].is_null());
    assert_eq!(captured["cost"]["total_usd"], json!(-2.0));
}

#[test]
#[cfg(unix)]
fn stalled_target_timeout_kills_process_group() {
    let fixture = Fixture::new();
    let pid_file = fixture.home.join("timeout-pids.txt");
    let mut input = fixture.input("Gemini Fixture");
    input["padding"] = json!("x".repeat(200_000));
    let mut command = fixture.base_command();
    command
        .arg("--")
        .arg(stub_binary())
        .arg("--timeout-victim")
        .env("STUB_TIMEOUT_PID_FILE", &pid_file);
    let start = std::time::Instant::now();
    let output = run_command_timeout(command, &input, Duration::from_secs(8));
    let elapsed = start.elapsed();
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
    assert!(
        elapsed >= Duration::from_millis(4_300),
        "target must reach the 4.5 s deadline: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(7),
        "target must not exceed the deadline: {elapsed:?}"
    );
    let text = fs::read_to_string(&pid_file).unwrap();
    let pids: Vec<u32> = text.lines().filter_map(|line| line.parse().ok()).collect();
    assert_eq!(pids.len(), 2, "{text}");
    for pid in &pids {
        assert!(*pid > 1, "refusing to signal non-child pid {pid}");
    }
    let alive = |pid: u32| {
        Command::new("/bin/kill")
            .args(["-s", "0", "--", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    };
    let all_dead = wait_until(
        || pids.iter().all(|pid| !alive(*pid)),
        Duration::from_millis(500),
    );
    for pid in &pids {
        if alive(*pid) {
            kill_pid(*pid);
        }
    }
    assert!(all_dead, "timeout must kill the target process group");
}

#[test]
#[cfg(unix)]
fn bulk_stdout_is_bounded_without_pipe_deadlock() {
    let fixture = Fixture::new();
    let command = fixture.command(&["--bulk-stdout"]);
    let input = fixture.input("Gemini Fixture");
    let start = std::time::Instant::now();
    let output = run_command_timeout(command, &input, Duration::from_secs(5));
    assert!(output.status.success());
    assert_eq!(output.stdout.len(), 256 * 1024);
    assert!(output.stdout.iter().all(|byte| *byte == b'x'));
    assert!(output.stderr.is_empty());
    assert!(start.elapsed() < Duration::from_secs(3));

    let command = fixture.command(&["--bulk-stdout", "--exit", "3"]);
    let output = run_command_timeout(command, &input, Duration::from_secs(5));
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
}

#[test]
fn non_null_invalid_upstream_cost_is_preserved() {
    let fixture = Fixture::new();
    let conn = fixture.database(false);
    add_step(&conn, 1, fixture.now_ms - 30_000, 100, 900, 100, false);
    add_step(&conn, 2, fixture.now_ms - 1_000, 420_000, 0, 100, true);
    drop(conn);
    for (index, invalid) in [json!("unknown"), json!(-2.0)].into_iter().enumerate() {
        let mut input = fixture.input("Gemini 4 Neon");
        input["cost"] = json!({"total_cost_usd": invalid});
        let env_path = fixture
            .home
            .join(format!("hook-env-invalid-cost-{index}.txt"));
        let output = run_command(hook_capture_command(&fixture, true, &env_path), &input);
        assert!(output.status.success());
        let captured = read_json(fixture.capture_path());
        assert_eq!(captured["cost"]["total_cost_usd"], invalid);
        let lines = read_hook_lines(&env_path);
        assert!(lines.iter().all(|line| line.get("costUSD").is_none()));
    }
}

#[test]
fn unrelated_packed_refs_mtime_does_not_invalidate_pr_cache() {
    let fixture = Fixture::new();
    let (repo, input) = setup_pr_repo(&fixture, "repo", "git@github.com:owner/project.git", true);
    let record_dir = fixture.home.join("records");
    let payload_file = fixture.home.join("gh-out.json");
    fs::write(
        &payload_file,
        github_open_payload("https://github.com/owner/project/pull/5", false, ""),
    )
    .unwrap();
    run_pr_tick(&fixture, &input, &record_dir, Some(&payload_file), &[]);
    assert!(wait_until(
        || find_cache_record(&fixture.home).is_some(),
        Duration::from_secs(8),
    ));
    let invocations = fs::read_to_string(record_dir.join("gh.log"))
        .unwrap()
        .matches("---")
        .count();
    fs::write(
        repo.join(".git/packed-refs"),
        "# pack-refs with: peeled fully-peeled sorted \n999fff refs/tags/unrelated\n",
    )
    .unwrap();
    run_pr_tick(&fixture, &input, &record_dir, Some(&payload_file), &[]);
    std::thread::sleep(Duration::from_millis(150));
    let after = fs::read_to_string(record_dir.join("gh.log"))
        .unwrap()
        .matches("---")
        .count();
    assert_eq!(
        after, invocations,
        "packed-refs mtime alone must not trigger a worker refresh"
    );
}

#[test]
fn child_exiting_without_reading_stdin_still_forwards_stdout() {
    let fixture = Fixture::new();
    let mut input = fixture.input("Gemini Fixture");
    input["padding"] = json!("x".repeat(200_000));
    let output = run_command(
        fixture.command(&["--skip-stdin", "--out", "broken pipe tolerated\n"]),
        &input,
    );
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "broken pipe tolerated\n"
    );
}

#[test]
fn ccline_directory_gate_skips_bridge_creation_but_keeps_session_metrics() {
    let fixture = Fixture::new();
    fs::remove_dir_all(&fixture.ccline).unwrap();
    let conn = fixture.database(true);
    add_step(&conn, 1, fixture.now_ms - 1000, 100, 900, 200, false);
    add_gen_metadata(
        &conn,
        1,
        &encode_gen_metadata(150_000, 512_000, &[(Some(7), 150_000)], 0),
    );
    drop(conn);
    let captured = fixture.render_json(&fixture.input("Gemini Fixture"));
    assert!(!fixture.ccline.exists());
    assert_eq!(captured["prompt_cache"]["requests"], 1);
    assert_eq!(captured["cost"]["total_api_duration_ms"], 3250);
    assert_eq!(captured["output_style"]["name"], "300 used");
    assert_eq!(captured["context_window"]["used_percentage"], json!(25.6));
    assert_eq!(
        captured["context_window"]["remaining_percentage"],
        json!(74.4)
    );

    let mut clamped = fixture.input("Gemini Fixture");
    clamped["context_window"]["used_percentage"] = json!(110.0);
    let captured = fixture.render_json(&clamped);
    assert_eq!(captured["context_window"]["used_percentage"], json!(100.0));
    assert_eq!(
        captured["context_window"]["remaining_percentage"],
        json!(0.0)
    );
}

#[test]
fn ccline_home_override_and_missing_override_precedence() {
    let fixture = Fixture::new();
    let conn = fixture.database(false);
    add_step(&conn, 1, fixture.now_ms - 1000, 100, 900, 200, false);
    drop(conn);
    let input = fixture.input("Gemini Fixture");

    let custom_home = fixture.home.join("custom-ccline");
    fs::create_dir_all(&custom_home).unwrap();
    let mut command = fixture.command(&[]);
    command.env("CCLINE_HOME", &custom_home);
    let output = run_command(command, &input);
    assert!(output.status.success());
    assert!(custom_home.join("bridge/fixture-session.json").exists());
    assert!(!fixture.ccline.join("bridge").exists());

    let missing_home = fixture.home.join("missing-ccline");
    let mut command = fixture.command(&[]);
    command.env("CCLINE_HOME", &missing_home);
    let output = run_command(command, &input);
    assert!(output.status.success());
    assert!(!missing_home.exists());
    assert!(!fixture.ccline.join("bridge").exists());
}

#[test]
fn gen_metadata_breakdown_decodes_inline_and_large_blobs() {
    let entries = [
        (None, 1_000),
        (Some(0), 500),
        (Some(1), 8_500),
        (Some(2), 12_000),
        (Some(3), 4_000),
        (Some(4), 6_000),
        (Some(5), 3_000),
        (Some(6), 5_000),
        (Some(7), 110_000),
        (Some(99), 999_999),
    ];
    for wal in [true, false] {
        for padding_len in [0, 2_200_000] {
            let fixture = Fixture::new();
            let conn = fixture.database(wal);
            add_step(&conn, 1, fixture.now_ms - 1000, 100, 900, 200, false);
            let stale = encode_gen_metadata(10, 100, &[(Some(7), 10)], 0);
            let latest = encode_gen_metadata(150_000, 512_000, &entries, padding_len);
            if padding_len > 0 {
                assert!(latest.len() > 2_097_152);
            }
            add_gen_metadata(&conn, 1, &stale);
            add_gen_metadata(&conn, 2, &latest);
            drop(conn);

            let captured = fixture.render_json(&fixture.input("Gemini Fixture"));
            assert_eq!(
                captured["context_window"]["context_window_size"],
                json!(512_000),
                "wal={wal} pad={padding_len}"
            );
            assert_eq!(
                captured["context_window"]["used_percentage"],
                json!(25.6),
                "wal={wal} pad={padding_len}"
            );
            assert_eq!(
                captured["context_window"]["remaining_percentage"],
                json!(74.4),
                "wal={wal} pad={padding_len}"
            );
            let bridge = read_json(fixture.ccline.join("bridge/fixture-session.json"));
            let context = &bridge["context"];
            assert_eq!(context["auto"], true, "wal={wal} pad={padding_len}");
            assert_eq!(context["threshold"], 512_000, "wal={wal} pad={padding_len}");
            assert_eq!(context["window"], 512_000, "wal={wal} pad={padding_len}");
            assert_eq!(context["used"], 150_000, "wal={wal} pad={padding_len}");
            assert_eq!(
                context["categories"],
                json!([
                    {"name": "System prompt", "kind": "used", "tokens": 10_000},
                    {"name": "System tools", "kind": "used", "tokens": 12_000},
                    {"name": "Memory files", "kind": "used", "tokens": 4_000},
                    {"name": "MCP tools", "kind": "used", "tokens": 6_000},
                    {"name": "Skills", "kind": "used", "tokens": 3_000},
                    {"name": "Custom agents", "kind": "used", "tokens": 5_000},
                    {"name": "Messages", "kind": "used", "tokens": 110_000},
                    {"name": "Free space", "kind": "free", "tokens": 362_000}
                ]),
                "wal={wal} pad={padding_len}"
            );
        }
    }
}

#[test]
fn gen_metadata_zero_totals_preserve_previous_context_values() {
    let fixture = Fixture::new();
    let conn = fixture.database(false);
    let mut chat_start = Vec::new();
    for (used, maximum) in [(150_000, 512_000), (0, 0)] {
        let mut context = Vec::new();
        proto_varint(&mut context, 1, used);
        proto_varint(&mut context, 4, maximum);
        let mut entry = Vec::new();
        proto_varint(&mut entry, 4, 1_000);
        let mut categories = Vec::new();
        proto_bytes(&mut categories, 1, &entry);
        proto_bytes(&mut context, 3, &categories);
        proto_bytes(&mut chat_start, 10, &context);
    }
    let mut model = Vec::new();
    proto_bytes(&mut model, 9, &chat_start);
    let mut metadata = Vec::new();
    proto_bytes(&mut metadata, 1, &model);
    add_gen_metadata(&conn, 1, &metadata);
    drop(conn);

    fixture.render_json(&fixture.input("Gemini Fixture"));
    let bridge = read_json(fixture.ccline.join("bridge/fixture-session.json"));
    assert_eq!(bridge["context"]["used"], 150_000);
    assert_eq!(bridge["context"]["threshold"], 512_000);
}

#[test]
fn output_style_synthesizes_formatted_tokens_and_preserves_existing() {
    let fixture = Fixture::new();
    let conn = fixture.database(false);
    add_step(&conn, 1, fixture.now_ms - 1000, 1_000, 900, 500, false);

    let mut input = fixture.input("Gemini Fixture");
    input["output_style"] = json!({"name": "Concise"});
    let preserved = fixture.render_json(&input);
    assert_eq!(preserved["output_style"], json!({"name": "Concise"}));

    input["output_style"] = Value::Null;
    let synthesized = fixture.render_json(&input);
    assert_eq!(synthesized["output_style"]["name"], "1.5k used");

    for (tokens, expected) in [(245_000, "245k used"), (1_200_000, "1.2M used")] {
        conn.execute(
            "UPDATE steps SET metadata = ?1 WHERE idx = 1",
            params![encode_step(fixture.now_ms - 1000, tokens, 0, 0, false)],
        )
        .unwrap();
        let captured = fixture.render_json(&input);
        assert_eq!(captured["output_style"]["name"], expected);
    }
}

#[test]
fn current_usage_backfills_from_latest_done_step_and_preserves_untouched_fields() {
    let fixture = Fixture::new();
    let conn = fixture.database(false);
    add_step(&conn, 1, fixture.now_ms - 1000, 150_000, 60_000, 100, false);
    drop(conn);

    let mut input = fixture.input("Gemini Fixture");
    input["context_window"]["total_output_tokens"] = json!(2_000);
    input["cost"]["total_duration_ms"] = json!(777);
    let captured = fixture.render_json(&input);
    assert_eq!(
        captured["context_window"]["current_usage"],
        json!({
            "input_tokens": 150_000,
            "output_tokens": 100,
            "cache_creation_input_tokens": 0,
            "cache_read_input_tokens": 60_000,
        })
    );
    assert_eq!(
        captured["context_window"]["remaining_percentage"],
        json!(75.0)
    );
    assert_eq!(captured["exceeds_200k_tokens"], json!(true));
    assert_eq!(
        captured["context_window"]["total_output_tokens"],
        json!(2_000)
    );
    assert_eq!(captured["cost"]["total_duration_ms"], json!(777));
    assert_eq!(captured["thinking"], json!({"enabled": true}));

    let mut explicit = fixture.input("Gemini Fixture");
    explicit["thinking"] = json!({"enabled": false});
    let captured = fixture.render_json(&explicit);
    assert_eq!(captured["thinking"], json!({"enabled": false}));

    let fixture = Fixture::new();
    let conn = fixture.database(false);
    add_step(&conn, 1, fixture.now_ms - 1000, 100, 900, 100, true);
    drop(conn);
    let mut thinking_only = fixture.input("Gemini Fixture");
    thinking_only["model"]["effort"] = Value::Null;
    let captured = fixture.render_json(&thinking_only);
    assert_eq!(captured["thinking"], json!({"enabled": true}));
}

#[test]
fn current_usage_fallback_without_database_preserves_output_style_behavior() {
    let fixture = Fixture::new();

    let captured = fixture.render_json(&fixture.input("Gemini Fixture"));
    assert_eq!(
        captured["context_window"]["current_usage"],
        json!({
            "input_tokens": 131_072,
            "output_tokens": 0,
            "cache_creation_input_tokens": 0,
            "cache_read_input_tokens": 0,
        })
    );
    assert_eq!(
        captured["context_window"]["remaining_percentage"],
        json!(75.0)
    );
    assert_eq!(captured["exceeds_200k_tokens"], json!(false));
    assert_eq!(captured["output_style"]["name"], "131k used");
}

#[test]
fn current_usage_preserves_upstream_values_and_skips_zero_percent() {
    let fixture = Fixture::new();
    let mut input = fixture.input("Gemini Fixture");
    input["context_window"]["current_usage"] = json!({
        "input_tokens": 150_000,
        "output_tokens": 100,
        "cache_creation_input_tokens": 60_000,
        "cache_read_input_tokens": 0,
    });
    input["exceeds_200k_tokens"] = json!(false);

    let captured = fixture.render_json(&input);
    assert_eq!(
        captured["context_window"]["current_usage"],
        json!({
            "input_tokens": 150_000,
            "output_tokens": 100,
            "cache_creation_input_tokens": 60_000,
            "cache_read_input_tokens": 0,
        })
    );
    assert_eq!(captured["exceeds_200k_tokens"], json!(false));

    let mut zero = fixture.input("Gemini Fixture");
    zero["context_window"]["used_percentage"] = json!(0.0);
    let captured = fixture.render_json(&zero);
    assert!(captured["context_window"].get("current_usage").is_none());
    assert_eq!(
        captured["context_window"]["remaining_percentage"],
        json!(100.0)
    );
    assert_eq!(captured["exceeds_200k_tokens"], json!(false));
}

#[test]
fn remaining_percentage_clamps_and_preserves_existing_values() {
    let fixture = Fixture::new();
    let mut input = fixture.input("Gemini Fixture");
    input["context_window"]["used_percentage"] = json!(150.0);
    let captured = fixture.render_json(&input);
    assert_eq!(
        captured["context_window"]["remaining_percentage"],
        json!(0.0)
    );

    let mut preserved = fixture.input("Gemini Fixture");
    preserved["context_window"]["remaining_percentage"] = json!(42.5);
    let captured = fixture.render_json(&preserved);
    assert_eq!(
        captured["context_window"]["remaining_percentage"],
        json!(42.5)
    );
}

#[test]
fn cwd_workspace_reciprocal_backfill_preserves_non_object_workspace() {
    let fixture = Fixture::new();
    let home = json!(fixture.home.to_string_lossy());

    let mut missing_cwd = fixture.input("Gemini Fixture");
    missing_cwd.as_object_mut().unwrap().remove("cwd");
    let captured = fixture.render_json(&missing_cwd);
    assert_eq!(captured["cwd"], home);
    assert_eq!(captured["workspace"]["current_dir"], home);

    let mut missing_workspace = fixture.input("Gemini Fixture");
    missing_workspace
        .as_object_mut()
        .unwrap()
        .remove("workspace");
    let captured = fixture.render_json(&missing_workspace);
    assert_eq!(
        captured["workspace"],
        json!({"current_dir": fixture.home.to_string_lossy(), "added_dirs": []})
    );

    let mut null_workspace = fixture.input("Gemini Fixture");
    null_workspace["workspace"] = Value::Null;
    let captured = fixture.render_json(&null_workspace);
    assert_eq!(
        captured["workspace"],
        json!({"current_dir": fixture.home.to_string_lossy(), "added_dirs": []})
    );

    let mut project_only = fixture.input("Gemini Fixture");
    project_only["workspace"] = json!({"project_dir": fixture.home.to_string_lossy()});
    let captured = fixture.render_json(&project_only);
    assert_eq!(captured["workspace"]["current_dir"], home);
    assert_eq!(captured["workspace"]["project_dir"], home);
    assert_eq!(captured["workspace"]["added_dirs"], json!([]));

    let mut added_dirs = fixture.input("Gemini Fixture");
    added_dirs["workspace"]["added_dirs"] = json!(["/tmp/extra"]);
    let captured = fixture.render_json(&added_dirs);
    assert_eq!(captured["workspace"]["added_dirs"], json!(["/tmp/extra"]));

    let mut non_object = fixture.input("Gemini Fixture");
    non_object["workspace"] = json!("not-an-object");
    let captured = fixture.render_json(&non_object);
    assert_eq!(captured["workspace"], json!("not-an-object"));
}

#[test]
fn hook_injects_uniformly_and_payload_matches_db_totals() {
    let fixture = Fixture::new();
    let conn = fixture.database(true);
    add_step(&conn, 1, fixture.now_ms - 30_000, 100, 900, 100, false);
    add_step(&conn, 2, fixture.now_ms - 1_000, 420_000, 0, 100, true);
    drop(conn);
    let input = fixture.input("Gemini Fixture");

    for separator in [false, true] {
        let env_path = fixture.home.join(format!("hook-env-{separator}.txt"));
        let mut command = hook_capture_command(&fixture, separator, &env_path);
        command.env("NODE_OPTIONS", "--max-old-space-size=64");
        let output = run_command(command, &input);
        assert!(output.status.success());

        let (node_options, payload) = read_hook_env(&env_path);
        assert!(
            node_options
                .starts_with("--max-old-space-size=64 --import=data:text/javascript;base64,"),
            "{node_options}"
        );
        assert_eq!(node_options.split_whitespace().count(), 2);
        let payload: Value = serde_json::from_str(&payload).unwrap();
        let captured = read_json(fixture.capture_path());
        let slug = payload["slug"].as_str().unwrap();
        assert_eq!(Path::new(slug).components().count(), 1, "{slug}");
        let transcript = fixture
            .home
            .join(".claude")
            .join("projects")
            .join(slug)
            .join("fixture-session.jsonl");
        assert_eq!(
            captured["transcript_path"],
            json!(transcript.to_string_lossy())
        );
        let roots = payload["roots"].as_array().unwrap();
        let claude_root = fixture.home.join(".claude");
        let canonical_root = fs::canonicalize(&fixture.home).unwrap().join(".claude");
        assert!(
            roots.contains(&json!(claude_root.to_string_lossy())),
            "{roots:?}"
        );
        assert!(
            roots.contains(&json!(canonical_root.to_string_lossy())),
            "{roots:?}"
        );
        assert_eq!(payload["file"], json!("fixture-session.jsonl"));
        assert_eq!(payload["mtimeMs"], json!(fixture.now_ms - 1_000));

        let lines = payload["records"].as_array().unwrap().clone();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["type"], json!("assistant"));
        assert_eq!(lines[0]["requestId"], json!("agy-req-0"));
        assert_eq!(
            lines[0]["message"]["usage"],
            json!({
                "input_tokens": 100,
                "output_tokens": 100,
                "cache_creation_input_tokens": 0,
                "cache_read_input_tokens": 900,
            })
        );
        assert_eq!(lines[0]["costUSD"], json!(0.0));
        assert_eq!(lines[1]["type"], json!("assistant"));
        assert_eq!(lines[1]["requestId"], json!("agy-req-1"));
        assert_eq!(lines[1]["costUSD"], json!(0.42));
        assert_eq!(
            lines[1]["message"]["usage"],
            json!({
                "input_tokens": 420_000,
                "output_tokens": 100,
                "cache_creation_input_tokens": 0,
                "cache_read_input_tokens": 0,
            })
        );
        assert_eq!(lines[1]["message"]["stop_reason"], json!("end_turn"));
        assert_eq!(lines[1]["timestamp"], json!(fixture.now_ms - 1_000));
        assert_eq!(
            lines[2],
            json!({"type": "summary", "summary": "Fixture session"})
        );
    }
}

#[test]
fn hook_omits_costusd_when_absent() {
    let fixture = Fixture::new();
    let conn = fixture.database(false);
    add_step(&conn, 1, fixture.now_ms - 1_000, 100, 900, 100, false);
    drop(conn);
    let mut input = fixture.input("Gemini Fixture");
    input.as_object_mut().unwrap().remove("cost");
    let env_path = fixture.home.join("hook-env-no-cost.txt");

    let output = run_command(hook_capture_command(&fixture, true, &env_path), &input);
    assert!(output.status.success());
    let lines = read_hook_lines(&env_path);
    let captured = read_json(fixture.capture_path());
    assert!(captured["cost"].get("total_cost_usd").is_none());
    assert_eq!(lines.len(), 2);
    assert!(lines[0].get("costUSD").is_none());
    assert_eq!(lines[0]["message"]["usage"]["input_tokens"], json!(100));
    assert_eq!(lines[1]["type"], json!("summary"));
}

#[test]
fn pricing_backfills_official_model_costs_and_splits_lines() {
    let fixture = Fixture::new();
    let conn = fixture.database(false);
    add_step(
        &conn,
        1,
        fixture.now_ms - 30_000,
        1_000_000,
        1_000_000,
        100_000,
        false,
    );
    add_step(
        &conn,
        2,
        fixture.now_ms - 1_000,
        2_000_000,
        500_000,
        200_000,
        false,
    );
    drop(conn);
    let mut input = fixture.input("Gemini 4 Neon (XHigh)");
    input.as_object_mut().unwrap().remove("cost");
    let env_path = fixture.home.join("hook-env-pricing.txt");

    let output = run_command(hook_capture_command(&fixture, true, &env_path), &input);
    assert!(output.status.success());
    let captured = read_json(fixture.capture_path());
    let lines = read_hook_lines(&env_path);
    let rates = (3.0, 15.0, 0.0, 0.15);
    let prior_cost = official_cost(1_000_000, 100_000, 0, 1_000_000, rates);
    let latest_cost = official_cost(2_000_000, 200_000, 0, 500_000, rates);
    let total_cost = prior_cost + latest_cost;
    assert_eq!(captured["cost"]["total_cost_usd"], json!(total_cost));
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["costUSD"], json!(prior_cost));
    assert_eq!(lines[1]["costUSD"], json!(latest_cost));
}

#[test]
fn pricing_preserves_upstream_cost_and_zeroes_prior_line() {
    let fixture = Fixture::new();
    let conn = fixture.database(false);
    add_step(&conn, 1, fixture.now_ms - 30_000, 100, 900, 100, false);
    add_step(&conn, 2, fixture.now_ms - 1_000, 420_000, 0, 100, true);
    drop(conn);
    let mut input = fixture.input("Gemini 4 Neon (XHigh)");
    input["cost"]["total_usd"] = json!(1.23);
    let env_path = fixture.home.join("hook-env-upstream-pricing.txt");

    let output = run_command(hook_capture_command(&fixture, true, &env_path), &input);
    assert!(output.status.success());
    let captured = read_json(fixture.capture_path());
    let lines = read_hook_lines(&env_path);
    assert_eq!(captured["cost"]["total_cost_usd"], json!(1.23));
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["costUSD"], json!(0.0));
    assert_eq!(lines[1]["costUSD"], json!(1.23));
}

#[test]
fn pricing_applies_official_agy_model_rates() {
    let fixture = Fixture::new();
    let current_usage = |usage: [u64; 4]| {
        json!({
            "input_tokens": usage[0],
            "output_tokens": usage[1],
            "cache_creation_input_tokens": usage[2],
            "cache_read_input_tokens": usage[3],
        })
    };
    let cost_for = |id: &str, display: &str, usage: [u64; 4]| {
        let mut input = fixture.input("Gemini Fixture");
        input["model"]["id"] = json!(id);
        input["model"]["display_name"] = json!(display);
        input.as_object_mut().unwrap().remove("cost");
        input["context_window"] = json!({
            "context_window_size": 524288,
            "current_usage": current_usage(usage),
        });
        let captured = fixture.render_json(&input);
        captured["cost"]["total_cost_usd"].as_f64().unwrap()
    };

    let usage = [10_000, 1_000, 3_000, 2_000];
    let [input, output, cache_creation, cache_read] = usage;
    for (id, display, rates) in [
        ("gemini-4-carbon", "Gemini 4 Carbon", (4.0, 20.0, 0.0, 0.20)),
        ("gemini-4-argon", "Gemini 4 Argon", (4.0, 20.0, 0.0, 0.20)),
        ("gemini-4-neon", "Gemini 4 Neon", (3.0, 15.0, 0.0, 0.15)),
        (
            "gemini-4-hydrogen",
            "Gemini 4 Hydrogen",
            (1.5, 7.5, 0.0, 0.075),
        ),
        (
            "gemini-3.8-flash",
            "Gemini 3.8 Flash",
            (0.75, 3.75, 0.0, 0.075),
        ),
        ("claude-opus-5.5", "Claude Opus 5.5", (4.0, 20.0, 5.0, 0.20)),
        (
            "claude-sonnet-5.5",
            "Claude Sonnet 5.5",
            (2.0, 10.0, 2.5, 0.10),
        ),
    ] {
        let expected = official_cost(input, output, cache_creation, cache_read, rates);
        assert_eq!(cost_for(id, "Unknown Display", usage), expected, "{id}");
        assert_eq!(
            cost_for("unknown-id", display, usage),
            expected,
            "{display}"
        );
    }

    let mut non_object = fixture.input("Gemini Fixture");
    non_object["model"]["id"] = json!("gemini-4-neon");
    non_object["model"]["display_name"] = json!("Unknown Display");
    non_object["cost"] = json!("custom");
    non_object["context_window"] = json!({
        "context_window_size": 524288,
        "current_usage": current_usage([1_000, 100, 0, 0]),
    });
    let captured = fixture.render_json(&non_object);
    assert_eq!(captured["cost"], json!("custom"));

    let mut unlisted = fixture.input("Unknown Display");
    unlisted["model"]["id"] = json!("unknown-id");
    unlisted.as_object_mut().unwrap().remove("cost");
    unlisted["context_window"] = json!({
        "context_window_size": 524288,
        "current_usage": current_usage(usage),
    });
    let captured = fixture.render_json(&unlisted);
    assert!(captured["cost"].get("total_cost_usd").is_none());
}

#[test]
fn hook_skips_unsafe_session_id() {
    let fixture = Fixture::new();
    let mut input = fixture.input("Gemini Fixture");
    for (index, session_id) in ["../unsafe", ".", "a:b"].into_iter().enumerate() {
        input["session_id"] = json!(session_id);
        let env_path = fixture.home.join(format!("hook-env-unsafe-{index}.txt"));
        let output = run_command(hook_capture_command(&fixture, true, &env_path), &input);
        assert!(output.status.success());
        let captured = read_json(fixture.capture_path());
        assert!(captured.get("transcript_path").is_none());
        assert_eq!(read_hook_env(&env_path), (String::new(), String::new()));
    }
}

#[test]
fn hook_skips_empty_data_session() {
    let fixture = Fixture::new();
    let mut input = fixture.input("Gemini Fixture");
    input.as_object_mut().unwrap().remove("cost");
    input.as_object_mut().unwrap().remove("conversation_title");
    input["context_window"]["used_percentage"] = json!(0.0);
    let env_path = fixture.home.join("hook-env-empty.txt");

    let output = run_command(hook_capture_command(&fixture, true, &env_path), &input);
    assert!(output.status.success());
    let captured = read_json(fixture.capture_path());
    assert!(captured.get("transcript_path").is_none());
    assert_eq!(read_hook_env(&env_path), (String::new(), String::new()));
}

#[cfg(unix)]
#[test]
fn node_zero_file_virtual_transcript_end_to_end() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new();
    let claude_home = fixture.home.join(".claude");
    fs::remove_dir_all(&claude_home).unwrap();
    assert!(!claude_home.exists());

    let conn = fixture.database(true);
    add_step(&conn, 1, fixture.now_ms - 30_000, 100, 900, 100, false);
    add_step(&conn, 2, fixture.now_ms - 1_000, 420_000, 0, 100, true);
    drop(conn);

    let input = fixture.input("Gemini Fixture");
    let env_path = fixture.home.join("hook-env.txt");
    let output = run_command(hook_capture_command(&fixture, true, &env_path), &input);
    assert!(output.status.success());
    let payload: Value = serde_json::from_str(&read_hook_env(&env_path).1).unwrap();
    let slug = payload["slug"].as_str().unwrap();
    let config_root = fixture.home.join("claude-config");
    let projects_root = config_root.join("projects");
    let project_dir = projects_root.join(slug);
    fs::create_dir_all(&project_dir).unwrap();
    let real_file = project_dir.join("real.jsonl");
    fs::write(&real_file, "{\"type\":\"real\"}\n").unwrap();
    let transcript = project_dir.join("fixture-session.jsonl");
    let home_transcript = claude_home
        .join("projects")
        .join(slug)
        .join("fixture-session.jsonl");
    let probe_root = ProbeTempDir::new();
    let script = probe_root.path().join("probe.mjs");
    fs::write(
        &script,
        r##"import { accessSync, createReadStream, existsSync, lstatSync, readFileSync, readdirSync, realpathSync, statSync } from 'node:fs';
import { access, lstat, open, readFile, readdir, realpath, stat } from 'node:fs/promises';
import path from 'node:path';
import { createRequire } from 'node:module';

const require = createRequire(import.meta.url);
const cjsFs = require('node:fs');
const cjsFsp = require('node:fs/promises');
const failures = [];
const check = (condition, label) => {
  if (!condition) failures.push(label);
};
const inputText = await new Promise((resolve, reject) => {
  let text = '';
  process.stdin.on('data', (chunk) => { text += chunk; });
  process.stdin.on('error', reject);
  process.stdin.on('end', () => resolve(text));
});
const input = JSON.parse(inputText);
const transcript = input.transcript_path;
const projectDir = process.env.TEST_PROJECT_DIR;
const projectsRoot = process.env.TEST_PROJECTS_ROOT;
const homeTranscript = process.env.TEST_HOME_TRANSCRIPT;
const realFile = process.env.TEST_REAL_FILE;
const sessionFile = process.env.TEST_SESSION_FILE;
const slug = process.env.TEST_SLUG;

const esmText = await readFile(transcript, 'utf8');
const syncText = readFileSync(transcript, 'utf8');
const cjsText = cjsFs.readFileSync(transcript, 'utf8');
const homeText = cjsFs.readFileSync(homeTranscript, 'utf8');
const cjsPromiseText = await cjsFsp.readFile(homeTranscript, 'utf8');
const callbackText = await new Promise((resolve, reject) => {
  cjsFs.readFile(transcript, 'utf8', (error, value) => error ? reject(error) : resolve(value));
});
for (const [label, value] of [
  ['sync readFileSync', syncText],
  ['CJS readFileSync', cjsText],
  ['home virtual readFileSync', homeText],
  ['CJS promises readFile', cjsPromiseText],
  ['callback readFile', callbackText],
]) {
  check(value === esmText, label);
}
check(existsSync(transcript), 'existsSync primary transcript');
check(existsSync(homeTranscript), 'existsSync home transcript');

const streamText = await new Promise((resolve, reject) => {
  let text = '';
  createReadStream(transcript, { encoding: 'utf8' })
    .on('data', (chunk) => { text += chunk; })
    .on('error', reject)
    .on('end', () => resolve(text));
});
check(streamText === esmText, 'createReadStream full read');
const streamSlice = await new Promise((resolve, reject) => {
  let text = '';
  createReadStream(transcript, { encoding: 'utf8', start: 1, end: 8 })
    .on('data', (chunk) => { text += chunk; })
    .on('error', reject)
    .on('end', () => resolve(text));
});
check(streamSlice === Buffer.from(esmText, 'utf8').subarray(1, 9).toString(), 'createReadStream byte range');

const primaryStats = await stat(transcript);
check(primaryStats.isFile() && !primaryStats.isDirectory(), 'promise stat virtual file');
check(primaryStats.size === Buffer.byteLength(esmText), 'promise stat size');
check(statSync(homeTranscript).isFile(), 'statSync home file');

const promiseNames = await readdir(projectDir);
const syncNames = readdirSync(projectDir);
for (const [label, names] of [['promise readdir', promiseNames], ['sync readdir', syncNames]]) {
  check(names.includes(sessionFile), `${label} includes virtual transcript`);
  check(names.includes('real.jsonl'), `${label} merges real entry`);
}
const dirents = await readdir(projectDir, { withFileTypes: true });
const virtualDirent = dirents.find((entry) => entry.name === sessionFile);
const realDirent = dirents.find((entry) => entry.name === 'real.jsonl');
check(Boolean(virtualDirent && virtualDirent.isFile() && !virtualDirent.isDirectory()), 'virtual dirent type');
check(Boolean(realDirent && realDirent.isFile()), 'real dirent type');
const recursiveNames = readdirSync(projectsRoot, { recursive: true }).map(String);
check(recursiveNames.some((name) => name.endsWith(path.join(slug, sessionFile))), 'recursive readdir virtual transcript');
const recursiveDirents = readdirSync(projectsRoot, { withFileTypes: true, recursive: true });
const virtualRecursive = recursiveDirents.find((entry) => entry.name === sessionFile);
check(Boolean(virtualRecursive), 'recursive virtual dirent exists');
check(virtualRecursive?.parentPath === projectDir && virtualRecursive?.path === projectDir, 'recursive virtual dirent parent paths');
const bufferNames = readdirSync(projectDir, { encoding: 'buffer' });
check(bufferNames.every((name) => Buffer.isBuffer(name)), 'readdir buffer names are buffers');
check(bufferNames.some((name) => name.toString() === sessionFile), 'readdir buffer includes virtual transcript');
const bufferDirents = readdirSync(projectDir, { withFileTypes: true, encoding: 'buffer' });
const bufferVirtual = bufferDirents.find((entry) => Buffer.isBuffer(entry.name) && entry.name.toString() === sessionFile);
check(Boolean(bufferVirtual), 'readdir buffer dirent name');
check(readFileSync(realFile, 'utf8').includes('"type":"real"'), 'real jsonl remains readable');
const realFdHandle = await open(realFile, 'r');
const fdText = await new Promise((resolve, reject) => {
  let text = '';
  createReadStream(transcript, { fd: realFdHandle.fd, encoding: 'utf8', autoClose: false })
    .on('data', (chunk) => { text += chunk; })
    .on('error', reject)
    .on('end', () => resolve(text));
});
check(fdText.includes('"type":"real"'), 'createReadStream fd reads real fd');
await realFdHandle.close();

const bigintSync = statSync(transcript, { bigint: true });
const bytes = Buffer.from(esmText, 'utf8');
check(bigintSync.isFile() && !bigintSync.isDirectory(), 'bigint stat file');
check(typeof bigintSync.ino === 'bigint' && bigintSync.ino > 0n, 'bigint stat inode');
const mtimeInstant = statSync(transcript).mtimeInstant;
check(mtimeInstant === undefined || Boolean(globalThis.Temporal && mtimeInstant instanceof globalThis.Temporal.Instant), 'number mtimeInstant');
const bigMtimeInstant = statSync(transcript, { bigint: true }).mtimeInstant;
check(bigMtimeInstant === undefined || Boolean(globalThis.Temporal && bigMtimeInstant instanceof globalThis.Temporal.Instant), 'bigint mtimeInstant');
const bigintHandle = await open(transcript, 'r');
const bigintHandleStats = await bigintHandle.stat({ bigint: true });
check(bigintHandleStats.isFile() && typeof bigintHandleStats.ino === 'bigint', 'bigint handle stat');
await bigintHandle.close();
check(statSync(transcript, { throwIfNoEntry: false })?.isFile(), 'sync stat missing fallback file');
check(lstatSync(transcript, { throwIfNoEntry: false })?.isFile(), 'sync lstat missing fallback file');
check(statSync(path.join(projectDir, 'missing.jsonl'), { throwIfNoEntry: false }) === undefined, 'sync stat unknown undefined');
check((await stat(transcript, { throwIfNoEntry: false }))?.isFile(), 'promise stat missing fallback file');
check((await lstat(transcript, { throwIfNoEntry: false }))?.isFile(), 'promise lstat missing fallback file');
const nativeMissing = await stat(path.join(input.cwd, 'agy-missing-native.jsonl'), { throwIfNoEntry: false })
  .catch((error) => {
    if (error.code !== 'ENOENT') {
      throw error;
    }
    return false;
  });
if (nativeMissing === undefined) {
  check((await stat(path.join(projectDir, 'missing.jsonl'), { throwIfNoEntry: false })) === undefined, 'promise stat unknown undefined');
}

check(realpathSync(transcript) === transcript, 'realpathSync virtual path');
const realpathBuffer = realpathSync(transcript, { encoding: 'buffer' });
check(Buffer.isBuffer(realpathBuffer) && realpathBuffer.toString() === transcript, 'realpathSync buffer');
check(realpathSync.native(transcript) === transcript, 'realpathSync native path');
const nativeBuffer = realpathSync.native(transcript, { encoding: 'buffer' });
check(Buffer.isBuffer(nativeBuffer) && nativeBuffer.toString() === transcript, 'realpathSync native buffer');
check(await realpath(transcript) === transcript, 'promise realpath path');
check(Buffer.isBuffer(await realpath(transcript, { encoding: 'buffer' })), 'promise realpath buffer');

const accessFailures = [];
for (const mode of [cjsFs.constants.W_OK, cjsFs.constants.X_OK]) {
  try {
    accessSync(transcript, mode);
    accessFailures.push('sync');
  } catch (error) {
    if (error.code !== 'EACCES') accessFailures.push('sync-code');
  }
  try {
    await access(transcript, mode);
    accessFailures.push('promise');
  } catch (error) {
    if (error.code !== 'EACCES') accessFailures.push('promise-code');
  }
}
check(accessFailures.length === 0, 'access rejects write and execute');

const readHandle = await open(transcript, 'r');
const allBuffer = Buffer.alloc(bytes.length);
const allRead = await readHandle.read(allBuffer, 0, bytes.length, -1);
check(allRead.bytesRead === bytes.length, 'cursor read full file');
const eofRead = await readHandle.read(Buffer.alloc(8), 0, 8, -1);
check(eofRead.bytesRead === 0, 'cursor read at eof');
const eofBigIntRead = await readHandle.read(Buffer.alloc(8), 0, 8, -1n);
check(eofBigIntRead.bytesRead === 0, 'bigint cursor read at eof');
for (const position of [NaN, -2]) {
  let rejected = false;
  try {
    await readHandle.read(Buffer.alloc(4), 0, 1, position);
  } catch (error) {
    rejected = error.code === 'ERR_OUT_OF_RANGE';
  }
  check(rejected, `invalid read position ${position}`);
}
for (const position of [bytes.length + 1, BigInt(bytes.length) + 1n]) {
  const eofPositionRead = await readHandle.read(Buffer.alloc(4), 0, 1, position);
  check(eofPositionRead.bytesRead === 0, `past-end read position ${position}`);
}
await readHandle.close();
const cursorHandle = await open(transcript, 'r');
check(await cursorHandle.readFile('utf8') === esmText, 'consecutive readFile first');
check(await cursorHandle.readFile('utf8') === '', 'consecutive readFile second');
await cursorHandle.close();
const defaultsHandle = await open(transcript, 'r');
const defaultsBuffer = Buffer.alloc(4);
const defaultsRead = await defaultsHandle.read(defaultsBuffer, null, null, null);
check(defaultsRead.bytesRead === 4 && defaultsBuffer.equals(bytes.subarray(0, 4)), 'null read defaults');
await defaultsHandle.close();

let cbCalls = 0;
const onCallbackThrow = () => {};
process.on('uncaughtException', onCallbackThrow);
cjsFs.readFile(transcript, 'utf8', () => {
  cbCalls += 1;
  throw new Error('callback-boom');
});
await new Promise((resolve) => setTimeout(resolve, 60));
process.off('uncaughtException', onCallbackThrow);
check(cbCalls === 1, 'callback invoked once on thrown user error');

const handle = await open(transcript, 'r');
const handleStats = await handle.stat();
check(handleStats.isFile() && handleStats.size === primaryStats.size, 'virtual FileHandle stat');
const positionalBuffer = Buffer.alloc(16);
const positionalRead = await handle.read(positionalBuffer, 0, 16, 0);
check(positionalRead.bytesRead === 16 && positionalBuffer.equals(bytes.subarray(0, 16)), 'virtual FileHandle positional read');
const objectBuffer = Buffer.alloc(8);
const objectRead = await handle.read({ buffer: objectBuffer, offset: 0, length: 8, position: 1 });
check(objectRead.bytesRead === 8 && objectBuffer.equals(bytes.subarray(1, 9)), 'virtual FileHandle object read');
const defaultRead = await handle.read({ offset: 0, length: 4, position: 0 });
check(defaultRead.bytesRead === 4 && defaultRead.buffer.length === 16384 && defaultRead.buffer.subarray(0, 4).equals(bytes.subarray(0, 4)), 'virtual FileHandle default buffer read');
const bareHandle = await open(transcript, 'r');
const bareRead = await bareHandle.read();
const bareLength = Math.min(bytes.length, 16384);
check(bareRead.bytesRead === bareLength && bareRead.buffer.length === 16384 && bareRead.buffer.subarray(0, bareLength).equals(bytes.subarray(0, bareLength)), 'virtual FileHandle bare read');
await bareHandle.close();
check(await handle.readFile('utf8') === esmText, 'virtual FileHandle readFile');
await handle.close();

const lines = esmText.trim().split('\n').map((line) => JSON.parse(line));
const assistant = lines.filter((line) => line.type === 'assistant');
check(assistant.length === 2, 'two assistant usage lines');
check(lines.at(-1).type === 'summary' && lines.at(-1).summary === 'Fixture session', 'summary line');
const usageSum = (field) => assistant.reduce((sum, line) => sum + (line.message.usage[field] || 0), 0);
check(usageSum('input_tokens') === Number(process.env.TEST_EXPECT_INPUT), 'cumulative input tokens');
check(usageSum('output_tokens') === Number(process.env.TEST_EXPECT_OUTPUT), 'cumulative output tokens');
check(usageSum('cache_read_input_tokens') === Number(process.env.TEST_EXPECT_CACHED), 'cumulative cached tokens');
check(usageSum('cache_creation_input_tokens') === 0, 'cache creation stays zero');
const latest = assistant.at(-1);
check(latest.sessionId === input.session_id, 'latest session id');
check(latest.cwd === input.cwd, 'latest cwd');
check(latest.message.id === 'agy-msg-1' && latest.requestId === 'agy-req-1', 'latest ids');
check(latest.message.stop_reason === 'end_turn', 'latest stop reason');
check(latest.message.usage.input_tokens === Number(process.env.TEST_LATEST_INPUT), 'latest input tokens');
check(latest.message.usage.output_tokens === Number(process.env.TEST_LATEST_OUTPUT), 'latest output tokens');
check(latest.message.usage.cache_read_input_tokens === 0, 'latest cache read tokens');
check(latest.costUSD === 0.42, 'latest costUSD');
check(assistant[0].costUSD === 0.0, 'prior line has zero upstream costUSD');
check(assistant.every((line) => line.timestamp.endsWith('Z') && !Number.isNaN(Date.parse(line.timestamp))), 'ISO timestamps');

if (failures.length > 0) {
  console.error(failures.join('\n'));
  process.exit(1);
}
console.log(JSON.stringify({ ok: true, lines: lines.length, ino: primaryStats.ino, dirIno: statSync(projectDir).ino }));
"##,
    )
    .unwrap();
    let real_script = probe_root.path().join("probe-real.mjs");
    fs::write(
        &real_script,
        r##"import { readFileSync, readdirSync } from 'node:fs';
let inputText = '';
for await (const chunk of process.stdin) inputText += chunk;
const input = JSON.parse(inputText);
const text = readFileSync(input.transcript_path, 'utf8');
const matches = readdirSync(process.env.TEST_PROJECTS_ROOT, { withFileTypes: true, recursive: true })
  .filter((entry) => entry.name === process.env.TEST_SESSION_FILE);
const parent = matches[0] && (matches[0].parentPath || matches[0].path);
if (!text.includes('"type":"real"') || matches.length !== 1 || parent !== process.env.TEST_PROJECT_DIR) {
  console.error('real transcript was masked or duplicated');
  process.exit(1);
}
console.log(JSON.stringify({ ok: true, real: true }));
"##,
    )
    .unwrap();
    let legacy_dirent_script = probe_root.path().join("legacy-dirent.mjs");
    fs::write(
        &legacy_dirent_script,
        r##"import fs from 'node:fs';
const original = fs.readdirSync;
fs.readdirSync = function (...args) {
  const entries = original.apply(this, args);
  if (args[1]?.recursive && args[1]?.withFileTypes) {
    for (const entry of entries) {
      const parent = entry.parentPath || entry.path;
      Object.defineProperties(entry, {
        parentPath: { value: undefined, configurable: true },
        path: { value: parent, configurable: true },
      });
    }
  }
  return entries;
};
"##,
    )
    .unwrap();
    let ino_script = probe_root.path().join("probe-ino.mjs");
    fs::write(
        &ino_script,
        r##"import { statSync } from 'node:fs';
let inputText = '';
for await (const chunk of process.stdin) inputText += chunk;
const input = JSON.parse(inputText);
console.log(JSON.stringify({ ino: statSync(input.transcript_path).ino }));
"##,
    )
    .unwrap();

    let alias_script = probe_root.path().join("probe-alias.mjs");
    fs::write(
        &alias_script,
        r##"import { existsSync, readFileSync, readdirSync, realpathSync, statSync } from 'node:fs';
import path from 'node:path';
let inputText = '';
for await (const chunk of process.stdin) inputText += chunk;
const input = JSON.parse(inputText);
const failures = [];
const check = (condition, label) => {
  if (!condition) failures.push(label);
};
const link = process.env.TEST_SYMLINK_ROOT;
const transcript = input.transcript_path;
const sessionFile = path.basename(transcript);
const slug = path.basename(path.dirname(transcript));
const canonicalRoot = realpathSync(link);
const canonicalProjects = path.join(canonicalRoot, 'projects');
const canonicalProject = path.join(canonicalProjects, slug);
const canonicalTranscript = path.join(canonicalProject, sessionFile);
check(canonicalRoot !== link, 'symlinked root resolves to a distinct canonical path');
check(transcript === path.join(link, 'projects', slug, sessionFile), 'transcript keeps the symlinked root');
check(realpathSync(transcript) === transcript, 'realpathSync keeps the symlinked transcript');
check(existsSync(canonicalTranscript), 'existsSync through canonical alias');
check(statSync(canonicalTranscript).isFile(), 'statSync through canonical alias');
check(realpathSync(canonicalTranscript) === canonicalTranscript, 'realpathSync through canonical alias');
check(readdirSync(canonicalProject).includes(sessionFile), 'readdirSync through canonical alias');
check(readdirSync(canonicalProjects, { recursive: true }).map(String).some((name) => name.endsWith(path.join(slug, sessionFile))), 'recursive readdirSync through canonical alias');
const text = readFileSync(canonicalTranscript, 'utf8');
check(text === readFileSync(transcript, 'utf8') && text.includes('agy-req-1'), 'readFileSync through canonical alias');
if (failures.length > 0) {
  console.error(failures.join('\n'));
  process.exit(1);
}
console.log(JSON.stringify({ ok: true }));
"##,
    )
    .unwrap();
    let alias_target = fixture.home.join("claude-alias-target");
    fs::create_dir_all(&alias_target).unwrap();
    let alias_link = fixture.home.join("claude-alias-link");
    symlink(&alias_target, &alias_link).unwrap();
    let config_entries = format!(
        "{},{}",
        config_root.to_string_lossy(),
        claude_home.to_string_lossy()
    );
    let node_command = |node: &Path, script: &Path| {
        let mut command = fixture.base_command();
        command
            .arg("--")
            .arg(node)
            .arg(script)
            .env("CLAUDE_CONFIG_DIR", &config_entries)
            .env("TEST_PROJECT_DIR", &project_dir)
            .env("TEST_PROJECTS_ROOT", &projects_root)
            .env("TEST_HOME_TRANSCRIPT", &home_transcript)
            .env("TEST_REAL_FILE", &real_file)
            .env("TEST_SESSION_FILE", "fixture-session.jsonl")
            .env("TEST_SLUG", slug)
            .env("TEST_EXPECT_INPUT", "420100")
            .env("TEST_EXPECT_OUTPUT", "200")
            .env("TEST_EXPECT_CACHED", "900")
            .env("TEST_LATEST_INPUT", "420000")
            .env("TEST_LATEST_OUTPUT", "100");
        command
    };
    let node_runtimes: Vec<PathBuf> = node_candidates()
        .into_iter()
        .filter(|node| node_supports_import(node))
        .collect();
    if node_runtimes.is_empty() {
        eprintln!("skipping: node >= 18.18 not available");
        return;
    }
    for node in &node_runtimes {
        let output = run_command(node_command(node, &script), &input);
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(!stdout.trim().is_empty(), "node probe produced no stdout");
        let summary: Value = serde_json::from_str(stdout.trim()).unwrap();
        assert_eq!(summary["ok"], json!(true));
        assert_eq!(summary["lines"], json!(3));
        assert!(summary["ino"].as_u64().unwrap() > 0);
        assert_ne!(summary["dirIno"], summary["ino"]);
        assert!(!transcript.exists());
        assert!(!claude_home.exists());

        let mut alias_command = fixture.base_command();
        alias_command
            .arg("--")
            .arg(node)
            .arg(&alias_script)
            .env("CLAUDE_CONFIG_DIR", &alias_link)
            .env("TEST_SYMLINK_ROOT", &alias_link);
        let output = run_command(alias_command, &input);
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        let alias_summary: Value =
            serde_json::from_str(String::from_utf8(output.stdout).unwrap().trim()).unwrap();
        assert_eq!(alias_summary["ok"], json!(true));

        let stable_output = run_command(node_command(node, &ino_script), &input);
        assert!(stable_output.status.success());
        assert!(stable_output.stderr.is_empty());
        let stable_summary: Value =
            serde_json::from_str(String::from_utf8(stable_output.stdout).unwrap().trim()).unwrap();
        assert_eq!(stable_summary["ino"], summary["ino"]);

        let conn = Connection::open(fixture.conversations.join("fixture-session.db")).unwrap();
        conn.execute(
            "UPDATE steps SET metadata = ?1 WHERE idx = 1",
            params![encode_step(fixture.now_ms - 29_999, 100, 900, 100, false)],
        )
        .unwrap();
        drop(conn);
        let changed_output = run_command(node_command(node, &ino_script), &input);
        assert!(changed_output.status.success());
        assert!(changed_output.stderr.is_empty());
        let changed_summary: Value =
            serde_json::from_str(String::from_utf8(changed_output.stdout).unwrap().trim()).unwrap();
        assert_ne!(changed_summary["ino"], summary["ino"]);

        let conn = Connection::open(fixture.conversations.join("fixture-session.db")).unwrap();
        conn.execute(
            "UPDATE steps SET metadata = ?1 WHERE idx = 1",
            params![encode_step(fixture.now_ms - 30_000, 100, 900, 100, false)],
        )
        .unwrap();
        drop(conn);

        fs::write(&transcript, "{\"type\":\"real\"}\n").unwrap();
        for legacy_dirents in [false, true] {
            let mut command = node_command(node, &real_script);
            if legacy_dirents {
                command.env(
                    "NODE_OPTIONS",
                    format!("--import=\"{}\"", legacy_dirent_script.display()),
                );
            }
            let output = run_command(command, &input);
            assert!(output.status.success());
            assert!(output.stderr.is_empty());
            let stdout = String::from_utf8(output.stdout).unwrap();
            let summary: Value = serde_json::from_str(stdout.trim()).unwrap();
            assert_eq!(summary["ok"], json!(true));
            assert_eq!(summary["real"], json!(true));
        }
        assert!(!claude_home.exists());
        fs::remove_file(&transcript).unwrap();
    }
}

#[test]
fn pb_plaintext_fallback_and_empty_j0_validation() {
    let fixture = Fixture::new();
    write_pb(&fixture, &sample_pb_plaintext(fixture.now_ms - 1000));
    let captured = fixture.render_json(&fixture.input("Gemini Fixture"));
    assert_simple_pb_metrics(&captured);

    let fixture = Fixture::new();
    let binary = write_fixture_binary(&fixture, Container::Macho);
    write_pb(&fixture, &empty_encrypted_pb(PB_TEST_KEY, true));
    let captured = render_pb_with_binary(&fixture, &binary, &fixture.input("Gemini Fixture"));
    assert_no_pb_metrics(&captured);
    let cache = pb_cache_value(&fixture.home, "fixture-session.json")
        .expect("valid empty encrypted pb should be cached");
    assert_eq!(cache["steps"], json!([]));
    assert!(cache["breakdown"].is_null());

    let fixture = Fixture::new();
    let binary = write_fixture_binary(&fixture, Container::Macho);
    write_pb(&fixture, &empty_encrypted_pb(PB_TEST_KEY, false));
    let captured = render_pb_with_binary(&fixture, &binary, &fixture.input("Gemini Fixture"));
    assert_no_pb_metrics(&captured);
    assert!(user_cache_files(&fixture.home, Some("pb"), Some("fixture-session.json")).is_empty());
}

#[test]
fn pb_extracts_keys_from_synthetic_containers() {
    for binary_kind in [Container::Macho, Container::Pe, Container::Elf] {
        let fixture = Fixture::new();
        let (_binary, pb_path, captured) = render_valid_encrypted_pb(&fixture, binary_kind);
        assert_simple_pb_metrics(&captured);
        let cache =
            pb_cache_value(&fixture.home, "fixture-session.json").expect("pb cache should exist");
        assert_eq!(cache["v"], 2);
        assert_eq!(cache["path"], json!(pb_path.to_string_lossy()));
        assert_eq!(cache["fp"].as_array().unwrap().len(), 5);
        assert_eq!(cache["steps"].as_array().unwrap().len(), 1);
        assert_eq!(cache["steps"][0][0], 0);
        assert_eq!(cache["breakdown"][0], 150_000);
        assert_eq!(cache["breakdown"][1], 512_000);
        let key_cache = key_cache_value(&fixture.home).expect("key cache should exist");
        assert_eq!(key_cache["v"], 1);
        assert_eq!(key_cache["key_hex"].as_str().unwrap().len(), 64);
        let root = fixture.home.join("agy-ccline");
        let users: Vec<PathBuf> = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .collect();
        assert_eq!(users.len(), 1);
        let user = &users[0];
        let name = user.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(name.len(), 8);
        assert!(
            name.bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()),
            "{name}"
        );
        let pb_dir = user.join("pb");
        let key_file = user.join("agy-key.json");
        let pb_file = pb_dir.join("fixture-session.json");
        assert!(pb_dir.is_dir() && key_file.is_file() && pb_file.is_file());
        #[cfg(unix)]
        {
            assert_eq!(test_mode(&root), 0o1777);
            assert_eq!(test_mode(user), 0o700);
            assert_eq!(test_mode(&pb_dir), 0o700);
            assert_eq!(test_mode(&key_file), 0o600);
            assert_eq!(test_mode(&pb_file), 0o600);
        }
    }
}

#[test]
fn pb_rejects_bad_closures_and_truncated_binaries() {
    for container in [Container::Macho, Container::Pe, Container::Elf] {
        let fixture = Fixture::new();
        let binary = write_fixture_binary_with(
            &fixture,
            container,
            Corruptions {
                bad_closure: true,
                ..Corruptions::default()
            },
        );
        write_pb(
            &fixture,
            &encrypted_sample_pb(fixture.now_ms - 1000, PB_TEST_KEY),
        );
        let captured = render_pb_with_binary(&fixture, &binary, &fixture.input("Gemini Fixture"));
        assert_no_pb_metrics(&captured);
        assert!(
            user_cache_files(&fixture.home, Some("pb"), Some("fixture-session.json")).is_empty()
        );
    }

    for (container, cut) in [
        (Container::Macho, 0x300usize),
        (Container::Pe, 0x100usize),
        (Container::Elf, 0x80usize),
    ] {
        let fixture = Fixture::new();
        let mut truncated = container_bytes(container);
        truncated.truncate(cut);
        let binary = fixture.home.join("agy-truncated-binary");
        write_test_binary_bytes(&binary, &truncated);
        write_pb(
            &fixture,
            &encrypted_sample_pb(fixture.now_ms - 1000, PB_TEST_KEY),
        );
        let captured = render_pb_with_binary(&fixture, &binary, &fixture.input("Gemini Fixture"));
        assert_no_pb_metrics(&captured);
        assert!(
            user_cache_files(&fixture.home, Some("pb"), Some("fixture-session.json")).is_empty()
        );
    }
}

#[test]
fn pb_encrypted_multistep_metrics_and_breakdown() {
    let fixture = Fixture::new();
    let binary = write_fixture_binary(&fixture, Container::Macho);
    let now = fixture.now_ms;
    let payload = vec![0x5a; 2_097_153];
    let done_one = encode_pb_step(
        15,
        3,
        &[&encode_step(now - 10_000, 1_000, 9_000, 100, false)],
        &[(19, payload.as_slice())],
    );
    let running = encode_pb_step(
        15,
        8,
        &[&encode_timestamps(&[(1, now - 5_000), (6, now - 4_000)])],
        &[],
    );
    let partial = encode_pb_step(15, 5, &[&encode_retry_usage(400, 600, 0)], &[]);
    let checkpoint = encode_pb_step(23, 3, &[], &[]);
    let empty_done = encode_pb_step(15, 3, &[&[]], &[]);
    let done_two = encode_pb_step(
        15,
        3,
        &[&encode_step(now - 1_000, 100, 0, 900, false)],
        &[(6, b"nested-subtrajectory"), (159, b"generic-step")],
    );
    let first_generator = encode_gen_metadata(999_999, 512_000, &[(Some(7), 999_999)], 0);
    let last_generator = encode_gen_metadata(150_000, 512_000, &[(Some(7), 150_000)], 0);
    let plaintext = encode_trajectory(
        &[
            &done_one,
            &running,
            &partial,
            &checkpoint,
            &empty_done,
            &done_two,
        ],
        &[&first_generator, &last_generator],
    );
    write_pb(&fixture, &encrypt_pb(PB_TEST_KEY, &plaintext));
    let captured = render_pb_with_binary(&fixture, &binary, &fixture.input("Gemini Fixture"));
    assert_eq!(captured["output_style"]["name"], "3.1k used");
    assert_eq!(captured["cost"]["total_api_duration_ms"], 6500);
    let cache = &captured["prompt_cache"];
    assert_eq!(cache["requests"], 2);
    assert_eq!(cache["expected_rebuilds"], 1);
    assert_eq!(cache["misses"], 0);
    let ratio = cache["hit_ratio"].as_f64().unwrap();
    assert!((ratio - 9000.0 / 10_100.0).abs() < 1e-9, "{ratio}");
    assert_eq!(
        captured["context_window"]["context_window_size"],
        json!(512_000)
    );
    assert_eq!(
        captured["context_window"]["current_usage"],
        json!({
            "input_tokens": 100,
            "output_tokens": 900,
            "cache_creation_input_tokens": 0,
            "cache_read_input_tokens": 0,
        })
    );
    let bridge = read_json(fixture.ccline.join("bridge/fixture-session.json"));
    assert_eq!(bridge["turn"]["output_tokens"], 900);
    assert_eq!(bridge["turn"]["tps"], 450.0);
    assert_eq!(bridge["context"]["used"], 150_000);
    assert_eq!(bridge["context"]["threshold"], 512_000);
    assert_eq!(
        bridge["context"]["categories"][0],
        json!({"name": "Messages", "kind": "used", "tokens": 150_000})
    );
    let stored = pb_cache_value(&fixture.home, "fixture-session.json").expect("pb cache");
    let steps = stored["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 6);
    assert_eq!(steps[0][0], 0);
    assert_eq!(steps[1][0], 1);
    assert_eq!(steps[2][0], 2);
    assert_eq!(steps[2][2], json!([400, 600, 0, 0, 0]));
    assert_eq!(steps[3], json!([3, null]));
    assert_eq!(steps[4], json!([0, [null, null, null], [0, 0, 0, 0, 0]]));
    assert_eq!(steps[5][0], 0);
    assert!(stored.to_string().len() < 10_000, "{stored}");
}

#[test]
fn pb_key_cache_hit_invalidation_and_stale_retry() {
    let fixture = Fixture::new();
    let (binary, _pb_path, captured) = render_valid_encrypted_pb(&fixture, Container::Macho);
    assert_simple_pb_metrics(&captured);
    let cache_path = user_cache_files(&fixture.home, Some("pb"), Some("fixture-session.json"))
        .pop()
        .expect("pb cache");
    fs::remove_file(&cache_path).unwrap();

    // A warm key cache decrypts even when the binary content is corrupt.
    let original = fs::read(&binary).unwrap();
    rewrite_preserving_mtime(&binary, &vec![0; original.len()]);
    let captured = render_pb_with_binary(&fixture, &binary, &fixture.input("Gemini Fixture"));
    assert_simple_pb_metrics(&captured);

    // A changed binary fingerprint drops the cached key.
    let cache_path = user_cache_files(&fixture.home, Some("pb"), Some("fixture-session.json"))
        .pop()
        .expect("pb cache");
    fs::remove_file(&cache_path).unwrap();
    fs::write(&binary, vec![0; 128]).unwrap();
    let captured = render_pb_with_binary(&fixture, &binary, &fixture.input("Gemini Fixture"));
    assert_no_pb_metrics(&captured);

    // A stale cached key triggers one re-extraction and a successful retry.
    let fixture = Fixture::new();
    let (binary, _pb_path, captured) = render_valid_encrypted_pb(&fixture, Container::Macho);
    assert_simple_pb_metrics(&captured);
    let cache_path = user_cache_files(&fixture.home, Some("pb"), Some("fixture-session.json"))
        .pop()
        .expect("pb cache");
    fs::remove_file(&cache_path).unwrap();
    let mut patched = fs::read(&binary).unwrap();
    let offset = find_bytes(&patched, PB_TEST_KEY).expect("embedded key");
    patched[offset..offset + 32].copy_from_slice(PB_WRONG_KEY);
    rewrite_preserving_mtime(&binary, &patched);
    write_pb(
        &fixture,
        &encrypted_sample_pb(fixture.now_ms - 1000, PB_WRONG_KEY),
    );
    let captured = render_pb_with_binary(&fixture, &binary, &fixture.input("Gemini Fixture"));
    assert_simple_pb_metrics(&captured);
    let key_cache = key_cache_value(&fixture.home).expect("key cache");
    assert_eq!(key_cache["key_hex"], json!(hex_text(PB_WRONG_KEY)));
}

#[test]
fn pb_cache_hit_invalidation_and_collision_guard() {
    let fixture = Fixture::new();
    let (binary, first_pb, captured) = render_valid_encrypted_pb(&fixture, Container::Macho);
    assert_simple_pb_metrics(&captured);

    // A warm hit ignores corrupt file bytes when the fingerprint still matches.
    let length = fs::metadata(&first_pb).unwrap().len() as usize;
    rewrite_preserving_mtime(&first_pb, &vec![0; length]);
    let captured = render_pb_with_binary(&fixture, &binary, &fixture.input("Gemini Fixture"));
    assert_simple_pb_metrics(&captured);

    // A newer .pb invalidates the cache and re-decodes.
    let replacement = {
        let metadata = encode_step(fixture.now_ms - 1000, 500, 0, 250, false);
        let step = encode_pb_step(15, 3, &[&metadata], &[]);
        encode_trajectory(&[&step], &[])
    };
    write_pb(&fixture, &encrypt_pb(PB_TEST_KEY, &replacement));
    set_file_modified_ms(&pb_path(&fixture), fixture.now_ms + 5_000);
    let captured = render_pb_with_binary(&fixture, &binary, &fixture.input("Gemini Fixture"));
    assert_eq!(captured["output_style"]["name"], "750 used");
    assert_eq!(captured["prompt_cache"]["requests"], 1);
    assert_eq!(captured["cost"]["total_api_duration_ms"], 3250);

    // "fixture-!session" shares the safe session key with "fixture-session".
    let mut other = fixture.input("Gemini Fixture");
    other["session_id"] = json!("fixture-!session");
    let other_pb = fixture.conversations.join("fixture-!session.pb");
    let other_plain = {
        let metadata = encode_step(fixture.now_ms - 1000, 5_000, 0, 500, false);
        let step = encode_pb_step(15, 3, &[&metadata], &[]);
        encode_trajectory(&[&step], &[])
    };
    fs::write(&other_pb, encrypt_pb(PB_TEST_KEY, &other_plain)).unwrap();
    set_file_modified_ms(&other_pb, fixture.now_ms + 10_000);
    let captured = render_pb_with_binary(&fixture, &binary, &other);
    assert_eq!(captured["output_style"]["name"], "5.5k used");
    let shared = user_cache_files(&fixture.home, Some("pb"), Some("fixture-session.json"));
    assert_eq!(shared.len(), 1);
    assert_eq!(
        read_json(&shared[0])["path"],
        json!(other_pb.to_string_lossy())
    );

    // The first session must reject the other session's cache path.
    let captured = render_pb_with_binary(&fixture, &binary, &fixture.input("Gemini Fixture"));
    assert_eq!(captured["output_style"]["name"], "750 used");
    assert_eq!(
        read_json(&shared[0])["path"],
        json!(first_pb.to_string_lossy())
    );
}

#[test]
fn pb_cache_malformed_upgrade_and_live_refold() {
    let fixture = Fixture::new();
    let binary = write_fixture_binary(&fixture, Container::Macho);
    write_pb(
        &fixture,
        &encrypted_sample_pb(fixture.now_ms - 1000, PB_TEST_KEY),
    );
    let captured = render_pb_with_binary(&fixture, &binary, &fixture.input("Gemini Fixture"));
    assert_simple_pb_metrics(&captured);
    let cache_path = user_cache_files(&fixture.home, Some("pb"), Some("fixture-session.json"))
        .pop()
        .expect("pb cache");
    for corruption in ["version", "steps", "usage", "breakdown", "fingerprint"] {
        let mut malformed = read_json(&cache_path);
        match corruption {
            "version" => malformed["v"] = json!(99),
            "steps" => malformed["steps"] = json!("invalid"),
            "usage" => malformed["steps"][0][2] = json!([1, 2]),
            "breakdown" => malformed["breakdown"] = json!([1, 2]),
            _ => malformed["fp"] = json!([0, 0, 0, 0, 0]),
        }
        fs::write(&cache_path, malformed.to_string()).unwrap();
        let captured = render_pb_with_binary(&fixture, &binary, &fixture.input("Gemini Fixture"));
        assert_simple_pb_metrics(&captured);
        assert_eq!(read_json(&cache_path)["v"], 2, "{corruption}");
    }

    // A cache written without a bridge still serves a later breakdown request.
    let fixture = Fixture::new();
    fs::remove_dir_all(&fixture.ccline).unwrap();
    let (binary, _pb_path, captured) = render_valid_encrypted_pb(&fixture, Container::Macho);
    assert_simple_pb_metrics(&captured);
    assert!(!fixture.ccline.join("bridge").exists());
    remove_key_caches(&fixture.home);
    fs::remove_file(&binary).unwrap();
    fs::create_dir_all(&fixture.ccline).unwrap();
    let captured = render_pb_with_binary(&fixture, &binary, &fixture.input("Gemini Fixture"));
    assert_simple_pb_metrics(&captured);
    let bridge = read_json(fixture.ccline.join("bridge/fixture-session.json"));
    assert_eq!(bridge["context"]["used"], 150_000);
    assert_eq!(bridge["context"]["threshold"], 512_000);

    // Cached steps refold with the current clock instead of frozen metrics.
    let fixture = Fixture::new();
    let (binary, _pb_path, captured) = render_valid_encrypted_pb(&fixture, Container::Macho);
    assert_simple_pb_metrics(&captured);
    let cache_path = user_cache_files(&fixture.home, Some("pb"), Some("fixture-session.json"))
        .pop()
        .expect("pb cache");
    let mut aging = read_json(&cache_path);
    let now = fixture.now_ms;
    aging["steps"] = json!([
        [
            0,
            [now - 321_250, now - 320_000, now - 320_000],
            [1_200_000, 100, 1_200_000, 0, 0]
        ],
        [
            0,
            [now - 301_250, now - 300_000, now - 300_000],
            [1_200_000, 100, 0, 0, 0]
        ],
    ]);
    aging["breakdown"] = Value::Null;
    fs::write(&cache_path, aging.to_string()).unwrap();
    remove_key_caches(&fixture.home);
    fs::remove_file(&binary).unwrap();
    let captured = render_pb_with_binary(&fixture, &binary, &fixture.input("Gemini Fixture"));
    let cause = captured["prompt_cache"]["last_miss_cause"]["causes"][0]
        .as_str()
        .unwrap();
    assert!(cause.contains("5m ago missed 1.2M"), "{cause}");
}

#[test]
fn pb_dual_format_selection_and_no_sibling_fallback() {
    let fixture = Fixture::new();
    let sample = sample_pb_plaintext(fixture.now_ms - 1000);
    let captured = render_dual_format(&fixture, false, false, Some(&sample), (None, None, None));
    assert_simple_pb_metrics(&captured);

    let fixture = Fixture::new();
    let captured = render_dual_format(&fixture, false, true, None, (None, None, None));
    assert_db_metrics(&captured);

    let fixture = Fixture::new();
    let now = fixture.now_ms;
    let sample = sample_pb_plaintext(now - 1000);
    let captured = render_dual_format(
        &fixture,
        true,
        true,
        Some(&sample),
        (Some(now - 50_000), Some(now - 40_000), Some(now)),
    );
    assert_simple_pb_metrics(&captured);

    let fixture = Fixture::new();
    let now = fixture.now_ms;
    let sample = sample_pb_plaintext(now - 1000);
    let captured = render_dual_format(
        &fixture,
        true,
        true,
        Some(&sample),
        (Some(now - 50_000), Some(now + 10_000), Some(now)),
    );
    assert_db_metrics(&captured);

    let fixture = Fixture::new();
    let now = fixture.now_ms;
    let sample = sample_pb_plaintext(now - 1000);
    let captured = render_dual_format(
        &fixture,
        false,
        true,
        Some(&sample),
        (Some(now + 5_000), None, Some(now)),
    );
    assert_db_metrics(&captured);

    let fixture = Fixture::new();
    let now = fixture.now_ms;
    let sample = sample_pb_plaintext(now - 1000);
    let captured = render_dual_format(
        &fixture,
        false,
        true,
        Some(&sample),
        (Some(now - 10_000), None, Some(now - 10_000)),
    );
    assert_db_metrics(&captured);

    let fixture = Fixture::new();
    let now = fixture.now_ms;
    let captured = render_dual_format(
        &fixture,
        false,
        true,
        Some(b"not a protobuf payload"),
        (Some(now - 50_000), None, Some(now)),
    );
    assert_no_pb_metrics(&captured);

    let fixture = Fixture::new();
    let now = fixture.now_ms;
    let bridge = fixture.ccline.join("bridge/fixture-session.json");
    fs::create_dir_all(bridge.parent().unwrap()).unwrap();
    fs::write(&bridge, "{\"stale\":true}").unwrap();
    let db_path = fixture.conversations.join("fixture-session.db");
    fs::write(&db_path, b"not a sqlite database").unwrap();
    set_file_modified_ms(&db_path, now);
    write_pb(&fixture, &sample_pb_plaintext(now - 1000));
    set_file_modified_ms(&pb_path(&fixture), now - 50_000);
    let captured = fixture.render_json(&fixture.input("Gemini Fixture"));
    assert_no_pb_metrics(&captured);
    assert!(!bridge.exists());
}

fn assert_plaintext_rejected(bytes: &[u8]) {
    let fixture = Fixture::new();
    write_pb(&fixture, bytes);
    let captured = fixture.render_json(&fixture.input("Gemini Fixture"));
    assert_no_pb_metrics(&captured);
    assert!(user_cache_files(&fixture.home, Some("pb"), Some("fixture-session.json")).is_empty());
}

#[test]
fn pb_rejects_malformed_plaintext_and_wrong_key() {
    let truncated_varint = vec![0x0a];
    assert_plaintext_rejected(&truncated_varint);

    let mut out_of_bounds = Vec::new();
    proto_bytes(&mut out_of_bounds, 1, b"a");
    out_of_bounds[1] = 5;
    assert_plaintext_rejected(&out_of_bounds);

    let mut trailing = sample_pb_plaintext(0);
    trailing.push(0);
    assert_plaintext_rejected(&trailing);

    let mut wrong_wire = Vec::new();
    proto_varint(&mut wrong_wire, 1, 1);
    assert_plaintext_rejected(&wrong_wire);

    let mut control_identifier = Vec::new();
    proto_bytes(&mut control_identifier, 1, &[0x01]);
    assert_plaintext_rejected(&control_identifier);

    let mut long_identifier = Vec::new();
    proto_bytes(&mut long_identifier, 1, &vec![b'a'; 257]);
    assert_plaintext_rejected(&long_identifier);

    let mut control_cascade = Vec::new();
    proto_bytes(&mut control_cascade, 6, &[0x7f]);
    assert_plaintext_rejected(&control_cascade);

    let mut unknown_only = Vec::new();
    proto_varint(&mut unknown_only, 99, 1);
    assert_plaintext_rejected(&unknown_only);

    let fixture = Fixture::new();
    let binary = write_fixture_binary(&fixture, Container::Macho);
    write_pb(
        &fixture,
        &encrypted_sample_pb(fixture.now_ms - 1000, PB_WRONG_KEY),
    );
    let captured = render_pb_with_binary(&fixture, &binary, &fixture.input("Gemini Fixture"));
    assert_no_pb_metrics(&captured);
    assert!(user_cache_files(&fixture.home, Some("pb"), Some("fixture-session.json")).is_empty());

    let fixture = Fixture::new();
    let mut short = Vec::new();
    proto_bytes(&mut short, 1, b"x");
    assert!(short.len() < 28);
    write_pb(&fixture, &short);
    let captured = fixture.render_json(&fixture.input("Gemini Fixture"));
    assert!(captured.get("prompt_cache").is_none());
    assert!(captured["cost"].get("total_api_duration_ms").is_none());
    let cache = pb_cache_value(&fixture.home, "fixture-session.json")
        .expect("short plaintext pb should be cached");
    assert_eq!(cache["steps"], json!([]));
}

#[test]
fn pb_decrypts_independent_aes_gcm_vector() {
    let fixture = Fixture::new();
    let binary = write_fixture_binary(&fixture, Container::Macho);
    let vector = concat!(
        "a1a2a3a4a5a6a7a8a9aaabac57bdca4fd8219a46bed8307339ed9a6b34a23689",
        "69666b25cb659a01252bfe129ce13cbbaf3217cbc17cdf6ccd4d67b183395b45",
        "8daecfec29f671bdc8a63c8cbd24920e49ab94f4b0ce52463d664c8039d8c678",
        "bc7b6d7f03da825337f1a5fa11c55ef204f1575daef90e3b71be6acc64d6a0c9",
        "8c41f839d51614c7f6944af4c78b53d2bc91c06d6409545205c2dbb7c59343a0",
        "887d8b5a8696a5a2d5b46ae0185706f4f9c170fc5fea5ee24f0e92435887766e",
        "42d059c0e2ec36ee4f9d77df1d77d2a426f3b1d2c76e4968401c805098966c0a",
        "5fbd239502d9679706142b9e34883eac3eedbd85b8d8f303ef5f9693b3ea27a5",
        "7547a506f36f472d2be5682b412e21315c228e8ebe8b8ae01a5051a85866d7f7",
        "20ff0093fae3024912f52bef5b75c3f41bb1dec22d38def526e4bc09ddc198a3",
        "c71a874244bfa441ac8708a2b414dbb368848f8799a0327641daf7526b93b121",
        "2d9eee3d57815b215666b7b7ca3d4065acaa32dcc1b8a46a3fe0aea92db3f4da",
        "930df00481a696ff9fb35b9060242e9e3f486e01738c4f2898f2f092fa130b2f",
        "26684d987d5dc0793126c0ecf70b6670b84b8c3837f8193d33d29aacab522c25",
        "69966c4f2d55267746399f17d95852f8f2179b4136e0ba899b0008ad80bc46d0",
        "60d0b91f08595d74b2ae6f531c61fb7ed68c3cf743a05f5f513917e2177b3dde",
        "362c4f06f5410d7683fc308dff27bab3646e9c16004ce49c330e0936f5d47493",
        "61375f944bb23e000fa5b51fad0e8a61425f58e1bd1641821121a3182b559207",
        "7ec23304ea22dfca9bd9936d1e802389552cdae373f15c2538411af3e326a7be",
        "2edfa7093cb34981e91f847c9225ba782754176429e4fedc2d0ebd7e05a859c7",
        "afcc6de01ec90eb4f5ee3c65f4020fd59b2be248e8ae50052291ebff06f50880",
        "b26947fa854a91f63610cc5b60d528a7a5f50ab08f79ae650a18e9524ffe356e",
        "ea101bddff8224cd28c5c7297445f7bcbf6892948b3c5059dc86d82947f0db40",
        "2d1b857630b731bf28e4df2fbd35f7eb359da83031987d5094ff3966546771da",
        "eed187487b3f15479de9f7b5965901acf9d840cd1a11daedd9892194c14b11a5",
        "5fa4d1b86aac32a651ccc4e4186de8d6311c05903cb4ff0cf8dfe29c58881a94",
        "d3757adc8f9de7cece60ea0a9a3911f167d2dcf6fb28543a4771c510de6c110b",
        "b66ee8ac10f6cc0e5688858d2ed41532f7ef00c67a63eae66626dc8d4af548a4",
        "851ba08cd4e23ac3b8178aaeeb061b8d02821567aa070124ef8500a001d9012d",
        "0a98a69229d3ede0181564d038b0b8c753526f7fd87b5b2349097a1053f04454",
        "5259c004d92a549c624ab06a887e23d0eebfa396b4514367f4a1d25a969883e3",
        "63a4ba336a7c0ff55fbbfa3c56804b85670064f42d38ae8995c30eda7fc44e23",
        "db160421c044b62d2429b60d0a9891264848ad212b79d906f52824e02c81f659",
        "bff3b27ad0993d06f311",
    );
    write_pb(&fixture, &hex_bytes(vector));
    let captured = render_pb_with_binary(&fixture, &binary, &fixture.input("Gemini Fixture"));
    assert_simple_pb_metrics(&captured);
}

#[test]
fn pb_and_sqlite_metrics_parity() {
    let pb_fixture = Fixture::new();
    let db_fixture = Fixture::new();
    let now = pb_fixture.now_ms;
    let payload = vec![0x5a; 2_097_153];
    let normal = encode_step(now - 10_000, 1_000, 9_000, 100, false);
    let split_timestamps =
        encode_timestamps(&[(1, now - 8_250), (6, now - 7_000), (7, now - 5_000)]);
    let mut split_usage = Vec::new();
    proto_bytes(&mut split_usage, 9, &encode_usage(2_000, 0, 300, false));
    let mut merged = split_timestamps.clone();
    merged.extend_from_slice(&split_usage);
    let oversized = vec![0u8; 1_048_577];
    let mut partial = encode_timestamps(&[(1, now - 3_000)]);
    partial.extend_from_slice(&encode_retry_usage(500, 0, 0));
    let done_last = encode_step(now - 1_000, 100, 0, 900, false);
    let tool_metadata = encode_tool_step(now - 500, "run_shell");
    let nested = {
        let mut metadata = Vec::new();
        proto_bytes(&mut metadata, 9, &encode_usage(50_000_000, 0, 0, false));
        let step = encode_pb_step(15, 3, &[&metadata], &[]);
        encode_trajectory(&[&step], &[])
    };
    let steps = [
        encode_pb_step(15, 3, &[&normal], &[(19, payload.as_slice())]),
        encode_pb_step(15, 3, &[&split_timestamps, &split_usage], &[]),
        encode_pb_step(15, 3, &[], &[]),
        encode_pb_step(15, 3, &[&oversized], &[]),
        encode_pb_step(15, 5, &[&partial], &[]),
        encode_pb_step(23, 3, &[], &[]),
        encode_pb_step(15, 3, &[&done_last], &[(6, nested.as_slice())]),
        encode_pb_step(132, 2, &[&tool_metadata], &[]),
    ];
    let step_refs: Vec<&[u8]> = steps.iter().map(Vec::as_slice).collect();
    let first_generator = encode_gen_metadata(999_999, 512_000, &[(Some(7), 999_999)], 0);
    let last_generator = encode_gen_metadata(150_000, 512_000, &[(Some(7), 150_000)], 0);
    let plaintext = encode_trajectory(&step_refs, &[&first_generator, &last_generator]);
    write_pb(&pb_fixture, &encrypt_pb(PB_TEST_KEY, &plaintext));
    let pb_binary = write_fixture_binary(&pb_fixture, Container::Macho);
    let pb_captured =
        render_pb_with_binary(&pb_fixture, &pb_binary, &pb_fixture.input("Gemini Fixture"));

    let conn = db_fixture.database(false);
    insert_step(&conn, 1, 15, 3, &normal);
    insert_step(&conn, 2, 15, 3, &merged);
    conn.execute("INSERT INTO steps VALUES (3, 15, 3, NULL)", [])
        .unwrap();
    insert_step(&conn, 4, 15, 3, &oversized);
    insert_step(&conn, 5, 15, 5, &partial);
    conn.execute("INSERT INTO steps VALUES (6, 23, 3, NULL)", [])
        .unwrap();
    insert_step(&conn, 7, 15, 3, &done_last);
    insert_step(&conn, 8, 132, 2, &tool_metadata);
    add_gen_metadata(&conn, 1, &last_generator);
    drop(conn);
    let db_captured = db_fixture.render_json(&db_fixture.input("Gemini Fixture"));

    for key in ["prompt_cache", "cost", "output_style"] {
        assert_eq!(pb_captured[key], db_captured[key], "{key}");
    }
    assert_eq!(
        pb_captured["context_window"]["current_usage"],
        db_captured["context_window"]["current_usage"]
    );
    let pb_bridge = read_json(pb_fixture.ccline.join("bridge/fixture-session.json"));
    let db_bridge = read_json(db_fixture.ccline.join("bridge/fixture-session.json"));
    assert_eq!(pb_bridge["context"], db_bridge["context"]);
    assert_eq!(pb_bridge["turn"], db_bridge["turn"]);
    assert_eq!(pb_bridge["tools"], db_bridge["tools"]);
    assert_eq!(
        pb_bridge["tools"],
        json!([{"name": "run_shell", "since": now - 500}])
    );

    remove_key_caches(&pb_fixture.home);
    fs::remove_file(&pb_binary).unwrap();
    render_pb_with_binary(&pb_fixture, &pb_binary, &pb_fixture.input("Gemini Fixture"));
    let cached_bridge = read_json(pb_fixture.ccline.join("bridge/fixture-session.json"));
    assert_eq!(cached_bridge["tools"], pb_bridge["tools"]);
}

#[test]
fn pb_permanent_failures_delete_existing_bridge() {
    for (name, bytes) in [
        ("tampered-j0", empty_encrypted_pb(PB_TEST_KEY, false)),
        ("corrupt-ciphertext", encrypt_pb(PB_TEST_KEY, b"garbage")),
    ] {
        let fixture = Fixture::new();
        let bridge = fixture.ccline.join("bridge/fixture-session.json");
        fs::create_dir_all(bridge.parent().unwrap()).unwrap();
        fs::write(&bridge, "{\"stale\":true}").unwrap();
        let binary = write_fixture_binary(&fixture, Container::Macho);
        write_pb(&fixture, &bytes);
        let captured = render_pb_with_binary(&fixture, &binary, &fixture.input("Gemini Fixture"));
        assert_no_pb_metrics(&captured);
        assert!(!bridge.exists(), "{name}");
    }

    let fixture = Fixture::new();
    let bridge = fixture.ccline.join("bridge/fixture-session.json");
    fs::create_dir_all(bridge.parent().unwrap()).unwrap();
    fs::write(&bridge, "{\"stale\":true}").unwrap();
    fs::create_dir(pb_path(&fixture)).unwrap();
    let captured = fixture.render_json(&fixture.input("Gemini Fixture"));
    assert_no_pb_metrics(&captured);
    assert!(!bridge.exists());
}

#[test]
fn pb_elf_rela_alignment_after_one_mib() {
    let fixture = Fixture::new();
    let binary = write_fixture_binary_with(
        &fixture,
        Container::Elf,
        Corruptions {
            large_rela: true,
            ..Corruptions::default()
        },
    );
    write_pb(
        &fixture,
        &encrypted_sample_pb(fixture.now_ms - 1000, PB_TEST_KEY),
    );
    let captured = render_pb_with_binary(&fixture, &binary, &fixture.input("Gemini Fixture"));
    assert_simple_pb_metrics(&captured);
}

#[test]
#[cfg(unix)]
fn pb_plaintext_fallback_survives_unreadable_agy_bin() {
    if !can_test_permissions() {
        eprintln!("skipping: cannot test permissions as root");
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    let blocked = fixture.home.join("blocked");
    fs::create_dir(&blocked).unwrap();
    let binary = blocked.join("agy");
    fs::write(&binary, b"not a binary").unwrap();
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o000)).unwrap();
    write_pb(&fixture, &sample_pb_plaintext(fixture.now_ms - 1000));
    let mut command = fixture.command(&[]);
    command.env("AGY_BIN", &binary);
    let output = run_command(command, &fixture.input("Gemini Fixture"));
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(output.status.success(), "{output:?}");
    let captured = read_json(fixture.capture_path());
    assert_simple_pb_metrics(&captured);
}

#[test]
fn subagent_roles_truncate_and_bridge_agents_track_active_entries() {
    let fixture = Fixture::new();
    let short_role = "x".repeat(256);
    let oversized = format!("first line\n{}", "y".repeat(300));
    let whitespace = format!(" \n\t \r\n {}", " ".repeat(600_000));
    let cjk_line = "中".repeat(200_000);
    let huge = format!("{cjk_line}\n{}", "尾".repeat(200_000));
    let mut input = fixture.input("Gemini Fixture");
    input["cycle_mode"] = json!("deep");
    input["subagents"] = json!([
        {"name": "scout", "status": "running", "role": short_role, "model": "m1"},
        {"name": "done-agent", "status": "completed", "role": oversized, "model": "m2"},
        {"name": "blank", "status": "running", "role": whitespace},
        {"name": "writer", "status": "waiting", "role": huge},
        {"name": "", "status": "running", "role": "no name"},
    ]);
    assert!(serde_json::to_vec(&input["subagents"]).unwrap().len() > 1_100_000);
    let captured = fixture.render_json(&input);
    assert_eq!(captured["cycle_mode"], "deep");
    let subagents = captured["subagents"].as_array().unwrap();
    assert_eq!(subagents.len(), 5);
    assert_eq!(subagents[0]["role"], json!(short_role));
    assert_eq!(subagents[0]["model"], "m1");
    assert_eq!(subagents[1]["name"], "done-agent");
    assert_eq!(subagents[1]["status"], "completed");
    assert_eq!(subagents[1]["model"], "m2");
    assert_eq!(subagents[1]["role"], "first line");
    assert!(subagents[2].get("role").is_none());
    assert_eq!(subagents[3]["role"], json!("中".repeat(85)));
    assert_eq!(subagents[4]["role"], "no name");
    assert!(serde_json::to_vec(&subagents).unwrap().len() < 10_240);

    let bridge = read_json(fixture.ccline.join("bridge/fixture-session.json"));
    assert_eq!(
        bridge["agents"],
        json!([
            {"id": "agy-subagent-0", "type": "scout", "status": "running", "description": short_role},
            {"id": "agy-subagent-2", "type": "blank", "status": "running"},
            {"id": "agy-subagent-3", "type": "writer", "status": "waiting", "description": "中".repeat(85)},
        ])
    );
    let updated_at = bridge["updated_at"].clone();
    std::thread::sleep(Duration::from_millis(5));
    fixture.render_json(&input);
    let again = read_json(fixture.ccline.join("bridge/fixture-session.json"));
    assert_eq!(again["updated_at"], updated_at);

    let fixture = Fixture::new();
    let mut input = fixture.input("Gemini Fixture");
    input.as_object_mut().unwrap().remove("context_window");
    input["subagents"] = json!([{"name": "scout", "status": "running"}]);
    let captured = fixture.render_json(&input);
    assert!(captured.get("context_window").is_none());
    let bridge = read_json(fixture.ccline.join("bridge/fixture-session.json"));
    assert_eq!(
        bridge["agents"],
        json!([{"id": "agy-subagent-0", "type": "scout", "status": "running"}])
    );
    assert!(bridge.get("context").is_none());
    assert!(bridge.get("tools").is_none());
    assert!(bridge.get("turn").is_none());
}

#[test]
fn agy_1_5_30_context_ceiling_alignment_and_mid_session_overrides() {
    let fixture = Fixture::new();
    let conn = fixture.database(false);
    add_gen_metadata(
        &conn,
        1,
        &encode_gen_metadata(151_429, 512_000, &[(Some(7), 151_429)], 0),
    );
    drop(conn);

    let mut modern = fixture.input("Gemini Fixture");
    modern["version"] = json!("1.5.31");
    modern["context_window"] = json!({
        "context_window_size": 1_048_576,
        "total_input_tokens": 151_429,
        "used_percentage": 29.5759765625,
        "remaining_percentage": 85.5586051940918,
    });
    let captured = fixture.render_json(&modern);
    assert_eq!(captured["version"], json!("2.1.336"));
    assert_eq!(captured["context_window"]["total_input_tokens"], 151_429);
    assert_eq!(captured["context_window"]["context_window_size"], 512_000);
    assert_eq!(
        captured["context_window"]["used_percentage"],
        json!(29.5759765625)
    );
    assert_eq!(
        captured["context_window"]["remaining_percentage"],
        json!(70.4240234375)
    );
    assert_eq!(captured["exceeds_200k_tokens"], json!(false));
    let bridge = read_json(fixture.ccline.join("bridge/fixture-session.json"));
    assert_eq!(bridge["context"]["window"], 512_000);
    assert_eq!(bridge["context"]["threshold"], 512_000);
    assert_eq!(bridge["context"]["used"], 151_429);

    let mut semver_base = modern.clone();
    semver_base["session_id"] = json!("semver-session");
    semver_base["context_window"] = json!({
        "context_window_size": 1_048_576,
        "total_input_tokens": 64_000,
        "used_percentage": 25.0,
    });
    for modern_version in ["1.5.30", "1.5.31", "1.5.30-rc.1", "2.1.258"] {
        let mut tagged = semver_base.clone();
        tagged["version"] = json!(modern_version);
        let captured = fixture.render_json(&tagged);
        assert_eq!(captured["context_window"]["total_input_tokens"], 64_000);
        assert_eq!(captured["context_window"]["context_window_size"], 256_000);
    }

    for legacy_version in [Some(json!("1.5.14")), Some(json!("1.5.29")), None] {
        let mut legacy = semver_base.clone();
        match legacy_version {
            Some(version) => {
                legacy["version"] = version;
            }
            None => {
                legacy.as_object_mut().unwrap().remove("version");
            }
        }
        let captured = fixture.render_json(&legacy);
        assert_eq!(captured["context_window"]["total_input_tokens"], 262_144);
        assert_eq!(captured["context_window"]["context_window_size"], 1_048_576);
        assert_eq!(captured["context_window"]["used_percentage"], json!(25.0));
        assert_eq!(
            captured["context_window"]["remaining_percentage"],
            json!(75.0)
        );
    }

    let conn = Connection::open(fixture.conversations.join("fixture-session.db")).unwrap();
    add_gen_metadata(
        &conn,
        2,
        &encode_gen_metadata(80_000, 512_000, &[(Some(7), 80_000)], 0),
    );
    drop(conn);
    let mut legacy_unscaled = fixture.input("Gemini Fixture");
    legacy_unscaled["version"] = json!("1.5.29");
    legacy_unscaled["context_window"] = json!({
        "context_window_size": 1_048_576,
        "total_input_tokens": 80_000,
    });
    let captured = fixture.render_json(&legacy_unscaled);
    assert_eq!(captured["context_window"]["total_input_tokens"], 80_000);
    assert_eq!(captured["context_window"]["context_window_size"], 512_000);
    assert_eq!(captured["context_window"]["used_percentage"], json!(15.625));
    assert_eq!(
        captured["context_window"]["remaining_percentage"],
        json!(84.375)
    );

    // Sub-capacity integer overrides supersede max_context_tokens without snapping.
    for (idx, tokens, expected_limit, expected_free) in [
        (3i64, 64_000u64, 256_000u64, 192_000u64),
        (4i64, 128_100u64, 512_400u64, 384_300u64),
    ] {
        let conn = Connection::open(fixture.conversations.join("fixture-session.db")).unwrap();
        add_gen_metadata(
            &conn,
            idx,
            &encode_gen_metadata(tokens, 512_000, &[(Some(7), tokens)], 0),
        );
        drop(conn);
        let mut override_sub = modern.clone();
        override_sub["context_window"] = json!({
            "context_window_size": 1_048_576,
            "total_input_tokens": tokens,
            "used_percentage": 25.0,
        });
        let captured = fixture.render_json(&override_sub);
        assert_eq!(captured["context_window"]["total_input_tokens"], tokens);
        assert_eq!(
            captured["context_window"]["context_window_size"],
            expected_limit
        );
        assert_eq!(captured["context_window"]["used_percentage"], json!(25.0));
        assert_eq!(
            captured["context_window"]["remaining_percentage"],
            json!(75.0)
        );
        let bridge = read_json(fixture.ccline.join("bridge/fixture-session.json"));
        assert_eq!(bridge["context"]["window"], expected_limit);
        assert_eq!(bridge["context"]["threshold"], expected_limit);
        assert_eq!(bridge["context"]["used"], tokens);
        assert_eq!(
            bridge["context"]["categories"],
            json!([
                {"name": "Messages", "kind": "used", "tokens": tokens},
                {"name": "Free space", "kind": "free", "tokens": expected_free},
            ])
        );
    }

    // A full-window 1,048,576 override omits the threshold from bridge.context.
    let conn = Connection::open(fixture.conversations.join("fixture-session.db")).unwrap();
    add_gen_metadata(
        &conn,
        5,
        &encode_gen_metadata(262_144, 512_000, &[(Some(7), 262_144)], 0),
    );
    drop(conn);
    let mut override_full = modern.clone();
    override_full["context_window"] = json!({
        "context_window_size": 1_048_576,
        "total_input_tokens": 262_144,
        "used_percentage": 25.0,
    });
    let captured = fixture.render_json(&override_full);
    assert_eq!(captured["context_window"]["total_input_tokens"], 262_144);
    assert_eq!(captured["context_window"]["context_window_size"], 1_048_576);
    assert_eq!(captured["context_window"]["used_percentage"], json!(25.0));
    assert_eq!(
        captured["context_window"]["remaining_percentage"],
        json!(75.0)
    );
    assert_eq!(captured["exceeds_200k_tokens"], json!(true));
    let bridge = read_json(fixture.ccline.join("bridge/fixture-session.json"));
    assert_eq!(bridge["context"]["window"], 1_048_576);
    assert!(bridge["context"].get("threshold").is_none());
    assert_eq!(bridge["context"]["used"], 262_144);
    assert_eq!(
        bridge["context"]["categories"],
        json!([
            {"name": "Messages", "kind": "used", "tokens": 262_144},
            {"name": "Free space", "kind": "free", "tokens": 786_432},
        ])
    );

    // The wrapper clamps modern percentages above 100% to 100.0 and 0.0.
    let conn = Connection::open(fixture.conversations.join("fixture-session.db")).unwrap();
    add_gen_metadata(
        &conn,
        6,
        &encode_gen_metadata(1_310_720, 512_000, &[(Some(7), 1_310_720)], 0),
    );
    drop(conn);
    let mut full_over_100 = modern.clone();
    full_over_100["context_window"] = json!({
        "context_window_size": 1_048_576,
        "total_input_tokens": 1_310_720,
        "used_percentage": 125.0,
        "remaining_percentage": -25.0,
    });
    let captured = fixture.render_json(&full_over_100);
    assert_eq!(captured["context_window"]["total_input_tokens"], 1_310_720);
    assert_eq!(captured["context_window"]["context_window_size"], 1_048_576);
    assert_eq!(captured["context_window"]["used_percentage"], json!(100.0));
    assert_eq!(
        captured["context_window"]["remaining_percentage"],
        json!(0.0)
    );
    let bridge = read_json(fixture.ccline.join("bridge/fixture-session.json"));
    assert_eq!(bridge["context"]["window"], 1_048_576);
    assert!(bridge["context"].get("threshold").is_none());
    assert_eq!(bridge["context"]["used"], 1_310_720);
    assert_eq!(
        bridge["context"]["categories"],
        json!([{"name": "Messages", "kind": "used", "tokens": 1_310_720}])
    );

    // At 0%, the wrapper keeps zero tokens and omits current_usage.
    let turn0_fixture = Fixture::new();
    let conn = turn0_fixture.database(false);
    add_gen_metadata(&conn, 1, &encode_gen_metadata(0, 512_000, &[], 0));
    drop(conn);
    let mut turn0 = turn0_fixture.input("Gemini Fixture");
    turn0["version"] = json!("1.5.31");
    turn0["context_window"] = json!({
        "context_window_size": 1_048_576,
        "total_input_tokens": 0,
        "used_percentage": 0.0,
    });
    let captured = turn0_fixture.render_json(&turn0);
    assert_eq!(captured["context_window"]["total_input_tokens"], 0);
    assert_eq!(captured["context_window"]["context_window_size"], 512_000);
    assert_eq!(captured["context_window"]["used_percentage"], json!(0.0));
    assert_eq!(
        captured["context_window"]["remaining_percentage"],
        json!(100.0)
    );
    assert!(captured["context_window"].get("current_usage").is_none());

    let conn = Connection::open(turn0_fixture.conversations.join("fixture-session.db")).unwrap();
    add_gen_metadata(
        &conn,
        2,
        &encode_gen_metadata(563_200, 512_000, &[(Some(7), 563_200)], 0),
    );
    drop(conn);
    let mut over_limit = turn0_fixture.input("Gemini Fixture");
    over_limit["version"] = json!("1.5.31");
    over_limit["context_window"] = json!({
        "context_window_size": 1_048_576,
        "total_input_tokens": 563_200,
        "used_percentage": 110.0,
    });
    let captured = turn0_fixture.render_json(&over_limit);
    assert_eq!(captured["context_window"]["total_input_tokens"], 563_200);
    assert_eq!(captured["context_window"]["context_window_size"], 512_000);
    assert_eq!(captured["context_window"]["used_percentage"], json!(100.0));
    assert_eq!(
        captured["context_window"]["remaining_percentage"],
        json!(0.0)
    );

    // Four-field current_usage supplies context tokens without writing total_input_tokens.
    let windowless_fixture = Fixture::new();
    let mut windowless_usage = windowless_fixture.input("Gemini Fixture");
    windowless_usage["version"] = json!("1.5.31");
    windowless_usage["context_window"] = json!({
        "current_usage": {
            "input_tokens": 60,
            "output_tokens": 20,
            "cache_creation_input_tokens": 0,
            "cache_read_input_tokens": 40,
        }
    });
    let captured = windowless_fixture.render_json(&windowless_usage);
    assert!(captured["context_window"]
        .get("context_window_size")
        .is_none());
    assert!(captured["context_window"]
        .get("total_input_tokens")
        .is_none());
    let bridge = read_json(
        windowless_fixture
            .ccline
            .join("bridge/fixture-session.json"),
    );
    assert_eq!(bridge["context"]["used"], 100);
    assert!(bridge["context"].get("window").is_none());
    assert!(bridge["context"].get("threshold").is_none());

    let exceeds_fixture = Fixture::new();
    for (out_tok, expected) in [(1u64, false), (2u64, true)] {
        let mut turn_usage = exceeds_fixture.input("Gemini Fixture");
        turn_usage["version"] = json!("1.5.31");
        turn_usage["context_window"] = json!({
            "context_window_size": 1_048_576,
            "total_input_tokens": 199_999,
            "used_percentage": 25.0,
            "current_usage": {
                "input_tokens": 199_999,
                "output_tokens": out_tok,
                "cache_creation_input_tokens": 0,
                "cache_read_input_tokens": 0,
            },
        });
        let captured = exceeds_fixture.render_json(&turn_usage);
        assert_eq!(captured["exceeds_200k_tokens"], json!(expected));
    }

    // A payload without token counts keeps the limit or raw capacity and adds no zero fields.
    let empty_fixture = Fixture::new();
    let mut missing_sources = empty_fixture.input("Gemini Fixture");
    missing_sources["version"] = json!("1.5.31");
    missing_sources["context_window"] = json!({"context_window_size": 1_048_576});
    let captured = empty_fixture.render_json(&missing_sources);
    assert_eq!(
        captured["context_window"],
        json!({"context_window_size": 1_048_576})
    );
    assert!(captured.get("exceeds_200k_tokens").is_none());
    assert!(captured.get("output_style").is_none());
    assert!(!empty_fixture
        .ccline
        .join("bridge/fixture-session.json")
        .exists());

    let conn = empty_fixture.database(false);
    add_gen_metadata(&conn, 1, &encode_gen_metadata(0, 512_000, &[], 0));
    drop(conn);
    let captured = empty_fixture.render_json(&missing_sources);
    assert_eq!(
        captured["context_window"],
        json!({"context_window_size": 512_000})
    );
    assert!(captured.get("exceeds_200k_tokens").is_none());
    assert!(captured.get("output_style").is_none());

    let conn = Connection::open(empty_fixture.conversations.join("fixture-session.db")).unwrap();
    add_gen_metadata(
        &conn,
        2,
        &encode_gen_metadata(128_000, 512_000, &[(Some(7), 128_000)], 0),
    );
    drop(conn);
    let mut missing_size = empty_fixture.input("Gemini Fixture");
    missing_size["version"] = json!("1.5.31");
    missing_size["context_window"] = json!({
        "total_input_tokens": 128_000,
        "used_percentage": 25.0,
    });
    let captured = empty_fixture.render_json(&missing_size);
    assert_eq!(captured["context_window"]["context_window_size"], 512_000);
    assert_eq!(captured["context_window"]["total_input_tokens"], 128_000);
    assert_eq!(captured["context_window"]["used_percentage"], json!(25.0));
    assert_eq!(
        captured["context_window"]["remaining_percentage"],
        json!(75.0)
    );
    let bridge = read_json(empty_fixture.ccline.join("bridge/fixture-session.json"));
    assert_eq!(bridge["context"]["window"], 512_000);
    assert_eq!(bridge["context"]["threshold"], 512_000);
    assert_eq!(bridge["context"]["used"], 128_000);
}

#[test]
fn non_completed_checkpoints_preserve_cache_state_and_pb_v1_cache_upgrades() {
    let checkpoint_usage = |input: u64, output: u64| {
        let mut metadata = Vec::new();
        proto_bytes(&mut metadata, 9, &encode_usage(input, 1_000, output, false));
        metadata
    };

    let fixture = Fixture::new();
    let conn = fixture.database(true);
    add_step(
        &conn,
        1,
        fixture.now_ms - 12_000,
        10_000,
        1_190_000,
        100,
        false,
    );
    insert_step(&conn, 2, 23, 0, &checkpoint_usage(9_000, 900));
    insert_step(&conn, 3, 23, 5, &checkpoint_usage(200, 20));
    insert_step(&conn, 4, 23, 6, &checkpoint_usage(300, 30));
    insert_step(&conn, 5, 23, 7, &checkpoint_usage(400, 40));
    drop(conn);

    let captured = fixture.render_json(&fixture.input("Gemini Fixture"));
    assert_eq!(captured["output_style"]["name"], "11.1k used");
    assert_eq!(captured["prompt_cache"]["requests"], 1);
    assert_eq!(captured["prompt_cache"]["expected_rebuilds"], 0);
    assert_eq!(captured["prompt_cache"]["misses"], 0);
    assert_eq!(
        captured["prompt_cache"]["recache_tokens_if_cold"],
        1_200_000
    );

    // A cache drop after (23, 5..=7) increments misses, while (23, 3) resets the cached prefix.
    let conn = Connection::open(fixture.conversations.join("fixture-session.db")).unwrap();
    add_step(&conn, 6, fixture.now_ms - 8_000, 1_200_000, 0, 100, false);
    drop(conn);
    let uncompacted_drop = fixture.render_json(&fixture.input("Gemini Fixture"));
    assert_eq!(uncompacted_drop["prompt_cache"]["misses"], 1);
    assert_eq!(uncompacted_drop["prompt_cache"]["expected_rebuilds"], 0);

    let compact_fixture = Fixture::new();
    let conn = compact_fixture.database(true);
    add_step(
        &conn,
        1,
        compact_fixture.now_ms - 6_000,
        10_000,
        200_000,
        100,
        false,
    );
    insert_step(&conn, 2, 23, 3, &checkpoint_usage(500, 50));
    drop(conn);
    let mid = compact_fixture.render_json(&compact_fixture.input("Gemini Fixture"));
    assert_eq!(mid["prompt_cache"]["misses"], 0);
    assert_eq!(mid["prompt_cache"]["expected_rebuilds"], 0);
    assert_eq!(
        mid["prompt_cache"].get("recache_tokens_if_cold"),
        Some(&Value::Null)
    );

    let conn = Connection::open(compact_fixture.conversations.join("fixture-session.db")).unwrap();
    add_step(
        &conn,
        3,
        compact_fixture.now_ms - 1_000,
        120_000,
        0,
        100,
        false,
    );
    drop(conn);
    let after = compact_fixture.render_json(&compact_fixture.input("Gemini Fixture"));
    assert_eq!(after["prompt_cache"]["requests"], 2);
    assert_eq!(after["prompt_cache"]["misses"], 0);
    assert_eq!(after["prompt_cache"]["expected_rebuilds"], 1);
    assert_eq!(after["prompt_cache"]["recache_tokens_if_cold"], 120_000);

    // The cache reader rejects a v1 step cache and decodes the source .pb file.
    let pb_fixture = Fixture::new();
    let binary = write_fixture_binary(&pb_fixture, Container::Macho);
    let done = encode_pb_step(
        15,
        3,
        &[&encode_step(
            pb_fixture.now_ms - 4_000,
            10_000,
            1_190_000,
            100,
            false,
        )],
        &[],
    );
    let anchor = encode_pb_step(23, 5, &[&checkpoint_usage(200, 20)], &[]);
    let plaintext = encode_trajectory(&[&done, &anchor], &[]);
    write_pb(&pb_fixture, &encrypt_pb(PB_TEST_KEY, &plaintext));
    let initial = render_pb_with_binary(&pb_fixture, &binary, &pb_fixture.input("Gemini Fixture"));
    assert_eq!(initial["prompt_cache"]["expected_rebuilds"], 0);
    assert_eq!(initial["prompt_cache"]["recache_tokens_if_cold"], 1_200_000);

    let cache_path = user_cache_files(&pb_fixture.home, Some("pb"), Some("fixture-session.json"))
        .pop()
        .expect("pb cache");
    let mut stale_v1 = read_json(&cache_path);
    assert_eq!(stale_v1["v"], 2);
    assert_eq!(stale_v1["steps"][1][0], 2);
    stale_v1["v"] = json!(1);
    stale_v1["steps"][1] = json!([3, null]);
    fs::write(&cache_path, stale_v1.to_string()).unwrap();

    let upgraded = render_pb_with_binary(&pb_fixture, &binary, &pb_fixture.input("Gemini Fixture"));
    assert_eq!(upgraded["output_style"]["name"], "10.3k used");
    assert_eq!(upgraded["prompt_cache"]["expected_rebuilds"], 0);
    assert_eq!(
        upgraded["prompt_cache"]["recache_tokens_if_cold"],
        1_200_000
    );
    let refreshed = read_json(&cache_path);
    assert_eq!(refreshed["v"], 2);
    assert_eq!(refreshed["steps"][1][0], 2);
}

mod ccline_integration {
    use super::*;

    const CCLINE_CONFIG: &str = r#"preset = "cometix"
separator = " | "

[[line]]
left = [
  { metric = "model" },
  { metric = "dir" },
  { metric = "context", format = "{tokens}/{window}" },
  { metric = "context.breakdown", format = "{top} ({messages}/{system}/{tools}/{memory})" },
  { metric = "context.to_compact" },
  { metric = "output_style" },
  { metric = "cache", format = "[{left} · ]{hit}% hit[ · {cause}]" },
]
right = []

[[line]]
left = [
  "timing.ttft",
  "timing.tps",
  "quota.5h",
  "quota.7d",
]
"#;

    fn ccline_available() -> Option<PathBuf> {
        let binary = std::env::var_os("CCLINE_TEST_BIN").map(PathBuf::from)?;
        binary.is_file().then_some(binary)
    }

    fn install_ccline(fixture: &Fixture) -> PathBuf {
        let executable = format!("ccline{}", std::env::consts::EXE_SUFFIX);
        let destination = fixture.ccline.join(&executable);
        if !destination.exists() {
            let ccline = ccline_available().expect("CCLINE_TEST_BIN");
            fs::copy(ccline, &destination).unwrap();
            fs::write(fixture.ccline.join("config.toml"), CCLINE_CONFIG).unwrap();
        }
        destination
    }

    fn render_with_ccline(fixture: &Fixture, input: &Value) -> String {
        let target = install_ccline(fixture);
        let mut command = fixture.base_command();
        command
            .arg("--")
            .arg(&target)
            .env("CCLINE_HOME", &fixture.ccline);
        let output = run_command(command, input);
        assert!(output.status.success());
        let text = String::from_utf8(output.stdout).unwrap();
        let mut plain = String::with_capacity(text.len());
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\u{1b}' && chars.next_if_eq(&'[').is_some() {
                for code in chars.by_ref() {
                    if ('@'..='~').contains(&code) {
                        break;
                    }
                }
            } else {
                plain.push(ch);
            }
        }
        plain
    }

    #[test]
    fn ccline_renders_metrics_and_filtered_input() {
        if ccline_available().is_none() {
            eprintln!("skipping: CCLINE_TEST_BIN not set");
            return;
        }
        let fixture = Fixture::new();
        let conn = fixture.database(true);
        add_step(&conn, 1, fixture.now_ms - 30000, 0, 420000, 200, false);
        add_step(&conn, 2, fixture.now_ms - 1000, 420000, 0, 100, true);
        add_gen_metadata(
            &conn,
            1,
            &encode_gen_metadata(
                131_072,
                512_000,
                &[
                    (Some(1), 10_000),
                    (Some(2), 12_000),
                    (Some(3), 4_000),
                    (Some(7), 105_000),
                ],
                0,
            ),
        );
        drop(conn);
        let input = fixture.input("Gemini Fixture");
        let text = render_with_ccline(&fixture, &input);
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        for expected in [
            "131k/512k",
            "msgs 105k · tools 12k · sys 10k (105k/10k/12k/4k)",
            "381k to compact",
            "420k used",
            "50% hit",
            "just missed 420k",
        ] {
            assert!(lines[0].contains(expected), "{text}");
        }
        for expected in ["1.2s", "50 tok/s", "25%", "50%"] {
            assert!(lines[1].contains(expected), "{text}");
        }
        assert!(!text.contains("cold") && !text.contains("unused"), "{text}");

        let conn = Connection::open(fixture.conversations.join("fixture-session.db")).unwrap();
        add_gen_metadata(
            &conn,
            2,
            &encode_gen_metadata(
                151_429,
                512_000,
                &[
                    (Some(1), 10_000),
                    (Some(2), 12_000),
                    (Some(3), 4_000),
                    (Some(7), 125_429),
                ],
                0,
            ),
        );
        drop(conn);
        let mut modern = fixture.input("Gemini Fixture");
        modern["version"] = json!("1.5.31");
        modern["context_window"] = json!({
            "context_window_size": 1_048_576,
            "total_input_tokens": 151_429,
            "used_percentage": 29.5759765625,
        });
        let modern_text = render_with_ccline(&fixture, &modern);
        assert!(modern_text.contains("151k/512k"), "{modern_text}");
        assert!(modern_text.contains("361k to compact"), "{modern_text}");
    }

    #[test]
    fn ccline_countdown_and_existing_fields() {
        if ccline_available().is_none() {
            eprintln!("skipping: CCLINE_TEST_BIN not set");
            return;
        }
        let fixture = Fixture::new();
        let mut input = fixture.input("Claude Fixture (HIGH)");
        input["version"] = json!("2.1.258");
        input["prompt_cache"] = json!({"caching_observed": true, "requests": 5, "warm": true, "expires_at": fixture.now_ms / 1000 + 240, "hit_ratio": 0.8});
        input["rate_limits"] = json!({"five_hour": {"used_percentage": 9}});
        input["session_name"] = json!("Existing");
        input["cost"]["total_cost_usd"] = json!(1.25);
        input["context_window"]["total_input_tokens"] = json!(131_072);
        input["context_window"]["total_output_tokens"] = json!(2000);
        let text = render_with_ccline(&fixture, &input);
        assert!(text.contains("131k/524k"), "{text}");
        assert!(text.contains("133k used"), "{text}");
        let cache_prefix = text
            .lines()
            .next()
            .unwrap()
            .split_once(" · 80% hit")
            .unwrap()
            .0;
        let countdown = cache_prefix.split_whitespace().last().unwrap();
        let (minutes, seconds) = countdown.split_once(':').unwrap();
        let seconds = seconds.parse::<u64>().unwrap();
        let remaining = minutes.parse::<u64>().unwrap() * 60 + seconds;
        assert!(seconds < 60 && (230..=240).contains(&remaining), "{text}");
    }

    #[test]
    fn ccline_state_keeps_all_truncated_subagents() {
        if ccline_available().is_none() {
            eprintln!("skipping: CCLINE_TEST_BIN not set");
            return;
        }
        let fixture = Fixture::new();
        let target = install_ccline(&fixture);
        let role = format!("{}\n{}", "提示".repeat(3_500), "补充".repeat(3_500));
        let mut subagents = Vec::new();
        for index in 0..27 {
            let status = if index < 2 { "running" } else { "completed" };
            subagents.push(json!({
                "name": format!("agent-{index}"),
                "status": status,
                "role": role,
            }));
        }
        let mut input = fixture.input("Gemini Fixture");
        input["session_id"] = json!("b5723d87-large-subagents");
        input["subagents"] = Value::Array(subagents);
        assert!(serde_json::to_vec(&input["subagents"]).unwrap().len() > 1_100_000);
        let mut command = fixture.base_command();
        command
            .arg("--")
            .arg(&target)
            .env("CCLINE_HOME", &fixture.ccline);
        let output = run_command(command, &input);
        assert!(output.status.success());
        assert!(!output.stdout.is_empty());
        let state = read_json(
            fixture
                .ccline
                .join("state/sessions/b5723d87-large-subagents.json"),
        );
        assert_eq!(
            state["last_input"]["subagents"].as_array().unwrap().len(),
            27
        );
    }

    #[test]
    fn ccline_renders_effort_without_duplicate_suffix() {
        if ccline_available().is_none() {
            eprintln!("skipping: CCLINE_TEST_BIN not set");
            return;
        }
        let fixture = Fixture::new();
        let mut input = fixture.input("Gemini 4 Neon (XHigh)");
        input["model"]["effort"] = json!("xhigh");
        let text = render_with_ccline(&fixture, &input);
        assert!(text.contains("Gemini 4 Neon"), "{text}");
        assert!(!text.contains("(XHigh)"), "{text}");
    }
}
