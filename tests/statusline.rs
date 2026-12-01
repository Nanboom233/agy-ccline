//! Integration tests for `agy-ccline` against a stub target and optional `CCLINE_TEST_BIN`.
#[allow(dead_code)]
#[path = "support/stub.rs"]
mod stub;

use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

struct Fixture {
    home: PathBuf,
    ccline: PathBuf,
    conversations: PathBuf,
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
        #[cfg(windows)]
        command.env("USERPROFILE", &self.home);
        #[cfg(not(windows))]
        command.env("HOME", &self.home);
        command
            .env_remove("CCLINE_HOME")
            .env("TMPDIR", &self.home)
            .env("TMP", &self.home)
            .env("TEMP", &self.home)
            .current_dir(&self.home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn command(&self, extra_args: &[&str]) -> Command {
        let stub = stub_binary();
        let empty_bin = self.home.join("empty-bin");
        fs::create_dir_all(&empty_bin).unwrap();
        let mut command = self.base_command();
        command
            .arg("--")
            .arg(&stub)
            .arg("--capture")
            .arg(self.capture_path())
            .arg("--env-columns")
            .arg(self.columns_path())
            .arg("--args")
            .arg(self.args_path())
            .arg("--env-worker")
            .arg(self.home.join("worker-env.txt"))
            .args(extra_args)
            .env("PATH", &empty_bin);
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
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.home);
    }
}

#[cfg(unix)]
fn can_test_permissions() -> bool {
    Command::new("id").arg("-u").output().unwrap().stdout != b"0\n"
}

fn read_json(path: impl AsRef<std::path::Path>) -> Value {
    serde_json::from_reader(fs::File::open(path).unwrap()).unwrap()
}

fn modified(path: &Path) -> SystemTime {
    path.metadata().unwrap().modified().unwrap()
}

fn write_varint(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        out.push(byte | if value == 0 { 0 } else { 0x80 });
        if value == 0 {
            break;
        }
    }
}

fn proto_varint(out: &mut Vec<u8>, field: u64, value: u64) {
    write_varint(out, field << 3);
    write_varint(out, value);
}

fn proto_bytes(out: &mut Vec<u8>, field: u8, value: &[u8]) {
    write_varint(out, (u64::from(field) << 3) | 2);
    write_varint(out, value.len() as u64);
    out.extend_from_slice(value);
}

