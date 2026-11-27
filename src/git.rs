//! Reads `.git` state for workspace metadata and caches PR/MR lookups without blocking foreground runs.
//!
//! Never spawns a `git` process. A detached self-reexecuted worker runs provider CLI
//! lookups while the foreground reads cached records only.
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const FNV_OFFSET: u64 = 0xcbf29ce484222325;

/// Repository identity and worktree facts for one checkout.
pub(crate) struct GitMetadata {
    checkout_root: PathBuf,
    pub(crate) branch: Option<String>,
    /// Linked-worktree facts, present only for a verified `<commondir>/worktrees/<id>` layout.
    pub(crate) worktree: Option<WorktreeInfo>,
    /// `origin` remote as `(host, owner, name)`. `owner` keeps GitLab subgroup path segments.
    pub(crate) repo: Option<(String, String, String)>,
    gitdir: PathBuf,
    commondir: PathBuf,
}

/// Verified linked-worktree metadata.
pub(crate) struct WorktreeInfo {
    pub(crate) name: String,
    pub(crate) path: PathBuf,
    pub(crate) branch: Option<String>,
    /// Present only for a non-bare main repository whose common directory is `.git`
    /// without `core.worktree` redirection.
    pub(crate) original_cwd: Option<PathBuf>,
    pub(crate) original_branch: Option<String>,
}

struct BranchState {
    /// FNV-1a token over head object ID, matching remote references, and `FETCH_HEAD` times.
    git_token: u64,
    has_remote_branch: bool,
}

fn read_line(path: &Path) -> Option<String> {
    let content = fs::read_to_string(path).ok()?;
    Some(content.trim_end_matches(['\n', '\r']).to_owned())
}

fn read_oid(path: &Path) -> Option<String> {
    read_line(path)?
        .split_whitespace()
        .next()
        .map(str::to_owned)
}

fn packed_entries(packed: &str) -> impl Iterator<Item = (&str, &str)> {
    packed
        .lines()
        .filter(|line| !line.starts_with('#') && !line.starts_with('^'))
        .filter_map(|line| line.split_once(' '))
}

/// Extracts `<branch>` from `ref: refs/heads/<branch>`, keeping inner slashes.
fn parse_head_branch(head: &str) -> Option<String> {
    let reference = head.strip_prefix("ref: refs/heads/")?;
    (!reference.is_empty() && !reference.contains(char::is_whitespace))
        .then(|| reference.to_owned())
}

/// Resolves a Git reference from loose files under `common` before `packed`.
fn resolve_ref(common: &Path, reference: &str, packed: &str) -> Option<String> {
    if let Some(oid) = read_oid(&common.join(reference)) {
        return Some(oid);
    }
    packed_entries(packed)
        .find(|(_, name)| *name == reference)
        .map(|(oid, _)| oid.to_owned())
}

fn fnv1a_with(bytes: &[u8], mut hash: u64) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn mtime_pair(path: &Path) -> (i64, u32) {
    match fs::metadata(path).and_then(|meta| meta.modified()) {
        Ok(time) => match time.duration_since(UNIX_EPOCH) {
            Ok(duration) => (duration.as_secs() as i64, duration.subsec_nanos()),
            Err(_) => (0, 0),
        },
        Err(_) => (0, 0),
    }
}

struct CoreConfig {
    bare: bool,
    has_worktree: bool,
    origin_url: Option<String>,
}

