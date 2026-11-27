use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(unix)]
use std::time::Instant;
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
        fs::create_dir_all(ccline.join("state")).unwrap();
        fs::create_dir_all(&conversations).unwrap();
        fs::write(
            ccline.join("state/update.json"),
            json!({"checked_at": now.as_secs(), "latest": "2.0.1"}).to_string(),
        )
        .unwrap();
        fs::write(ccline.join("config.toml"), r#"preset = "cometix"
separator = " | "

[[line]]
left = [
  { metric = "model", icon = "" },
  { metric = "dir", icon_color = "bright_yellow" },
  { metric = "context.breakdown", icon = "", format = "{messages}/{system}[ · {tools} used]", compact = "{messages}/{system}[ · {tools}]", minimal = "{messages}/{system}" },
  { metric = "cache", format = "[{left} · ]{hit}% hit[ · {cause}]", compact = "[{left} · ]{hit}%[ · {cause}]", minimal = "{hit}%" },
]
right = ["update"]

[[line]]
left = [
  "timing.ttft",
  "timing.tps",
  "quota.5h",
  "quota.7d",
]
"#).unwrap();
        let executable = match cfg!(windows) {
            true => "ccline.exe",
            false => "ccline",
        };
        let test_ccline = std::env::var_os("CCLINE_TEST_BIN")
            .expect("Set CCLINE_TEST_BIN to a ccline binary in a temporary directory.");
        fs::copy(test_ccline, ccline.join(executable)).unwrap();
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

    fn database(&self, wal: bool) -> Connection {
        let conn = Connection::open(self.conversations.join("fixture-session.db")).unwrap();
        if wal {
            conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;")
                .unwrap();
        }
        conn.execute_batch("CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, status INTEGER, metadata BLOB);").unwrap();
        conn
    }

    fn command(&self) -> Command {
        let compiled = Path::new(env!("CARGO_BIN_EXE_agy-ccline"));
        let executable = match cfg!(windows) {
            true => "agy-ccline.exe",
            false => "agy-ccline",
        };
        let binary = if compiled.is_file() {
            compiled.to_path_buf()
        } else {
            let current = std::env::current_exe().unwrap();
            current.parent().unwrap().join(executable)
        };
        let mut command = Command::new(binary);
        #[cfg(windows)]
        command
            .env("USERPROFILE", &self.home)
            .env("CCLINE_HOME", &self.ccline);
        #[cfg(not(windows))]
        command.env("HOME", &self.home);
        command
            .env("COLUMNS", "1")
            .env("CCLINE_HOME", &self.ccline)
            .current_dir(&self.home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn render(&self, input: &Value) -> String {
        render_command(self.command(), input)
    }
}

fn render_command(mut command: Command, input: &Value) -> String {
    let mut child = command.spawn().unwrap();
    serde_json::to_writer(child.stdin.take().unwrap(), input).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.is_empty(), "{stderr}");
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

impl Drop for Fixture {
    fn drop(&mut self) {
        remove_fixture_path(&self.home);
    }
}

fn remove_fixture_path(path: &Path) {
    #[cfg(target_os = "macos")]
    assert!(Command::new("/usr/bin/trash")
        .arg(path)
        .status()
        .unwrap()
        .success());
    #[cfg(not(target_os = "macos"))]
    {
        let metadata = path.symlink_metadata().unwrap();
        let symlink = metadata.file_type().is_symlink();
        if symlink || metadata.is_file() {
            #[cfg(windows)]
            if !symlink && metadata.permissions().readonly() {
                let permissions = path.parent().unwrap().metadata().unwrap().permissions();
                fs::set_permissions(path, permissions).unwrap();
            }
            fs::remove_file(path).unwrap();
        } else {
            #[cfg(unix)]
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
            for entry in fs::read_dir(path).unwrap() {
                remove_fixture_path(&entry.unwrap().path());
            }
            fs::remove_dir(path).unwrap();
        }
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

fn proto_varint(out: &mut Vec<u8>, field: u64, mut value: u64) {
    out.push((field << 3) as u8);
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        out.push(byte | if value == 0 { 0 } else { 0x80 });
        if value == 0 {
            break;
        }
    }
}

fn proto_bytes(out: &mut Vec<u8>, field: u8, value: &[u8]) {
    assert!(value.len() < 128);
    out.extend([(field << 3) | 2, value.len() as u8]);
    out.extend(value);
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

fn encode_step(finished: i64, input: u64, cached: u64, output: u64, fallback: bool) -> Vec<u8> {
    // The fixture sets TTFT to 1,250 ms and decode time to 2,000 ms.
    let mut result =
        encode_timestamps(&[(1, finished - 3250), (6, finished - 2000), (7, finished)]);
    let mut usage = Vec::new();
    proto_varint(&mut usage, 2, input);
    proto_varint(&mut usage, 5, cached);
    if fallback {
        proto_varint(&mut usage, 9, 30);
        proto_varint(&mut usage, 10, output - 30);
    } else {
        proto_varint(&mut usage, 3, output);
    }
    proto_bytes(&mut result, 9, &usage);
    result
}

fn add_raw_step(conn: &Connection, index: i64, data: Vec<u8>) {
    let sql = "INSERT INTO steps VALUES (?1, 15, 3, ?2)";
    conn.execute(sql, params![index, data]).unwrap();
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
    add_raw_step(conn, index, blob);
}

#[test]
fn active_wal_metrics_and_filtered_input() {
    let fixture = Fixture::new();
    let conn = fixture.database(true);
    add_step(&conn, 1, fixture.now_ms - 30000, 0, 420000, 200, false);
    add_step(&conn, 2, fixture.now_ms - 1000, 420000, 0, 100, true);
    let input = fixture.input("Gemini Fixture");
    let text = fixture.render(&input);
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    for expected in ["131k/524k · 420k used", "50% hit", "just missed 420k"] {
        assert!(lines[0].contains(expected), "{text}");
    }
    for expected in ["1.2s", "50 tok/s", "25%", "50%"] {
        assert!(lines[1].contains(expected), "{text}");
    }
    assert!(!text.contains("cold") && !text.contains("× miss") && !text.contains(""));
    let bridge = read_json(fixture.ccline.join("bridge/fixture-session.json"));
    assert_eq!(bridge["v"], 1);
    assert_eq!(bridge["session"], "fixture-session");
    assert_eq!(
        bridge["turn"],
        json!({"model": "Gemini Fixture", "ttft_ms": 1250, "tps": 50.0, "duration_ms": 3250, "output_tokens": 100, "ended_at": fixture.now_ms - 1000})
    );
    let saved = read_json(fixture.ccline.join("state/sessions/fixture-session.json"));
    let adapted = &saved["last_input"];
    for key in ["version", "quota", "subagents"] {
        assert!(adapted.get(key).is_none());
    }
    assert_eq!(adapted["context_window"]["total_input_tokens"], 131072);
    assert_eq!(adapted["effort"]["level"], "high");
    assert_eq!(adapted["cost"]["total_cost_usd"], 0.42);
    assert_eq!(adapted["session_name"], "Fixture session");
    assert!(fixture.render(&input).contains("420k used"));
    assert_eq!(adapted["prompt_cache"]["requests"], 2);
    conn.execute("INSERT INTO steps VALUES (3, 23, 3, NULL)", [])
        .unwrap();
    assert!(fixture.render(&input).contains("just missed 420k"));
    conn.execute("INSERT INTO steps VALUES (4, 15, 3, NULL)", [])
        .unwrap();
    assert!(!fixture.render(&input).contains("just missed"));
    conn.execute(
        "UPDATE steps SET metadata = ?1 WHERE idx = 4",
        [vec![0x0a_u8, 5, 1]],
    )
    .unwrap();
    assert!(!fixture.render(&input).contains("just missed"));
    let mut oversized = encode_step(fixture.now_ms, 100, 900, 900, false);
    oversized.extend(std::iter::repeat_n([0x50, 0], 524288).flatten());
    conn.execute("UPDATE steps SET metadata = ?1 WHERE idx = 4", [oversized])
        .unwrap();
    let text = fixture.render(&input);
    assert!(!text.contains("just missed"), "{text}");
    assert!(
        text.contains("50 tok/s") && text.contains("420k used"),
        "{text}"
    );
    add_step(&conn, 5, fixture.now_ms, 420000, 0, 0, false);
    let text = fixture.render(&input);
    assert!(text.contains("1.2s") && !text.contains("tok/s"), "{text}");
    let bridge_path = fixture.ccline.join("bridge/fixture-session.json");
    let turn = read_json(&bridge_path)["turn"].clone();
    assert_eq!(turn["output_tokens"], 0);
    assert_eq!(turn["ttft_ms"], 1250);
    assert!(turn["tps"].is_null());
    let bridge_time = modified(&bridge_path);
    fixture.render(&input);
    assert_eq!(modified(&bridge_path), bridge_time);
    assert!(!fixture.ccline.join("state/agy").exists());
}

#[test]
fn streaming_first_turn_shows_ttft_then_exact_speed_at_completion() {
    let fixture = Fixture::new();
    let conn = fixture.database(true);
    let input = fixture.input("Gemini Fixture");
    let bridge = fixture.ccline.join("bridge/fixture-session.json");
    conn.execute(
        "INSERT INTO steps VALUES (1, 15, 8, ?1)",
        [encode_timestamps(&[
            (1, fixture.now_ms - 3250),
            (6, fixture.now_ms - 2000),
        ])],
    )
    .unwrap();
    let text = fixture.render(&input);
    assert!(text.contains("1.2s") && !text.contains("tok/s"), "{text}");
    assert_eq!(
        read_json(&bridge)["turn"],
        json!({"model": "Gemini Fixture", "ttft_ms": 1250, "tps": null})
    );
    conn.execute(
        "UPDATE steps SET status = 3, metadata = ?1 WHERE idx = 1",
        [encode_step(fixture.now_ms, 1000, 99000, 200, false)],
    )
    .unwrap();
    let text = fixture.render(&input);
    assert!(
        text.contains("1.2s") && text.contains("100 tok/s") && text.contains("1.2k used"),
        "{text}"
    );
    assert_eq!(
        read_json(&bridge)["context"]["categories"][3]["tokens"],
        1200
    );
    let turn = &read_json(&bridge)["turn"];
    assert_eq!(turn["ttft_ms"], 1250);
    assert_eq!(turn["tps"], 100.0);
    assert_eq!(turn["output_tokens"], 200);
}

#[test]
fn streaming_speed_uses_up_to_three_recent_measured_turns() {
    for count in 1..=4 {
        let fixture = Fixture::new();
        let conn = fixture.database(true);
        let mut expected_tokens = 0;
        let mut expected_duration = 0;
        for index in 1..=count {
            let finished = fixture.now_ms - (count - index + 1) * 10_000;
            let stream_ms = index * 1000;
            let output = (index * index * 100) as u64;
            let mut metadata = encode_step(finished, 100, 900, output, false);
            metadata.extend(encode_timestamps(&[
                (1, finished - stream_ms - 1250),
                (6, finished - stream_ms),
            ]));
            add_raw_step(&conn, index, metadata);
            if index > count - 3 {
                expected_tokens += output;
                expected_duration += stream_ms;
            }
        }
        // A short turn and a zero-output turn do not replace measured turns.
        let mut short = encode_step(fixture.now_ms - 2000, 100, 900, 9000, false);
        short.extend(encode_timestamps(&[(6, fixture.now_ms - 2050)]));
        add_raw_step(&conn, count + 1, short);
        add_step(&conn, count + 2, fixture.now_ms - 1000, 100, 900, 0, false);
        conn.execute(
            "INSERT INTO steps VALUES (?1, 15, 8, ?2)",
            params![
                count + 3,
                encode_timestamps(&[(1, fixture.now_ms - 2500), (6, fixture.now_ms - 1000)])
            ],
        )
        .unwrap();
        let text = fixture.render(&fixture.input("Gemini Fixture"));
        let expected = expected_tokens as f64 * 1000.0 / expected_duration as f64;
        assert!(text.contains(&format!("{expected:.0} tok/s")), "{text}");
        assert!(!text.contains('~'));
        let turn = &read_json(fixture.ccline.join("bridge/fixture-session.json"))["turn"];
        assert!((turn["tps"].as_f64().unwrap() - expected).abs() < 1e-10);
        assert_eq!(turn["ttft_ms"], 1500);
        assert!(turn["ended_at"].is_null());
    }
}

#[test]
fn streaming_speed_expires_after_ten_minutes_or_five_minutes_without_writes() {
    for (old_turn, stale_files) in [(true, false), (false, true)] {
        let fixture = Fixture::new();
        let conn = fixture.database(false);
        let age = if old_turn { 601_000 } else { 10_000 };
        add_step(&conn, 1, fixture.now_ms - age, 100, 900, 100, false);
        conn.execute(
            "INSERT INTO steps VALUES (2, 15, 8, ?1)",
            [encode_timestamps(&[
                (1, fixture.now_ms - 2500),
                (6, fixture.now_ms - 1000),
            ])],
        )
        .unwrap();
        drop(conn);
        let db = fixture.conversations.join("fixture-session.db");
        if stale_files {
            fs::File::options()
                .write(true)
                .open(&db)
                .unwrap()
                .set_modified(SystemTime::now() - Duration::from_secs(301))
                .unwrap();
        }
        let input = fixture.input("Gemini Fixture");
        let text = fixture.render(&input);
        assert!(text.contains("1.5s") && !text.contains("tok/s"), "{text}");
        assert!(
            read_json(fixture.ccline.join("bridge/fixture-session.json"))["turn"]["tps"].is_null()
        );
        if stale_files {
            // A recent WAL modification keeps the estimate active when the database file is old.
            fs::write(fixture.conversations.join("fixture-session.db-wal"), []).unwrap();
            assert!(fixture.render(&input).contains("50 tok/s"));
        }
    }
}

#[test]
fn completed_speed_requires_one_hundred_milliseconds_and_zero_output_clears_it() {
    let fixture = Fixture::new();
    let conn = fixture.database(true);
    let input = fixture.input("Gemini Fixture");
    let bridge = fixture.ccline.join("bridge/fixture-session.json");
    for (index, stream_ms, output, expected) in [
        (1, 99, 100, None),
        (2, 100, 100, Some(1000.0)),
        (3, 99, 900, Some(1000.0)),
        (4, 99, 0, None),
        (5, 100, 200, Some(2000.0)),
    ] {
        let finished = fixture.now_ms - (6 - index) * 1000;
        let mut metadata = encode_step(finished, 100, 900, output, false);
        metadata.extend(encode_timestamps(&[
            (1, finished - stream_ms - 1250),
            (6, finished - stream_ms),
        ]));
        add_raw_step(&conn, index, metadata);
        let text = fixture.render(&input);
        assert_eq!(read_json(&bridge)["turn"]["tps"], json!(expected));
        assert_eq!(text.contains("tok/s"), expected.is_some(), "{text}");
    }
}

#[test]
#[cfg(unix)]
fn child_exit_returns_two_lines_before_inherited_stdout_closes() {
    let fixture = Fixture::new();
    let executable = fixture.ccline.join("ccline");
    fs::write(
        &executable,
        "#!/bin/sh\ncat >/dev/null\nsleep 2 &\nprintf 'first line\\nsecond line\\n'\n",
    )
    .unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
    let start = Instant::now();
    let text = fixture.render(&fixture.input("Gemini Fixture"));
    assert_eq!(text, "first line\nsecond line\n");
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[test]
fn streaming_rows_recalculate_totals_and_checkpoint_misses_in_event_order() {
    for prefix in [false, true] {
        let fixture = Fixture::new();
        let conn = fixture.database(true);
        let input = fixture.input("Gemini Fixture");
        let bridge_path = fixture.ccline.join("bridge/fixture-session.json");
        if prefix {
            add_step(&conn, 1, fixture.now_ms - 10000, 0, 100000, 100, false);
        }
        let check = |requests, used, misses| {
            let text = fixture.render(&input);
            assert_eq!(text.contains("% hit"), requests > 1, "{text}");
            assert_eq!(text.contains("missed"), misses > 0, "{text}");
            assert_eq!(
                read_json(&bridge_path)["context"]["categories"][3]["tokens"],
                used
            );
        };
        let base_requests = u64::from(prefix);
        let base_output = base_requests * 100;
        conn.execute(
            "INSERT INTO steps VALUES (2, 15, 8, ?1)",
            [encode_timestamps(&[(1, fixture.now_ms - 5000)])],
        )
        .unwrap();
        fixture.render(&input);
        check(base_requests, if prefix { 100 } else { 131072 }, 0);
        conn.execute(
            "UPDATE steps SET status = 8, metadata = ?1 WHERE idx = 2",
            [encode_timestamps(&[
                (1, fixture.now_ms - 5000),
                (6, fixture.now_ms - 2500),
            ])],
        )
        .unwrap();
        let text = fixture.render(&input);
        assert!(text.contains("2.5s"), "{text}");
        assert_eq!(text.contains("50 tok/s"), prefix, "{text}");
        check(base_requests, if prefix { 100 } else { 131072 }, 0);
        assert_eq!(
            read_json(&bridge_path)["turn"],
            json!({"model": "Gemini Fixture", "ttft_ms": 2500, "tps": if prefix { Some(50.0) } else { None }})
        );
        add_step(&conn, 3, fixture.now_ms - 2000, 1000, 99000, 300, false);
        let text = fixture.render(&input);
        assert!(text.contains("150 tok/s"), "{text}");
        check(base_requests + 1, base_output + 1300, 0);
        let bridge_time = modified(&bridge_path);
        fixture.render(&input);
        assert_eq!(modified(&bridge_path), bridge_time);
        conn.execute("INSERT INTO steps VALUES (4, 23, NULL, NULL)", [])
            .unwrap();
        add_step(&conn, 5, fixture.now_ms - 1000, 100000, 0, 400, false);
        fixture.render(&input);
        check(base_requests + 2, base_output + 101700, 0);
        conn.execute("INSERT INTO steps VALUES (6, 132, 2, NULL)", [])
            .unwrap();
        fixture.render(&input);
        check(base_requests + 2, base_output + 101700, 0);
        conn.execute(
            "UPDATE steps SET status = 3, metadata = ?1 WHERE idx = 2",
            [encode_step(fixture.now_ms - 3000, 100000, 0, 200, false)],
        )
        .unwrap();
        let text = fixture.render(&input);
        assert!(text.contains("200 tok/s"), "{text}");
        check(base_requests + 3, base_output + 201900, base_requests);
        if prefix {
            assert!(
                text.contains("missed 100k") && !text.contains("just missed"),
                "{text}"
            );
        }
    }
}

#[test]
fn empty_platform_home_skips_writes_and_valid_home_resolves_ccline() {
    let fixture = Fixture::new();
    let conn = fixture.database(false);
    add_step(&conn, 1, fixture.now_ms - 1000, 100, 900, 100, false);
    let input = fixture.input("Gemini Fixture");
    let mut command = fixture.command();
    #[cfg(windows)]
    command.env("USERPROFILE", "").env("HOME", &fixture.home);
    #[cfg(not(windows))]
    command.env("HOME", "");
    let mut child = command.spawn().unwrap();
    serde_json::to_writer(child.stdin.take().unwrap(), &input).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
    assert!(!fixture.ccline.join("state/agy").exists());
    assert!(!fixture.ccline.join("bridge").exists());
    let text = fixture.render(&input);
    assert!(text.contains("50 tok/s"));
    assert!(fixture.ccline.join("bridge/fixture-session.json").exists());
}

#[test]
fn tool_wal_update_preserves_bridge_then_append_and_tail_rewind_recalculate() {
    let fixture = Fixture::new();
    let conn = fixture.database(true);
    add_step(&conn, 1, fixture.now_ms - 10000, 1000, 99000, 100, false);
    add_step(&conn, 3, fixture.now_ms - 8000, 1000, 99000, 100, false);
    let input = fixture.input("Gemini Fixture");
    assert!(fixture.render(&input).contains("99% hit"));
    let bridge = fixture.ccline.join("bridge/fixture-session.json");
    let bridge_time = modified(&bridge);
    conn.execute("INSERT INTO steps VALUES (5, 132, 2, NULL)", [])
        .unwrap();
    assert!(fixture.render(&input).contains("99% hit"));
    assert_eq!(modified(&bridge), bridge_time);
    assert!(fixture.render(&input).contains("99% hit"));
    assert_eq!(modified(&bridge), bridge_time);
    add_step(&conn, 6, fixture.now_ms - 5000, 100000, 0, 200, false);
    let text = fixture.render(&input);
    assert!(
        text.contains("100 tok/s") && text.contains("66% hit"),
        "{text}"
    );
    conn.execute("UPDATE steps SET status = 5 WHERE idx = 6", [])
        .unwrap();
    let text = fixture.render(&input);
    assert!(
        text.contains("50 tok/s") && text.contains("99% hit"),
        "{text}"
    );
    conn.execute("DELETE FROM steps WHERE idx = 3", []).unwrap();
    let text = fixture.render(&input);
    assert!(
        text.contains("50 tok/s") && !text.contains("% hit"),
        "{text}"
    );
    conn.execute("DELETE FROM steps", []).unwrap();
    let text = fixture.render(&input);
    assert!(!text.contains("tok/s") && !text.contains("% hit"), "{text}");
    assert!(read_json(&bridge)["turn"].is_null());
}

#[test]
fn large_new_input_small_loss_and_compaction_are_not_misses() {
    let fixture = Fixture::new();
    let conn = fixture.database(true);
    let input = fixture.input("Gemini Fixture");
    for (idx, age, input_tokens, cached) in [
        (1, 12000, 5000, 95000),
        (2, 10000, 120000, 100000),
        (3, 0, 0, 0),
        (4, 8000, 5000, 45000),
        (5, 7000, 52000, 0),
        (6, 6000, 20000, 200000),
        (7, 0, 0, 0),
        (8, 4000, 120000, 0),
        (9, 3000, 4000, 500000),
        (10, 2000, 24000, 0),
    ] {
        if age == 0 {
            let status = if idx == 3 { 2 } else { 3 };
            conn.execute("INSERT INTO steps VALUES (?1, 23, ?2, NULL)", [idx, status])
                .unwrap();
            continue;
        }
        let finished = fixture.now_ms - age;
        add_step(&conn, idx, finished, input_tokens, cached, 100, false);
        assert!(!fixture.render(&input).contains("missed"));
    }
}

#[test]
fn miss_uses_lost_prefix_and_consecutive_cold_turn_does_not_repeat_it() {
    let fixture = Fixture::new();
    let conn = fixture.database(true);
    let finished = fixture.now_ms - 400000;
    add_step(&conn, 1, finished, 10000, 1190000, 100, false);
    add_step(&conn, 2, fixture.now_ms - 300000, 1500000, 0, 100, false);
    add_step(&conn, 3, fixture.now_ms - 1000, 1600000, 0, 100, false);
    let text = fixture.render(&fixture.input("Claude Fixture"));
    assert!(text.contains("5m ago missed 1.2M"), "{text}");
    assert!(
        text.lines().nth(1).unwrap().contains("75%")
            && text.lines().nth(1).unwrap().contains("90%")
    );
    let saved = read_json(fixture.ccline.join("state/sessions/fixture-session.json"));
    assert_eq!(saved["last_input"]["prompt_cache"]["misses"], 1);
    add_step(&conn, 4, fixture.now_ms, 0, 0, 100, false);
    assert!(fixture
        .render(&fixture.input("Gemini Fixture"))
        .contains("5m ago missed 1.2M"));
}

#[test]
fn closed_wal_malformed_and_oversized_rows_keep_the_boundary() {
    let fixture = Fixture::new();
    let conn = fixture.database(true);
    add_step(&conn, 1, fixture.now_ms - 1000, 100, 900, 100, false);
    add_raw_step(&conn, 2, vec![0x0a, 5, 1]);
    add_step(&conn, 19, fixture.now_ms, 10_000_001, 900, 100, false);
    let mut oversized = encode_step(fixture.now_ms, 100, 900, 900, false);
    oversized.extend(std::iter::repeat_n([0x50, 0], 524288).flatten());
    add_raw_step(&conn, 20, oversized);
    conn.execute(
        "INSERT INTO steps VALUES (21, 14, 3, ?1), (22, 15, 1, ?1)",
        [encode_step(fixture.now_ms, 100, 900, 900, false)],
    )
    .unwrap();
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .unwrap();
    drop(conn);
    let original_db = fixture.conversations.join("fixture-session.db");
    let db = fixture.conversations.join("fixture.session.db");
    for suffix in ["wal", "shm"] {
        let path = fixture
            .conversations
            .join(format!("fixture-session.db-{suffix}"));
        if path.exists() {
            remove_fixture_path(&path);
        }
    }
    assert_eq!(&fs::read(&original_db).unwrap()[18..20], &[2, 2]);
    fs::rename(&original_db, &db).unwrap();
    let wal = fixture.conversations.join("fixture.session.db-wal");
    let shm = fixture.conversations.join("fixture.session.db-shm");
    let mut input = fixture.input("Gemini Fixture");
    input["session_id"] = json!("fixture.session");
    #[cfg(unix)]
    let check_permissions = can_test_permissions();
    #[cfg(unix)]
    if check_permissions {
        fs::set_permissions(&fixture.conversations, fs::Permissions::from_mode(0o555)).unwrap();
    }
    let text = fixture.render(&input);
    #[cfg(unix)]
    fs::set_permissions(&fixture.conversations, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(text.contains("50 tok/s") && text.contains("1.2s"));
    let bridge = fixture.ccline.join("bridge/fixturesession.json");
    assert_eq!(read_json(&bridge)["turn"]["output_tokens"], 100);
    assert_eq!(read_json(&bridge)["turn"]["ttft_ms"], 1250);
    let saved = read_json(fixture.ccline.join("state/sessions/fixturesession.json"));
    assert_eq!(saved["last_input"]["prompt_cache"]["requests"], 1);
    assert!(!wal.exists());
    assert!(!shm.exists());
    fs::write(&wal, []).unwrap();
    #[cfg(target_os = "macos")]
    if check_permissions {
        fs::write(&shm, []).unwrap();
        fs::set_permissions(&shm, fs::Permissions::from_mode(0o000)).unwrap();
    } else {
        fs::create_dir(&shm).unwrap();
    }
    #[cfg(not(target_os = "macos"))]
    fs::create_dir(&shm).unwrap();
    let shm_type = shm.metadata().unwrap().file_type();
    #[cfg(unix)]
    if check_permissions {
        fs::set_permissions(&fixture.conversations, fs::Permissions::from_mode(0o555)).unwrap();
    }
    let text = fixture.render(&input);
    #[cfg(unix)]
    fs::set_permissions(&fixture.conversations, fs::Permissions::from_mode(0o755)).unwrap();
    #[cfg(target_os = "macos")]
    if check_permissions {
        fs::set_permissions(&shm, fs::Permissions::from_mode(0o600)).unwrap();
    }
    assert!(text.contains("50 tok/s") && text.contains("1.2s"), "{text}");
    assert_eq!(wal.metadata().unwrap().len(), 0);
    assert_eq!(shm.metadata().unwrap().file_type(), shm_type);
    remove_fixture_path(&wal);
    fs::create_dir(&wal).unwrap();
    let text = fixture.render(&input);
    assert!(!text.contains("tok/s") && !text.contains("% hit"), "{text}");
    assert!(!bridge.exists());
    remove_fixture_path(&wal);
    remove_fixture_path(&shm);
    let conn = Connection::open(&db).unwrap();
    fixture.render(&input);
    assert_eq!(read_json(&bridge)["turn"]["output_tokens"], 100);
    conn.execute("INSERT INTO steps VALUES (23, 132, 2, NULL)", [])
        .unwrap();
    fixture.render(&input);
    assert_eq!(read_json(&bridge)["turn"]["output_tokens"], 100);
    conn.execute(
        "UPDATE steps SET metadata = ?1 WHERE idx = 20",
        [encode_step(fixture.now_ms, 100, 900, 900, false)],
    )
    .unwrap();
    let text = fixture.render(&input);
    assert!(
        text.contains("450 tok/s") && text.contains("90% hit"),
        "{text}"
    );
    assert_eq!(
        read_json(&bridge)["context"]["categories"][3]["tokens"],
        1200
    );
}

#[test]
fn failed_database_read_drops_saved_telemetry_and_never_uses_nonempty_wal_immutable() {
    let fixture = Fixture::new();
    let conn = fixture.database(true);
    add_step(&conn, 1, fixture.now_ms - 30000, 100, 900, 200, false);
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .unwrap();
    let input = fixture.input("Gemini Fixture");
    fixture.render(&input);
    conn.execute_batch("DROP TABLE steps;").unwrap();
    assert!(
        fixture
            .conversations
            .join("fixture-session.db-wal")
            .metadata()
            .unwrap()
            .len()
            > 0
    );
    let text = fixture.render(&input);
    assert!(!text.contains("tok/s") && !text.contains("% hit"), "{text}");
    assert!(!fixture.ccline.join("bridge/fixture-session.json").exists());
    let text = fixture.render(&input);
    assert!(!text.contains("tok/s") && !text.contains("% hit"), "{text}");
}

#[test]
fn busy_database_keeps_bridge_without_fabricating_prompt_cache() {
    let fixture = Fixture::new();
    let conn = fixture.database(false);
    add_step(&conn, 1, fixture.now_ms - 30000, 0, 100000, 100, false);
    add_step(&conn, 2, fixture.now_ms - 1000, 100000, 0, 100, false);
    drop(conn);
    let input = fixture.input("Gemini Fixture");
    assert!(fixture.render(&input).contains("50% hit"));
    let bridge = fixture.ccline.join("bridge/fixture-session.json");
    let before = fs::read(&bridge).unwrap();
    let bridge_time = modified(&bridge);
    // An empty WAL file selects the normal read path so SQLite checks the exclusive lock.
    fs::write(fixture.conversations.join("fixture-session.db-wal"), []).unwrap();
    // Before the exclusive lock starts, close the timestamp file handle.
    // On POSIX, when a process closes any descriptor for a file, it loses its fcntl locks on that file.
    fs::File::options()
        .write(true)
        .open(fixture.conversations.join("fixture-session.db"))
        .unwrap()
        .set_modified(SystemTime::now() + std::time::Duration::from_secs(1))
        .unwrap();
    let lock_conn = Connection::open(fixture.conversations.join("fixture-session.db")).unwrap();
    lock_conn.execute_batch("BEGIN EXCLUSIVE;").unwrap();
    let text = fixture.render(&input);
    assert!(!text.contains("% hit"), "{text}");
    assert!(text.contains("50 tok/s") && text.contains("1.2s"), "{text}");
    let after = fs::read(&bridge).unwrap();
    assert_eq!(after, before);
    assert_eq!(modified(&bridge), bridge_time);
    lock_conn.execute_batch("ROLLBACK;").unwrap();
    assert!(fixture.render(&input).contains("50% hit"));
}

#[test]
fn model_changes_and_missing_bridge_refresh() {
    let fixture = Fixture::new();
    let conn = fixture.database(false);
    add_step(&conn, 1, fixture.now_ms - 1000, 100, 900, 100, false);
    fixture.render(&fixture.input("Gemini Fixture"));
    let bridge = fixture.ccline.join("bridge/fixture-session.json");
    #[cfg(unix)]
    if can_test_permissions() {
        fs::set_permissions(bridge.parent().unwrap(), fs::Permissions::from_mode(0o555)).unwrap();
        fixture.render(&fixture.input("Claude Fixture"));
        fs::set_permissions(bridge.parent().unwrap(), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(read_json(&bridge)["turn"]["model"], "Gemini Fixture");
    }
    fixture.render(&fixture.input("Claude Fixture"));
    assert_eq!(read_json(&bridge)["turn"]["model"], "Claude Fixture");
    remove_fixture_path(&bridge);
    assert!(fixture
        .render(&fixture.input("Claude Fixture"))
        .contains("50 tok/s"));
    let stale_time = fixture.now_ms - 3_600_001;
    let mut stale_bridge = read_json(&bridge);
    stale_bridge["updated_at"] = json!(stale_time);
    fs::write(&bridge, stale_bridge.to_string()).unwrap();
    fixture.render(&fixture.input("Claude Fixture"));
    let refreshed = read_json(&bridge)["updated_at"].as_i64().unwrap();
    assert!(refreshed >= fixture.now_ms);
    let bridge_time = modified(&bridge);
    fixture.render(&fixture.input("Claude Fixture"));
    assert_eq!(modified(&bridge), bridge_time);
    for key in ["v", "session", "context", "turn"] {
        let mut invalid = read_json(&bridge);
        invalid[key] = Value::Null;
        fs::write(&bridge, invalid.to_string()).unwrap();
        fixture.render(&fixture.input("Claude Fixture"));
        assert!(!read_json(&bridge)[key].is_null());
    }
}

#[test]
fn session_path_boundary_and_cleaned_name_collisions() {
    let fixture = Fixture::new();
    let conn = fixture.database(false);
    add_step(&conn, 1, fixture.now_ms - 1000, 100, 900, 100, false);
    drop(conn);
    let db = fixture.conversations.join("fixture-session.db");
    fs::copy(&db, fixture.home.join("outside.db")).unwrap();
    #[cfg(unix)]
    for session in ["a\\b", "..\\x", "a:b", "nul.txt", "lPt9.log"] {
        fs::copy(&db, fixture.conversations.join(format!("{session}.db"))).unwrap();
    }
    assert!(fixture
        .render(&fixture.input("Gemini Fixture"))
        .contains("50 tok/s"));
    let outside = fixture.home.join("outside").to_string_lossy().into_owned();
    for session in [
        "../../../outside",
        &outside,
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
    ] {
        let mut input = fixture.input("Gemini Fixture");
        input["session_id"] = json!(session);
        assert!(!fixture.render(&input).contains("tok/s"));
    }
    fs::copy(&db, fixture.conversations.join("fixture-!session.db")).unwrap();
    fixture.render(&fixture.input("Gemini Fixture"));
    let mut input = fixture.input("Claude Fixture");
    input["session_id"] = json!("fixture-!session");
    fixture.render(&input);
    assert_eq!(
        read_json(fixture.ccline.join("bridge/fixture-session.json"))["session"],
        "fixture-!session"
    );
    let bridge_path = fixture.ccline.join("bridge/fixture-session.json");
    let mut wrong_session = read_json(&bridge_path);
    assert_eq!(wrong_session["session"], "fixture-!session");
    wrong_session["session"] = json!("fixture-session");
    fs::write(&bridge_path, wrong_session.to_string()).unwrap();
    fixture.render(&input);
    assert_eq!(read_json(&bridge_path)["session"], "fixture-!session");
    assert_eq!(read_json(&bridge_path)["turn"]["output_tokens"], 100);
}

#[test]
fn atomic_write_failures_remove_bridge_temporary_files() {
    let fixture = Fixture::new();
    let conn = fixture.database(false);
    add_step(&conn, 1, fixture.now_ms - 1000, 100, 900, 100, false);
    let target = fixture.ccline.join("bridge");
    fs::create_dir_all(&target).unwrap();
    fs::create_dir(target.join("fixture-session.json")).unwrap();
    let mut child = fixture.command().spawn().unwrap();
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
    fixture.render(&input);
    let context_bridge = read_json(&bridge);
    assert!(context_bridge.get("turn").is_none());
    let context = &context_bridge["context"];
    assert_eq!(context["used"], 120);
    assert_eq!(context["categories"][3]["tokens"], 35);
    drop(fixture.database(false));
    fixture.render(&input);
    assert!(read_json(&bridge)["turn"].is_null());
    let bridge_time = modified(&bridge);
    fixture.render(&input);
    assert_eq!(modified(&bridge), bridge_time);
    input["context_window"] = json!({"context_window_size": 524288, "used_percentage": 0});
    let text = fixture.render(&input);
    assert!(text.contains("0/524k") && !text.contains(" used"), "{text}");
    let context = read_json(&bridge)["context"].clone();
    assert_eq!(context["categories"].as_array().unwrap().len(), 3);
    assert_eq!(
        context["categories"][0],
        json!({"name": "Window", "kind": "used", "tokens": 524288})
    );
    assert_eq!(context["categories"][1]["tokens"], 0);
    remove_fixture_path(&fixture.conversations.join("fixture-session.db"));
    fixture.render(&input);
    assert!(bridge.exists());
    input["context_window"] = Value::Null;
    fixture.render(&input);
    assert!(!bridge.exists());
    for failure in ["corrupt", "directory", "unreadable", "wal-only"] {
        let fixture = Fixture::new();
        let conn = fixture.database(false);
        add_step(&conn, 1, fixture.now_ms, 100, 900, 100, false);
        drop(conn);
        let input = fixture.input("Gemini Fixture");
        assert!(fixture.render(&input).contains("50 tok/s"));
        let db = fixture.conversations.join("fixture-session.db");
        match failure {
            "corrupt" => fs::write(&db, b"not SQLite").unwrap(),
            "directory" => {
                remove_fixture_path(&db);
                fs::create_dir(&db).unwrap();
            }
            "wal-only" => {
                remove_fixture_path(&db);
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
        let text = fixture.render(&input);
        #[cfg(unix)]
        if failure == "unreadable" {
            fs::set_permissions(&db, fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert!(!text.contains("tok/s") && !text.contains("% hit"), "{text}");
        assert!(!fixture.ccline.join("bridge/fixture-session.json").exists());
    }
}

#[test]
fn claude_countdown_and_existing_fields_survive_missing_database() {
    let fixture = Fixture::new();
    let mut input = fixture.input("Claude Fixture (HIGH)");
    input["version"] = json!("2.1.258");
    input["prompt_cache"] = json!({"caching_observed": true, "requests": 5, "warm": true, "expires_at": fixture.now_ms / 1000 + 240, "hit_ratio": 0.8});
    input["rate_limits"] = json!({"five_hour": {"used_percentage": 9}});
    input["session_name"] = json!("Existing");
    input["cost"]["total_cost_usd"] = json!(1.25);
    input["context_window"]["total_output_tokens"] = json!(2000);
    let text = fixture.render(&input);
    assert!(text.contains("131k/524k · 133k used"), "{text}");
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
    let saved = read_json(fixture.ccline.join("state/sessions/fixture-session.json"));
    let saved = &saved["last_input"];
    assert!(saved.get("effort").is_none());
    assert_eq!(saved["rate_limits"]["five_hour"]["used_percentage"], 9);
    assert_eq!(saved["session_name"], "Existing");
    assert_eq!(saved["cost"]["total_cost_usd"], 1.25);
    assert!(!fixture.ccline.join("state/agy").exists());
    let mut fallback = fixture.input("Gemini Fixture");
    fallback["quota"]["gemini-5h"]["remaining_fraction"] = json!(1.1);
    fallback["quota"]["gemini-weekly"]["reset_in_seconds"] = json!(0);
    let text = fixture.render(&fallback);
    assert!(text.contains("75%") && text.contains("90%"));
}