fn encode_gen_metadata(
    estimated_tokens_used: Option<u64>,
    max_context_tokens: Option<u64>,
    entries: &[(Option<u64>, u64)],
    padding_len: usize,
) -> Vec<u8> {
    let mut breakdown = Vec::new();
    for &(category, tokens) in entries {
        let mut entry = Vec::new();
        if let Some(id) = category {
            proto_varint(&mut entry, 2, id);
        }
        proto_varint(&mut entry, 4, tokens);
        proto_bytes(&mut breakdown, 1, &entry);
    }
    let mut context_window = Vec::new();
    if let Some(used) = estimated_tokens_used {
        proto_varint(&mut context_window, 1, used);
    }
    if !breakdown.is_empty() {
        proto_bytes(&mut context_window, 3, &breakdown);
    }
    if let Some(limit) = max_context_tokens {
        proto_varint(&mut context_window, 4, limit);
    }
    let mut chat_start = Vec::new();
    proto_bytes(&mut chat_start, 10, &context_window);
    let mut chat_model = Vec::new();
    proto_varint(&mut chat_model, 1, 42);
    if padding_len > 0 {
        proto_bytes(&mut chat_model, 2, &vec![b'p'; padding_len]);
    }
    proto_bytes(&mut chat_model, 9, &chat_start);
    let mut top = Vec::new();
    proto_bytes(&mut top, 1, &chat_model);
    top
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

fn encode_timestamps(timestamps: &[(u8, i64)]) -> Vec<u8> {
    let mut result = Vec::new();
    for &(field, time) in timestamps {
        let mut timestamp = Vec::new();
        proto_varint(&mut timestamp, 1, (time / 1000) as u64);
        proto_varint(&mut timestamp, 2, ((time % 1000) * 1_000_000) as u64);
        proto_bytes(&mut result, field, &timestamp);
    }
    result
}

fn encode_usage(input: u64, cached: u64, output: u64, fallback: bool) -> Vec<u8> {
    let mut usage = Vec::new();
    proto_varint(&mut usage, 2, input);
    proto_varint(&mut usage, 5, cached);
    if fallback {
        proto_varint(&mut usage, 9, 30);
        proto_varint(&mut usage, 10, output - 30);
    } else {
        proto_varint(&mut usage, 3, output);
    }
    usage
}

fn encode_step(finished: i64, input: u64, cached: u64, output: u64, fallback: bool) -> Vec<u8> {
    let mut result =
        encode_timestamps(&[(1, finished - 3250), (6, finished - 2000), (7, finished)]);
    proto_bytes(
        &mut result,
        9,
        &encode_usage(input, cached, output, fallback),
    );
    result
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

fn write_git_repo(root: &Path, branch: &str, oid: &str, origin_url: Option<&str>) {
    let git = root.join(".git");
    fs::create_dir_all(git.join("refs/heads")).unwrap();
    fs::create_dir_all(git.join("refs/remotes/origin")).unwrap();
    fs::write(git.join("HEAD"), format!("ref: refs/heads/{branch}\n")).unwrap();
    fs::write(git.join(format!("refs/heads/{branch}")), format!("{oid}\n")).unwrap();
    let config = match origin_url {
        Some(url) => format!("[remote \"origin\"]\n\turl = {url}\n"),
        None => String::new(),
    };
    fs::write(git.join("config"), config).unwrap();
}

fn write_remote_ref(root: &Path, branch: &str, oid: &str) {
    let git = root.join(".git");
    fs::write(
        git.join(format!("refs/remotes/origin/{branch}")),
        format!("{oid}\n"),
    )
    .unwrap();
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
    original_branch: &str,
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
    assert_eq!(worktree["original_branch"], original_branch);
}

fn find_cache_record(home: &Path) -> Option<Value> {
    let root = home.join("agy-ccline/pr");
    let user_dir = fs::read_dir(&root).ok()?.flatten().next()?.path();
    for entry in fs::read_dir(user_dir).ok()?.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "json") {
            return serde_json::from_slice(&fs::read(&path).ok()?).ok();
        }
    }
    None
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
    let root = home.join("agy-ccline/pr");
    let mut entries = Vec::new();
    if let Ok(users) = fs::read_dir(root) {
        for user in users.flatten() {
            if let Ok(files) = fs::read_dir(user.path()) {
                entries.extend(files.flatten().map(|entry| entry.path()));
            }
        }
    }
    entries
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
        .arg(fixture.home.join("agy-ccline/pr"))
        .arg(&fixture.home)
        .arg("main")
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
    let command = fixture.command(&["--out", "first line\nsecond line\n", "--hold-stdout"]);
    let input = fixture.input("Gemini Fixture");
    let start = std::time::Instant::now();
    let output = run_command(command, &input);
    let elapsed = start.elapsed();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "first line\nsecond line\n"
    );
    assert!(elapsed < Duration::from_millis(1500), "{elapsed:?}");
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
    assert_eq!(captured["version"], "2.1.295");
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
        fs::create_dir_all(&repo).unwrap();
        write_git_repo(&repo, "main", "abc123", Some(url));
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
        fs::create_dir_all(&repo).unwrap();
        write_git_repo(&repo, "main", "abc123", Some(url));
        let input = fixture.input_in("Gemini Fixture", &repo);
        let captured = fixture.render_json(&input);
        assert!(
            captured["workspace"].get("repo").is_none(),
            "url {url} must not parse"
        );
    }
    let repo = fixture.home.join("no-origin");
    fs::create_dir_all(&repo).unwrap();
    write_git_repo(&repo, "main", "abc123", None);
    let input = fixture.input_in("Gemini Fixture", &repo);
    let captured = fixture.render_json(&input);
    assert!(captured["workspace"].get("repo").is_none());
}