/// Scans `core.bare`, `core.worktree`, and `remote.origin.url` from git config text.
///
/// Section and key names ignore ASCII case while `"origin"` keeps case. Unquoted `#`/`;`
/// comments end a value, double quotes allow `\"`/`\\`, bare keys mean `true`, and the last
/// entry wins.
fn scan_core_config(content: &str) -> CoreConfig {
    enum Section {
        Other,
        Core,
        Origin,
    }
    let mut bare = false;
    let mut has_worktree = false;
    let mut origin_url = None;
    let mut section = Section::Other;
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(inner) = line
            .strip_prefix('[')
            .and_then(|l| l.split_once(']'))
            .map(|(head, _)| head.trim())
        {
            section = if inner.eq_ignore_ascii_case("core") {
                Section::Core
            } else if let Some((base, rest)) = inner.split_once(char::is_whitespace) {
                if base.eq_ignore_ascii_case("remote") && rest.trim() == "\"origin\"" {
                    Section::Origin
                } else {
                    Section::Other
                }
            } else {
                Section::Other
            };
            continue;
        }
        let (key, value) = match line.split_once('=') {
            Some((key, value)) => (key.trim().to_ascii_lowercase(), unquote_value(value)),
            None => (
                line.split_once(['#', ';'])
                    .map_or(line, |(key, _)| key)
                    .trim()
                    .to_ascii_lowercase(),
                "true".to_owned(),
            ),
        };
        match (&section, key.as_str()) {
            (Section::Core, "bare") => bare = config_bool(&value),
            (Section::Core, "worktree") => has_worktree = true,
            (Section::Origin, "url") => origin_url = Some(value),
            _ => {}
        }
    }
    CoreConfig {
        bare,
        has_worktree,
        origin_url,
    }
}

/// Evaluates Git boolean config syntax (`true`/`yes`/`on`/nonzero vs `false`/`no`/`off`/`0`/empty).
fn config_bool(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    if matches!(lower.as_str(), "true" | "yes" | "on") {
        return true;
    }
    if matches!(lower.as_str(), "false" | "no" | "off" | "") {
        return false;
    }
    lower.parse::<i64>().is_ok_and(|number| number != 0)
}

fn unquote_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.trim_start().chars();
    let mut in_quote = false;
    let mut end = 0;
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                in_quote = !in_quote;
                end = out.len();
            }
            '\\' if in_quote => {
                if let Some(next) = chars.next() {
                    out.push(next);
                    end = out.len();
                }
            }
            '#' | ';' if !in_quote => break,
            other => {
                out.push(other);
                if in_quote || !other.is_whitespace() {
                    end = out.len();
                }
            }
        }
    }
    out.truncate(end);
    out
}

/// Parses an `origin` URL (`http`/`https`/`ssh`/`git` or SCP-like `[user@]host:path`) into
/// `(host, owner, name)`, keeping GitLab subgroups and rejecting `file://`, local paths,
/// Windows drives, bracketed IPv6 literals, and invalid colon/port hosts.
fn parse_remote_url(url: &str) -> Option<(String, String, String)> {
    let url = url.trim();
    if url.is_empty() || url.starts_with("file://") || url.contains(['[', ']']) {
        return None;
    }
    let (host, path) = if let Some(scheme_at) = url.find("://") {
        let scheme = &url[..scheme_at];
        if !matches!(scheme, "http" | "https" | "ssh" | "git") {
            return None;
        }
        let authority_path = &url[scheme_at + 3..];
        let slash = authority_path.find('/')?;
        let authority = &authority_path[..slash];
        let hostport = authority.rsplit('@').next()?;
        let host = match hostport.split_once(':') {
            Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
                host
            }
            Some(_) => return None,
            None => hostport,
        };
        (host, &authority_path[slash + 1..])
    } else {
        // The SCP-like form requires `[user@]host:path` with no slash before `:`.
        let colon = url.find(':')?;
        let head = &url[..colon];
        if head.contains('/') || head.is_empty() {
            return None;
        }
        // Reject single-letter Windows drive prefixes even on Unix input.
        if head.len() == 1 && head.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
            return None;
        }
        let host = head.rsplit('@').next()?;
        if host.is_empty() {
            return None;
        }
        (host, &url[colon + 1..])
    };
    if host.is_empty() || host.contains(':') {
        return None;
    }
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, name) = path.rsplit_once('/')?;
    if owner.is_empty() || name.is_empty() {
        return None;
    }
    Some((host.to_owned(), owner.to_owned(), name.to_owned()))
}

struct GitLayout {
    gitdir: PathBuf,
    commondir: PathBuf,
    worktree_id: Option<String>,
    checkout_root: PathBuf,
}

/// Strips a Windows verbatim drive prefix (`\\?\`) while keeping `\\?\UNC\` paths intact.
fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    #[cfg(windows)]
    if let Some(raw) = path.to_str() {
        if let Some(stripped) = raw.strip_prefix(r"\\?\") {
            if !stripped.starts_with(r"UNC\") {
                return PathBuf::from(stripped);
            }
        }
    }
    path.to_path_buf()
}

