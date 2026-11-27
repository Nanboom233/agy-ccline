//! Test-only stub binary (stdlib only) with two roles:
//! 1. Target statusline stub capturing `stdin`, `COLUMNS`, and forwarded arguments, optionally
//!    spawning a detached helper that keeps `stdout` open after exit.
//! 2. Mock `gh`/`glab` CLI when `STUB_CLI_RECORD_DIR` is set and `argv[0]` stem is `gh` or `glab`.
use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::exit;

/// Starts a detached helper with inherited `stdout` and null `stdin`/`stderr`.
fn spawn_detached_stdout_child(flag: &str) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let _ = std::process::Command::new(exe)
        .arg(flag)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::null())
        .spawn();
}

fn join_lines(items: impl Iterator<Item = String>) -> String {
    let mut out = String::new();
    for item in items {
        out.push_str(&item);
        out.push('\n');
    }
    out
}

fn cli_mock(args: &[OsString], label: &str) -> ! {
    let record_dir = PathBuf::from(std::env::var_os("STUB_CLI_RECORD_DIR").unwrap());
    fs::create_dir_all(&record_dir).ok();
    let serialized = join_lines(
        args.iter()
            .skip(1)
            .map(|arg| arg.to_string_lossy().into_owned()),
    );
    if let Ok(mut file) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(record_dir.join(format!("{label}.log")))
    {
        let _ = writeln!(file, "---");
        let _ = file.write_all(serialized.as_bytes());
    }
    let sleep_ms: u64 = std::env::var("STUB_CLI_SLEEP_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if sleep_ms > 0 {
        std::thread::sleep(std::time::Duration::from_millis(sleep_ms));
    }
    // `STUB_CLI_AUTH_EXIT` applies only to `auth` subcommands. `STUB_CLI_EXIT` applies to lookups.
    let is_auth = args.get(1).is_some_and(|arg| arg == "auth");
    let key = if is_auth {
        "STUB_CLI_AUTH_EXIT"
    } else {
        "STUB_CLI_EXIT"
    };
    let code: i32 = std::env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if let Some(path) = std::env::var_os("STUB_CLI_STDOUT_FILE") {
        if let Ok(bytes) = fs::read(path) {
            let _ = std::io::stdout().write_all(&bytes);
        }
    }
    if let Ok(text) = std::env::var("STUB_CLI_STDERR") {
        let _ = std::io::stderr().write_all(text.as_bytes());
    }
    exit(code);
}

fn main() {
    let args: Vec<OsString> = std::env::args_os().collect();
    // Detached child modes select on `argv[1]` instead of environment variables.
    match args.get(1).and_then(|a| a.to_str()) {
        // Hold inherited `stdout` open for 2 s before exiting.
        Some("--hold-child") => {
            std::thread::sleep(std::time::Duration::from_secs(2));
            exit(0);
        }
        // Write one byte every 25 ms for 400 ms before exiting.
        Some("--trickle-child") => {
            for _ in 0..16 {
                let _ = std::io::stdout().write_all(b"x");
                let _ = std::io::stdout().flush();
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            exit(0);
        }
        _ => {}
    }
    let invoked_as = args
        .first()
        .and_then(|arg0| std::path::Path::new(arg0).file_stem())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    if std::env::var_os("STUB_CLI_RECORD_DIR").is_some()
        && matches!(invoked_as.as_str(), "gh" | "glab")
    {
        cli_mock(&args, &invoked_as);
    }
    let mut capture: Option<PathBuf> = None;
    let mut env_columns: Option<PathBuf> = None;
    let mut env_worker: Option<PathBuf> = None;
    let mut args_out: Option<PathBuf> = None;
    let mut out: Option<String> = None;
    let mut exit_code: i32 = 0;
    let mut hold_stdout = false;
    let mut trickle_stdout = false;
    let mut skip_stdin = false;
    let mut positional: Vec<OsString> = Vec::new();
    let mut iter = args.iter().skip(1);
    while let Some(arg) = iter.next() {
        match arg.to_str() {
            Some("--capture") => capture = iter.next().map(PathBuf::from),
            Some("--env-columns") => env_columns = iter.next().map(PathBuf::from),
            Some("--env-worker") => env_worker = iter.next().map(PathBuf::from),
            Some("--args") => args_out = iter.next().map(PathBuf::from),
            Some("--out") => out = iter.next().map(|v| v.to_string_lossy().into_owned()),
            Some("--exit") => {
                exit_code = iter
                    .next()
                    .and_then(|v| v.to_string_lossy().parse().ok())
                    .unwrap_or(0);
            }
            Some("--hold-stdout") => hold_stdout = true,
            Some("--trickle-stdout") => trickle_stdout = true,
            Some("--skip-stdin") => skip_stdin = true,
            _ => positional.push(arg.clone()),
        }
    }
    let mut stdin = Vec::new();
    if !skip_stdin {
        let _ = std::io::stdin().lock().read_to_end(&mut stdin);
    }
    if let Some(path) = capture {
        let _ = fs::write(path, &stdin);
    }
    if let Some(path) = env_columns {
        let columns = std::env::var("COLUMNS").unwrap_or_default();
        let _ = fs::write(path, columns);
    }
    if let Some(path) = env_worker {
        let value = match std::env::var_os("AGY_CCLINE_PR_WORKER") {
            Some(value) => format!("present:{}", value.to_string_lossy()),
            None => "absent".to_owned(),
        };
        let _ = fs::write(path, value);
    }
    if let Some(path) = args_out {
        let serialized = join_lines(
            positional
                .iter()
                .map(|arg| arg.to_string_lossy().into_owned()),
        );
        let _ = fs::write(path, serialized);
    }
    if let Some(text) = out {
        print!("{text}");
        let _ = std::io::stdout().flush();
    }
    if hold_stdout {
        spawn_detached_stdout_child("--hold-child");
    }
    if trickle_stdout {
        spawn_detached_stdout_child("--trickle-child");
    }
    exit(exit_code);
}