#[test]
fn linked_worktree_emits_full_metadata() {
    let fixture = Fixture::new();
    let main_repo = fixture.home.join("mainrepo");
    fs::create_dir_all(&main_repo).unwrap();
    write_git_repo(
        &main_repo,
        "main",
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
    assert_worktree(
        &captured,
        "feature-wt",
        &checkout,
        "feature",
        &main_repo,
        "main",
    );
}

#[test]
#[cfg(unix)]
fn symlinked_checkout_path_resolves_worktree_metadata() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new();
    let data = fixture.home.join("data");
    let main_repo = data.join("linkedmain");
    fs::create_dir_all(&main_repo).unwrap();
    write_git_repo(
        &main_repo,
        "main",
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
    assert_worktree(&captured, "linked-wt", &link, "feature", &main_repo, "main");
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
    assert_worktree(
        &captured, "rel-wt", &view_link, "rel-feat", &main_repo, "main",
    );
}

#[test]
fn detached_head_and_bare_repo_have_no_branch_or_originals() {
    let fixture = Fixture::new();
    let main_repo = fixture.home.join("detachedmain");
    fs::create_dir_all(&main_repo).unwrap();
    write_git_repo(&main_repo, "main", "111aaa", None);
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
    write_git_repo(&repo, "main", "111aaa", None);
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
    fs::create_dir_all(&superproject).unwrap();
    write_git_repo(&superproject, "main", "444ddd", None);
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
    fs::create_dir_all(&repo).unwrap();
    write_git_repo(&repo, "main", "111aaa", None);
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
    fs::create_dir_all(&repo).unwrap();
    write_git_repo(
        &repo,
        "main",
        "111aaa",
        Some("git@github.com:owner/project.git"),
    );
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
    fs::create_dir_all(&repo).unwrap();
    write_git_repo(&repo, "main", "111aaa", None);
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
    assert_eq!(captured["cost"]["total_api_duration_ms"], 3250);
}

#[test]
fn checkpoint_counts_one_rebuild_and_api_duration_survives_token_filter() {
    let fixture = Fixture::new();
    let conn = fixture.database(true);
    add_step(&conn, 1, fixture.now_ms - 5000, 100, 900, 100, false);
    conn.execute("INSERT INTO steps VALUES (2, 23, 0, NULL)", [])
        .unwrap();
    add_step(&conn, 3, fixture.now_ms - 1000, 100, 900, 100, false);
    add_step(&conn, 4, fixture.now_ms - 500, 10_000_001, 900, 100, false);
    drop(conn);
    let captured = fixture.render_json(&fixture.input("Gemini Fixture"));
    assert_eq!(captured["prompt_cache"]["expected_rebuilds"], 1);
    assert_eq!(captured["prompt_cache"]["requests"], 2);
    assert_eq!(captured["cost"]["total_api_duration_ms"], 3250 * 3);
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
    assert_eq!(captured["version"], "2.1.295");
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
    fs::create_dir_all(&repo).unwrap();
    write_git_repo(&repo, "main", "111aaa", Some(origin_url));
    if pushed {
        write_remote_ref(&repo, "main", "111aaa");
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
) -> std::process::Output {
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
    output
}

fn github_open_payload(url: &str, draft: bool, review: &str) -> String {
    let number: u64 = url
        .rsplit('/')
        .next()
        .and_then(|tail| tail.parse().ok())
        .unwrap_or(1);
    json!({
        "number": number, "url": url, "state": "OPEN",
        "isDraft": draft, "reviewDecision": review
    })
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
    run_pr_tick(&fixture, &input, &record_dir, Some(&payload_file), &[]);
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
    run_pr_tick(&fixture, &input, &record_dir, Some(&payload_file), &[]);
    let second = read_json(fixture.capture_path());
    assert_eq!(second["pr"]["number"], 1287);
    assert_eq!(second["pr"]["review_state"], "approved");
    assert!(!fixture.ccline.join("state").exists());
    assert!(!fixture.ccline.join("pr").exists());
    assert!(!fixture.home.join(".cache").exists());
    let log = fs::read_to_string(record_dir.join("gh.log")).unwrap();
    assert!(log.contains("auth\ntoken\n--no-refresh"), "{log}");
    assert!(log.contains("pr\nview\n--json"), "{log}");
    let cache_file = cache_dir_entries(&fixture.home)
        .into_iter()
        .find(|path| path.extension().is_some_and(|ext| ext == "json"))
        .unwrap();
    let mut corrupt = record;
    corrupt["pr"] = Value::Null;
    fs::write(&cache_file, corrupt.to_string()).unwrap();
    run_pr_tick(&fixture, &input, &record_dir, Some(&payload_file), &[]);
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
fn github_no_pr_and_unpushed_branch_freeze_refresh() {
    let fixture = Fixture::new();
    let (_repo, input) = setup_pr_repo(&fixture, "repo", "git@github.com:owner/project.git", false);
    let record_dir = fixture.home.join("records");
    run_pr_tick(
        &fixture,
        &input,
        &record_dir,
        None,
        &[
            ("STUB_CLI_EXIT", "1"),
            ("STUB_CLI_STDERR", "no pull requests found for branch"),
        ],
    );
    assert!(wait_until(
        || find_cache_record(&fixture.home).is_some(),
        Duration::from_secs(8)
    ));
    let record = find_cache_record(&fixture.home).unwrap();
    assert_eq!(record["state"], "none");
    assert_eq!(record["refresh_at"], json!(u64::MAX));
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
    assert!(!log.contains("pr\nview"), "{log}");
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
    assert!(log.contains("mr\nlist\n--source-branch\nmain"), "{log}");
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
    run_pr_tick(
        &fixture,
        &input2,
        &fixture.home.join("records2"),
        Some(&payload_file),
        &[
            ("STUB_CLI_EXIT", "1"),
            ("STUB_CLI_STDERR", "no pull requests found for branch"),
        ],
    );
    assert!(wait_until(
        || {
            find_cache_record_named(&fixture.home, "project-two").is_some_and(|record| {
                record["state"] == "none" && record["refresh_at"] == json!(u64::MAX)
            })
        },
        Duration::from_secs(8),
    ));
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
#[cfg(unix)]
fn trickle_descendant_cannot_extend_total_drain_deadline() {
    let fixture = Fixture::new();
    let command = fixture.command(&["--trickle-stdout", "--out", "start\n"]);
    let input = fixture.input("Gemini Fixture");
    let start = std::time::Instant::now();
    let output = run_command(command, &input);
    let elapsed = start.elapsed();
    assert!(output.status.success());
    assert!(
        elapsed < Duration::from_millis(300),
        "drain must finish well under the 400 ms trickle: {elapsed:?}"
    );
    assert!(String::from_utf8_lossy(&output.stdout).starts_with("start\n"));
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
        &encode_gen_metadata(Some(150_000), Some(512_000), &[(Some(7), 150_000)], 0),
    );
    drop(conn);
    let captured = fixture.render_json(&fixture.input("Gemini Fixture"));
    assert!(!fixture.ccline.exists());
    assert_eq!(captured["prompt_cache"]["requests"], 1);
    assert_eq!(captured["cost"]["total_api_duration_ms"], 3250);
    assert_eq!(captured["output_style"]["name"], "300 used");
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
            let stale = encode_gen_metadata(Some(10), Some(100), &[(Some(7), 10)], 0);
            let latest = encode_gen_metadata(Some(150_000), Some(512_000), &entries, padding_len);
            if padding_len > 0 {
                assert!(latest.len() > 2_097_152);
            }
            add_gen_metadata(&conn, 1, &stale);
            add_gen_metadata(&conn, 2, &latest);
            drop(conn);

            fixture.render_json(&fixture.input("Gemini Fixture"));
            let bridge = read_json(fixture.ccline.join("bridge/fixture-session.json"));
            let context = &bridge["context"];
            assert_eq!(context["auto"], true, "wal={wal} pad={padding_len}");
            assert_eq!(context["threshold"], 512_000, "wal={wal} pad={padding_len}");
            assert_eq!(context["window"], 524_288, "wal={wal} pad={padding_len}");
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
                    {"name": "Free space", "kind": "free", "tokens": 374_288}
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

mod ccline_integration {
    use super::*;

    fn ccline_available() -> Option<PathBuf> {
        let binary = std::env::var_os("CCLINE_TEST_BIN").map(PathBuf::from)?;
        binary.is_file().then_some(binary)
    }

    fn render_with_ccline(fixture: &Fixture, input: &Value) -> String {
        let ccline = ccline_available().expect("CCLINE_TEST_BIN");
        fs::create_dir_all(&fixture.ccline).unwrap();
        let executable = format!("ccline{}", std::env::consts::EXE_SUFFIX);
        fs::copy(ccline, fixture.ccline.join(&executable)).unwrap();
        fs::write(
            fixture.ccline.join("config.toml"),
            r#"preset = "cometix"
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
"#,
        )
        .unwrap();
        let target = fixture.ccline.join(&executable);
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
                Some(131_072),
                Some(512_000),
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
            "131k/524k",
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