/// Walks upward from `start` to the first `.git` directory or gitfile.
///
/// Canonicalizes gitfile, `commondir`, and backlink paths while keeping the caller's
/// checkout root spelling. Verifies linked worktrees via `<commondir>/worktrees/<id>` and
/// the backlink `gitdir` file.
fn find_layout(start: &Path) -> Option<GitLayout> {
    for dir in start.ancestors() {
        let marker = dir.join(".git");
        let Ok(meta) = fs::metadata(&marker) else {
            continue;
        };
        if meta.is_dir() {
            return Some(GitLayout {
                gitdir: marker.clone(),
                commondir: marker,
                worktree_id: None,
                checkout_root: dir.to_path_buf(),
            });
        }
        if meta.is_file() {
            let content = fs::read_to_string(&marker).ok()?;
            let target = content
                .trim_end_matches(['\n', '\r'])
                .strip_prefix("gitdir:")?
                .trim();
            if target.is_empty() {
                return None;
            }
            let gitdir = fs::canonicalize(dir.join(target)).ok()?;
            if !gitdir.is_dir() {
                return None;
            }
            let commondir = read_line(&gitdir.join("commondir"))
                .and_then(|raw| fs::canonicalize(gitdir.join(raw)).ok())
                .unwrap_or_else(|| gitdir.clone());
            let id = gitdir.file_name()?.to_str()?.to_owned();
            let parent_is_worktrees = gitdir
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|n| n == "worktrees");
            let backlink_matches = read_line(&gitdir.join("gitdir"))
                .and_then(|link| fs::canonicalize(gitdir.join(link)).ok())
                .zip(fs::canonicalize(&marker).ok())
                .is_some_and(|(a, b)| a == b);
            let verified = parent_is_worktrees
                && gitdir.parent().and_then(Path::parent) == Some(commondir.as_path())
                && backlink_matches;
            return Some(GitLayout {
                gitdir,
                commondir,
                worktree_id: verified.then_some(id),
                checkout_root: dir.to_path_buf(),
            });
        }
    }
    None
}

/// Reads workspace metadata from `.git` files without scanning references or `FETCH_HEAD`.
pub(crate) fn read_workspace_metadata(start_dir: &Path) -> Option<GitMetadata> {
    let layout = find_layout(start_dir)?;
    let head = read_line(&layout.gitdir.join("HEAD"))?;
    let branch = parse_head_branch(&head);

    let config =
        scan_core_config(&fs::read_to_string(layout.commondir.join("config")).unwrap_or_default());
    let worktree = layout.worktree_id.as_ref().map(|id| {
        let original = (!config.bare
            && !config.has_worktree
            && layout.commondir.file_name().is_some_and(|n| n == ".git"))
        .then(|| {
            let cwd = layout.commondir.parent().map(strip_verbatim_prefix);
            let branch =
                read_line(&layout.commondir.join("HEAD")).and_then(|head| parse_head_branch(&head));
            (cwd, branch)
        });
        let (original_cwd, original_branch) = original.unwrap_or((None, None));
        WorktreeInfo {
            name: id.clone(),
            path: layout.checkout_root.clone(),
            branch: branch.clone(),
            original_cwd,
            original_branch,
        }
    });

    let repo = config.origin_url.as_deref().and_then(parse_remote_url);

    Some(GitMetadata {
        checkout_root: layout.checkout_root,
        branch,
        worktree,
        repo,
        gitdir: layout.gitdir,
        commondir: layout.commondir,
    })
}

/// Scans branch references and `FETCH_HEAD` times for PR cache freshness.
///
/// Reads `packed-refs` at most once (returning `None` on non-`NotFound` I/O errors so
/// unreadable files never produce false permanent `none` records). Loose references take
/// precedence over packed entries. Excludes `packed-refs` modification time so unrelated
/// repacks do not invalidate the token.
fn read_branch_state(gitdir: &Path, commondir: &Path, branch: &str) -> Option<BranchState> {
    let packed_bytes = match fs::read(commondir.join("packed-refs")) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(_) => return None,
    };
    let packed = String::from_utf8_lossy(&packed_bytes);
    let head_oid = resolve_ref(commondir, &format!("refs/heads/{branch}"), &packed);
    // Match only `refs/remotes/<single-component-remote>/<branch>`. Loose entries insert
    // first so packed entries fill vacant slots only.
    let mut remotes: BTreeMap<String, String> = BTreeMap::new();
    let loose_root = commondir.join("refs/remotes");
    if let Ok(entries) = fs::read_dir(&loose_root) {
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if !file_type.is_dir() {
                continue;
            }
            let Some(remote) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if let Some(oid) = read_oid(&entry.path().join(branch)) {
                remotes.insert(format!("refs/remotes/{remote}/{branch}"), oid);
            }
        }
    }
    for (oid, name) in packed_entries(&packed) {
        let Some(rest) = name.strip_prefix("refs/remotes/") else {
            continue;
        };
        let Some((remote, remote_branch)) = rest.split_once('/') else {
            continue;
        };
        if !remote.is_empty() && remote_branch == branch {
            remotes
                .entry(name.to_owned())
                .or_insert_with(|| oid.to_owned());
        }
    }

    let mut token = FNV_OFFSET;
    if let Some(oid) = &head_oid {
        token = fnv1a_with(oid.as_bytes(), token);
    }
    for (name, oid) in &remotes {
        token = fnv1a_with(name.as_bytes(), token);
        token = fnv1a_with(oid.as_bytes(), token);
    }
    for dir in [Some(gitdir), (gitdir != commondir).then_some(commondir)]
        .into_iter()
        .flatten()
    {
        let (sec, nanos) = mtime_pair(&dir.join("FETCH_HEAD"));
        token = fnv1a_with(&sec.to_le_bytes(), token);
        token = fnv1a_with(&nanos.to_le_bytes(), token);
    }
    Some(BranchState {
        git_token: token,
        has_remote_branch: !remotes.is_empty(),
    })
}

/// Computes the 16-hex-digit user hash from `home`, falling back to `USER`/`USERNAME` or `"default"`.
fn user_hash(home: Option<&Path>) -> String {
    let hash = home
        .map(|path| fnv1a_with(path.as_os_str().as_encoded_bytes(), FNV_OFFSET))
        .or_else(|| {
            ["USER", "USERNAME"].into_iter().find_map(|key| {
                let value = std::env::var_os(key)?;
                (!value.is_empty()).then(|| fnv1a_with(value.as_encoded_bytes(), FNV_OFFSET))
            })
        });
    match hash {
        Some(hash) => format!("{hash:016x}"),
        None => "default".to_owned(),
    }
}

fn is_valid_dir(meta: &fs::Metadata, mode: u32) -> bool {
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

/// Verifies or creates one real non-symlink directory with the required Unix mode.
///
/// Rejects symlinks, non-directories, and group/world-accessible `0o700` directories.
/// Tolerates concurrent `AlreadyExists` races by verifying the resulting entry.
fn ensure_dir(path: &Path, mode: u32) -> Option<PathBuf> {
    match fs::symlink_metadata(path) {
        Ok(meta) => return is_valid_dir(&meta, mode).then(|| path.to_path_buf()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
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
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(_) => return None,
    }
    let meta = fs::symlink_metadata(path).ok()?;
    is_valid_dir(&meta, mode).then(|| path.to_path_buf())
}

/// Verifies and returns `<temp_dir>/agy-ccline/pr/<user_hash>` (`0o1777` shared parents, `0o700` leaf on Unix).
fn cache_dir(home: Option<&Path>) -> Option<PathBuf> {
    let temp = std::env::temp_dir();
    let root = ensure_dir(&temp.join("agy-ccline"), 0o1777)?;
    let pr = ensure_dir(&root.join("pr"), 0o1777)?;
    ensure_dir(&pr.join(user_hash(home)), 0o700)
}

#[derive(Clone, Copy)]
enum Provider {
    GitHub,
    GitLab,
}

impl Provider {
    fn for_host(host: &str) -> Option<Provider> {
        let bytes = host.as_bytes();
        let ends_ci = |suffix: &[u8]| {
            bytes
                .len()
                .checked_sub(suffix.len())
                .is_some_and(|start| bytes[start..].eq_ignore_ascii_case(suffix))
        };
        let starts_ci = |prefix: &[u8]| {
            bytes
                .get(..prefix.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
        };
        if bytes.eq_ignore_ascii_case(b"github.com")
            || ends_ci(b".github.com")
            || starts_ci(b"github.")
        {
            Some(Provider::GitHub)
        } else if bytes.eq_ignore_ascii_case(b"gitlab.com")
            || ends_ci(b".gitlab.com")
            || starts_ci(b"gitlab.")
        {
            Some(Provider::GitLab)
        } else {
            None
        }
    }

    fn cli(self) -> &'static str {
        match self {
            Provider::GitHub => "gh",
            Provider::GitLab => "glab",
        }
    }

    fn tag(self) -> &'static str {
        match self {
            Provider::GitHub => "github",
            Provider::GitLab => "gitlab",
        }
    }
}

struct Identity<'a> {
    provider: Provider,
    host: &'a str,
    owner: &'a str,
    name: &'a str,
    branch: &'a str,
}

impl<'a> Identity<'a> {
    fn from_meta(meta: &'a GitMetadata) -> Option<Self> {
        let branch = meta.branch.as_deref()?;
        let (host, owner, name) = meta.repo.as_ref()?;
        let provider = Provider::for_host(host)?;
        Some(Self {
            provider,
            host,
            owner,
            name,
            branch,
        })
    }

    fn key(&self) -> String {
        // Length prefixes prevent collisions across concatenated fields.
        let mut hash = FNV_OFFSET;
        for part in [
            self.provider.tag(),
            self.host,
            self.owner,
            self.name,
            self.branch,
        ] {
            hash = fnv1a_with(&(part.len() as u64).to_le_bytes(), hash);
            hash = fnv1a_with(part.as_bytes(), hash);
        }
        format!("{hash:016x}")
    }
}

struct CacheRecord {
    git_token: u64,
    state: String,
    refresh_at: u64,
    pr: Option<Value>,
}

/// Parses a cache file when its schema version, identity, and `open`/`pr` invariant match.
fn read_record(path: &Path, identity: &Identity) -> Option<CacheRecord> {
    let content = fs::read_to_string(path).ok()?;
    let mut value: Value = serde_json::from_str(&content).ok()?;
    if value.get("v").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    let matches = value.get("provider").and_then(Value::as_str) == Some(identity.provider.tag())
        && value.get("host").and_then(Value::as_str) == Some(identity.host)
        && value.get("owner").and_then(Value::as_str) == Some(identity.owner)
        && value.get("name").and_then(Value::as_str) == Some(identity.name)
        && value.get("branch").and_then(Value::as_str) == Some(identity.branch);
    if !matches {
        return None;
    }
    let git_token = value.get("git_token").and_then(Value::as_u64)?;
    let state = value.get("state").and_then(Value::as_str)?.to_owned();
    if !matches!(state.as_str(), "open" | "none" | "unavailable" | "error") {
        return None;
    }
    let refresh_at = value.get("refresh_at").and_then(Value::as_u64)?;
    let pr = value
        .get_mut("pr")
        .map(Value::take)
        .filter(|pr| pr.is_object());
    if state == "open" && pr.is_none() {
        return None;
    }
    Some(CacheRecord {
        git_token,
        state,
        refresh_at,
        pr,
    })
}

/// Checks whether a cache record requires a refresh.
///
/// Missing records refresh at once. `unavailable` and `error` wait for `refresh_at`.
/// Live records (`open`, `none`) refresh on expiry or a changed `git_token`.
fn needs_refresh(
    record: Option<&CacheRecord>,
    now: u64,
    git_token: impl FnOnce() -> Option<u64>,
) -> bool {
    let Some(record) = record else {
        return true;
    };
    match record.state.as_str() {
        "unavailable" | "error" => now >= record.refresh_at,
        _ => now >= record.refresh_at || git_token().is_some_and(|token| record.git_token != token),
    }
}

fn open_lock(cache_dir: &Path, key: &str) -> Option<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(cache_dir.join(format!("{key}.lock")))
        .ok()
}

/// Returns a cached `open` PR without blocking on network or CLI calls.
///
/// Validates branch, repository, and provider before touching the cache directory. Probes
/// `<hash>.lock` without blocking and spawns a detached worker on miss or refresh. The worker
/// enforces mutual exclusion with `try_lock`.
pub(crate) fn resolve_pr(git_meta: &GitMetadata, home: Option<&Path>, now: u64) -> Option<Value> {
    let identity = Identity::from_meta(git_meta)?;
    let cache_dir = cache_dir(home)?;
    let key = identity.key();
    let cache_path = cache_dir.join(format!("{key}.json"));
    let record = read_record(&cache_path, &identity);
    let refresh = needs_refresh(record.as_ref(), now, || {
        read_branch_state(&git_meta.gitdir, &git_meta.commondir, identity.branch)
            .map(|state| state.git_token)
    });
    if refresh {
        if let Some(probe) = open_lock(&cache_dir, &key) {
            if probe.try_lock().is_ok() {
                drop(probe);
                spawn_worker(&cache_dir, git_meta, &identity);
            }
        }
    }
    record.filter(|r| r.state == "open").and_then(|r| r.pr)
}

/// Starts the current executable as a detached worker with null `stdin`/`stdout`/`stderr`.
fn spawn_worker(cache_dir: &Path, git_meta: &GitMetadata, identity: &Identity) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut command = Command::new(exe);
    command
        .arg(cache_dir.as_os_str())
        .arg(git_meta.checkout_root.as_os_str())
        .arg(identity.branch)
        .env("AGY_CCLINE_PR_WORKER", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW | DETACHED_PROCESS.
        command.creation_flags(0x08000000 | 0x00000008);
    }
    let _ = command.spawn();
}

struct CliOutput {
    /// Exit code, or `None` when the child timed out or a pipe never closed.
    status: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// Runs one provider CLI non-interactively with null `stdin` and a 10-second deadline
/// (1, 2, 4, 8 ms poll backoff capped at 25 ms).
///
/// When `capture_output` is false, `stdout`/`stderr` go to null so authentication tokens
/// never enter process memory. When true, both pipes drain into 64 KiB caps and missing EOF
/// within 200 ms after exit yields `status: None`.
fn run_cli(command: &mut Command, capture_output: bool) -> Result<CliOutput, std::io::Error> {
    command.stdin(Stdio::null());
    if capture_output {
        command.stdout(Stdio::piped());
        command.stderr(Stdio::piped());
    } else {
        command.stdout(Stdio::null());
        command.stderr(Stdio::null());
    }
    command.env_remove("AGY_CCLINE_PR_WORKER");
    command.env("NO_COLOR", "1");
    command.env("GH_PROMPT_DISABLED", "1");
    command.env("GH_NO_UPDATE_NOTIFIER", "1");
    command.env("GLAB_CHECK_UPDATE", "false");
    let mut child = command.spawn()?;

    let (out_rx, err_rx) = if capture_output {
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (out_tx, out_rx) = mpsc::sync_channel(1);
        let (err_tx, err_rx) = mpsc::sync_channel(1);
        thread::spawn(move || capture_pipe(stdout, out_tx));
        thread::spawn(move || capture_pipe(stderr, err_tx));
        (Some(out_rx), Some(err_rx))
    } else {
        (None, None)
    };

    let start = Instant::now();
    let deadline = start + Duration::from_secs(10);
    let mut poll_ms = 1;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status.code().unwrap_or(-1)),
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                let remaining = deadline.saturating_duration_since(now);
                thread::sleep(Duration::from_millis(poll_ms).min(remaining));
                poll_ms = (poll_ms * 2).min(25);
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };

    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    if status.is_none() {
        // Skip the drain wait after a timeout or poll error.
        return Ok(CliOutput {
            status,
            stdout,
            stderr,
        });
    }
    let mut missing_eof = false;
    if let (Some(out_rx), Some(err_rx)) = (out_rx, err_rx) {
        // A descendant can inherit the pipes and hold them open. Bound the drain so
        // the worker never hangs or holds the lock indefinitely.
        let drain_budget =
            Duration::from_millis(200).min(deadline.saturating_duration_since(Instant::now()));
        let drain_deadline = Instant::now() + drain_budget;
        for (rx, buffer) in [(out_rx, &mut stdout), (err_rx, &mut stderr)] {
            let remaining = drain_deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(remaining) {
                Ok(bytes) => *buffer = bytes,
                Err(mpsc::RecvTimeoutError::Timeout) => missing_eof = true,
                Err(mpsc::RecvTimeoutError::Disconnected) => {}
            }
        }
    }
    Ok(CliOutput {
        status: if missing_eof { None } else { status },
        stdout,
        stderr,
    })
}

/// Captures up to 64 KiB from one pipe, then drains excess bytes to `io::sink()` so
/// verbose child output cannot deadlock on a full pipe.
fn capture_pipe(pipe: Option<impl Read>, tx: mpsc::SyncSender<Vec<u8>>) {
    let Some(mut pipe) = pipe else {
        return;
    };
    let mut buffer = Vec::new();
    let _ = pipe.by_ref().take(65536).read_to_end(&mut buffer);
    let _ = std::io::copy(&mut pipe, &mut std::io::sink());
    let _ = tx.send(buffer);
}

/// Runs the offline CLI install and authentication precheck with null stdio.
fn precheck(provider: Provider, host: &str) -> bool {
    let mut command = Command::new(provider.cli());
    match provider {
        Provider::GitHub => {
            command.args(["auth", "token", "--no-refresh", "--hostname", host]);
        }
        Provider::GitLab => {
            command.args(["auth", "status", "--hostname", host]);
        }
    }
    run_cli(&mut command, false)
        .map(|output| output.status == Some(0))
        .unwrap_or(false)
}

/// Translates `gh pr view` output into `(state, pr)`.
///
/// Maps invalid or incomplete exit-zero JSON to `error`, and reserves `none` for a valid
/// non-open PR state or explicit no-PR stderr.
fn parse_github(status: i32, output: &CliOutput) -> (&'static str, Option<Value>) {
    if status == 0 {
        let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&output.stdout) else {
            return ("error", None);
        };
        let Some(state) = map.get("state").and_then(Value::as_str) else {
            return ("error", None);
        };
        if state != "OPEN" {
            return ("none", None);
        }
        let number = map.get("number").and_then(Value::as_u64).unwrap_or(0);
        let url = map.get("url").and_then(Value::as_str).unwrap_or("");
        if number == 0 || url.is_empty() {
            return ("error", None);
        }
        let review_state = if map.get("isDraft").and_then(Value::as_bool) == Some(true) {
            "draft"
        } else {
            match map.get("reviewDecision").and_then(Value::as_str) {
                Some("APPROVED") => "approved",
                Some("CHANGES_REQUESTED") => "changes_requested",
                _ => "pending",
            }
        };
        return (
            "open",
            Some(json!({"number": number, "url": url, "review_state": review_state})),
        );
    }
    if status == 4 {
        return ("unavailable", None);
    }
    let stderr_lower = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
    if status == 1 && stderr_lower.contains("no pull requests found") {
        return ("none", None);
    }
    ("error", None)
}

/// Translates `glab mr list` output into `(state, pr)`.
///
/// Maps invalid or incomplete exit-zero JSON (including missing or non-string `state`) to
/// `error`, and reserves `none` for an empty array or valid non-open MR state.
fn parse_gitlab(status: i32, output: &CliOutput) -> (&'static str, Option<Value>) {
    if status == 0 {
        let Ok(Value::Array(items)) = serde_json::from_slice::<Value>(&output.stdout) else {
            return ("error", None);
        };
        let Some(first) = items.first() else {
            return ("none", None);
        };
        let Some(map) = first.as_object() else {
            return ("error", None);
        };
        let Some(state) = map.get("state").and_then(Value::as_str) else {
            return ("error", None);
        };
        if state != "opened" {
            return ("none", None);
        }
        let number = map.get("iid").and_then(Value::as_u64).unwrap_or(0);
        let url = map.get("web_url").and_then(Value::as_str).unwrap_or("");
        if number == 0 || url.is_empty() {
            return ("error", None);
        }
        let mut pr = json!({"number": number, "url": url, "kind": "mr"});
        if map.get("draft").and_then(Value::as_bool) == Some(true) {
            pr["review_state"] = json!("draft");
        }
        return ("open", Some(pr));
    }
    let stderr_lower = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
    if stderr_lower.contains("401")
        || stderr_lower.contains("authentication")
        || stderr_lower.contains("glab auth login")
    {
        return ("unavailable", None);
    }
    ("error", None)
}

/// Runs the detached worker for `[cache_dir, checkout_root, branch]` after `argv[0]`.
///
/// Acquires `<hash>.lock` before scanning references so losing workers skip `packed-refs`,
/// and exits silently if branch, repository, or `git_token` changes during lookup.
pub(crate) fn run_pr_worker_from_args(args: impl Iterator<Item = OsString>) {
    let args: Vec<OsString> = args.skip(1).collect();
    if args.len() != 3 {
        return;
    }
    let cache_dir = PathBuf::from(&args[0]);
    let checkout_root = PathBuf::from(&args[1]);
    let branch = args[2].to_string_lossy().into_owned();
    if branch.is_empty() {
        return;
    }
    let Some(pre_meta) = read_workspace_metadata(&checkout_root) else {
        return;
    };
    let Some(identity) = Identity::from_meta(&pre_meta) else {
        return;
    };
    if identity.branch != branch {
        return;
    }
    let key = identity.key();
    let Some(lock) = open_lock(&cache_dir, &key) else {
        return;
    };
    if lock.try_lock().is_err() {
        return;
    }
    // Hold the lock until process exit.
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let cache_path = cache_dir.join(format!("{key}.json"));
    let record = read_record(&cache_path, &identity);
    let mut pre_state = None;
    let refresh = needs_refresh(record.as_ref(), now, || {
        let state = read_branch_state(&pre_meta.gitdir, &pre_meta.commondir, &branch)?;
        let token = state.git_token;
        pre_state = Some(state);
        Some(token)
    });
    if !refresh {
        return;
    }
    let Some(pre_state) =
        pre_state.or_else(|| read_branch_state(&pre_meta.gitdir, &pre_meta.commondir, &branch))
    else {
        return;
    };
    let publish = |git_token: u64, state: &str, refresh_at: u64, pr: Option<Value>| {
        let value = json!({
            "v": 1,
            "provider": identity.provider.tag(),
            "host": identity.host,
            "owner": identity.owner,
            "name": identity.name,
            "branch": identity.branch,
            "git_token": git_token,
            "state": state,
            "refresh_at": refresh_at,
            "pr": pr.unwrap_or(Value::Null),
        });
        let _ = crate::write_json_atomic(&cache_path, &value);
    };
    if !precheck(identity.provider, identity.host) {
        publish(pre_state.git_token, "unavailable", now + 3600, None);
        return;
    }
    let mut command = Command::new(identity.provider.cli());
    match identity.provider {
        Provider::GitHub => {
            command.args([
                "pr",
                "view",
                "--json",
                "number,url,state,isDraft,reviewDecision",
            ]);
        }
        Provider::GitLab => {
            command.args([
                "mr",
                "list",
                "--source-branch",
                &branch,
                "--per-page",
                "1",
                "-F",
                "json",
            ]);
        }
    }
    command.current_dir(&checkout_root);
    let output = run_cli(&mut command, true);
    // Abort publication when branch, repository, or branch token changed during lookup.
    let Some(post_meta) = read_workspace_metadata(&checkout_root) else {
        return;
    };
    if post_meta.branch.as_deref() != Some(branch.as_str())
        || post_meta.repo.as_ref() != pre_meta.repo.as_ref()
    {
        return;
    }
    let Some(post_state) = read_branch_state(&post_meta.gitdir, &post_meta.commondir, &branch)
    else {
        return;
    };
    if post_state.git_token != pre_state.git_token {
        return;
    }
    let (state, pr) = match output.ok().and_then(|out| out.status.map(|s| (s, out))) {
        Some((status, output)) => match identity.provider {
            Provider::GitHub => parse_github(status, &output),
            Provider::GitLab => parse_gitlab(status, &output),
        },
        None => ("error", None),
    };
    let refresh_at = match state {
        "open" => now + 300,
        "none" if post_state.has_remote_branch => now + 300,
        "none" => u64::MAX,
        "unavailable" => now + 3600,
        _ => now + 60,
    };
    publish(post_state.git_token, state, refresh_at, pr);
}
