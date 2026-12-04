//! In-memory virtual Claude transcript hook for wrapped Node.js targets.
//!
//! Packs synthetic `.jsonl` transcript records into `AGY_CLAUDE_HOOK_PAYLOAD`.
//! Injects a read-only `node:fs` overlay through `NODE_OPTIONS` so nothing touches disk.
use serde_json::json;
use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Session facts that [`prepare()`] turns into a virtual Claude transcript.
pub(crate) struct HookInput<'a> {
    /// Upstream session identifier, when present.
    pub(crate) session_id: Option<&'a str>,
    /// Non-empty display session title, when present.
    pub(crate) session_name: Option<&'a str>,
    /// Non-empty current working directory that derives the Claude project slug.
    pub(crate) cwd: Option<&'a str>,
    /// Model label for assistant transcript records.
    pub(crate) model: Option<&'a str>,
    /// Home directory path from `HOME` or `USERPROFILE`.
    pub(crate) home: Option<&'a Path>,
    /// Prior-turn `[input, output, cache creation, cache read]` tokens, when nonzero.
    pub(crate) prior_usage: Option<[u64; 4]>,
    /// Latest-turn `[input, output, cache creation, cache read]` tokens, when nonzero.
    pub(crate) latest_usage: Option<[u64; 4]>,
    /// Positive `[first_ms, last_ms]` across valid completed steps.
    pub(crate) step_time_bounds: Option<[i64; 2]>,
    /// Prior-turn cost in USD.
    pub(crate) prior_cost_usd: Option<f64>,
    /// Latest-turn or upstream session cost in USD.
    pub(crate) latest_cost_usd: Option<f64>,
    /// Current Unix time in milliseconds.
    pub(crate) now_ms: i64,
}

/// Prepared environment and transcript path for a zero-file hook.
pub(crate) struct HookPlan {
    /// Virtual Claude transcript path for the child process.
    pub(crate) transcript_path: String,
    /// Child `NODE_OPTIONS` value including the inline preload import.
    pub(crate) node_options: String,
    /// Child `AGY_CLAUDE_HOOK_PAYLOAD` JSON value.
    pub(crate) payload_env: String,
}

fn valid_session_id(session_id: &str) -> bool {
    !session_id.is_empty() && !session_id.contains(['/', '\\', ':', '.', '\0'])
}

fn project_slug(cwd: Option<&str>) -> String {
    let slug: String = cwd
        .unwrap_or_default()
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '-' {
                character
            } else {
                '-'
            }
        })
        .collect();
    if slug.is_empty() {
        "-agy".to_owned()
    } else {
        slug
    }
}

fn expand_config_entry(entry: &str, home: Option<&Path>) -> Option<PathBuf> {
    if entry == "~" {
        return home.map(Path::to_path_buf);
    }
    for prefix in ["~/", "~\\"] {
        if let Some(rest) = entry.strip_prefix(prefix) {
            return home.map(|home| home.join(rest));
        }
    }
    Some(PathBuf::from(entry))
}

fn normalize_path(path: PathBuf) -> PathBuf {
    let absolute = if path.is_absolute() {
        path
    } else {
        std::env::current_dir()
            .map(|current| current.join(&path))
            .unwrap_or(path)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    normalized
}

fn root_key(path: &Path) -> String {
    let key = path.to_string_lossy().into_owned();
    if cfg!(windows) {
        key.to_lowercase()
    } else {
        key
    }
}

fn deduplicate_roots(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut roots = Vec::new();
    for path in paths {
        if seen.insert(root_key(&path)) {
            roots.push(path);
        }
    }
    roots
}

fn canonical_alias(path: &Path) -> Option<PathBuf> {
    // Walk to the deepest existing ancestor, then re-attach the missing suffix.
    let mut suffix = PathBuf::new();
    for ancestor in path.ancestors() {
        match fs::canonicalize(ancestor) {
            Ok(existing) => return Some(normalize_path(existing.join(suffix))),
            Err(_) => suffix = PathBuf::from(ancestor.file_name()?).join(suffix),
        }
    }
    None
}

fn with_canonical_aliases(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    // Register each root's symlink-resolved alias for `fs.realpath` results.
    let mut roots = Vec::with_capacity(paths.len() * 2);
    for path in paths {
        let alias = canonical_alias(&path);
        roots.push(path);
        roots.extend(alias);
    }
    deduplicate_roots(roots)
}

fn config_roots(home: Option<&Path>) -> Option<(PathBuf, Vec<PathBuf>)> {
    let mut configured = Vec::new();
    if let Some(raw) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|value| !value.is_empty()) {
        for entry in raw
            .to_string_lossy()
            .split(',')
            .filter(|entry| !entry.is_empty())
        {
            if let Some(path) = expand_config_entry(entry, home) {
                configured.push(normalize_path(path));
            }
        }
    }
    if configured.is_empty() {
        let home = home?;
        let config_root = normalize_path(home.join(".config").join("claude"));
        let claude_root = normalize_path(home.join(".claude"));
        let roots = with_canonical_aliases(vec![config_root, claude_root.clone()]);
        return Some((claude_root, roots));
    }
    let roots = with_canonical_aliases(configured);
    let primary = roots.first().cloned()?;
    Some((primary, roots))
}

fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = u32::from(chunk[0]);
        let second = u32::from(*chunk.get(1).unwrap_or(&0));
        let third = u32::from(*chunk.get(2).unwrap_or(&0));
        let value = first << 16 | second << 8 | third;
        encoded.push(char::from(ALPHABET[(value >> 18) as usize & 0x3f]));
        encoded.push(char::from(ALPHABET[(value >> 12) as usize & 0x3f]));
        encoded.push(if chunk.len() > 1 {
            char::from(ALPHABET[(value >> 6) as usize & 0x3f])
        } else {
            '='
        });
        encoded.push(if chunk.len() > 2 {
            char::from(ALPHABET[value as usize & 0x3f])
        } else {
            '='
        });
    }
    encoded
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    // Clamp to positive 53-bit integers so JS Number represents fileIno exactly.
    let mut hash = 0xcbf29ce484222325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    (hash & ((1u64 << 53) - 1)).max(1)
}

fn merge_node_options(token: &str) -> String {
    let node_options = std::env::var_os("NODE_OPTIONS");
    let existing = node_options
        .as_deref()
        .map(|value| value.to_string_lossy())
        .unwrap_or_default();
    if existing.split_whitespace().any(|part| part == token) {
        return existing.into_owned();
    }
    if existing.trim().is_empty() {
        token.to_owned()
    } else {
        format!("{} {token}", existing.trim_end())
    }
}

/// Prepares a zero-file Node.js transcript overlay when valid session data exists.
pub(crate) fn prepare(input: HookInput<'_>) -> Option<HookPlan> {
    let session_id = input
        .session_id
        .filter(|session_id| valid_session_id(session_id))?;
    let summary = input
        .session_name
        .map(|name| name.chars().take(200).collect::<String>());
    let has_cost = input.prior_cost_usd.is_some() || input.latest_cost_usd.is_some();
    if input.prior_usage.is_none() && input.latest_usage.is_none() && !has_cost && summary.is_none()
    {
        return None;
    }
    let (primary_root, roots) = config_roots(input.home)?;
    let slug = project_slug(input.cwd);
    let file = format!("{session_id}.jsonl");
    let transcript = primary_root.join("projects").join(&slug).join(&file);
    let transcript_path = transcript.to_string_lossy().into_owned();
    let root_names: Vec<String> = roots
        .iter()
        .map(|root| root.to_string_lossy().into_owned())
        .collect();
    let model = input.model.filter(|model| !model.is_empty());
    // Expected Claude Code transcript schema version: 2.1.336.
    let assistant_line = |index: u8, timestamp_ms: i64, usage: [u64; 4], cost_usd: Option<f64>| {
        let mut line = json!({
            "type": "assistant",
            "timestamp": timestamp_ms,
            "sessionId": session_id,
            "version": "2.1.336",
            "isSidechain": false,
            "isApiErrorMessage": false,
            "requestId": format!("agy-req-{index}"),
            "message": {
                "id": format!("agy-msg-{index}"),
                "stop_reason": "end_turn",
                "usage": {
                    "input_tokens": usage[0],
                    "output_tokens": usage[1],
                    "cache_creation_input_tokens": usage[2],
                    "cache_read_input_tokens": usage[3],
                },
            },
        });
        if let Some(model) = model {
            line["message"]["model"] = json!(model);
        }
        if let Some(cwd) = input.cwd {
            line["cwd"] = json!(cwd);
        }
        if let Some(cost) = cost_usd {
            line["costUSD"] = json!(cost);
        }
        line
    };
    let mut records = Vec::with_capacity(3);
    if let Some(prior_usage) = input.prior_usage {
        records.push(assistant_line(
            0,
            input
                .step_time_bounds
                .map_or(input.now_ms, |[first, _]| first),
            prior_usage,
            input.prior_cost_usd,
        ));
    }
    let latest_usage = input.latest_usage.unwrap_or([0; 4]);
    let latest_ms = input
        .step_time_bounds
        .map_or(input.now_ms, |[_, last]| last);
    if input.latest_usage.is_some() || input.latest_cost_usd.is_some() {
        records.push(assistant_line(
            1,
            latest_ms,
            latest_usage,
            input.latest_cost_usd,
        ));
    }
    if let Some(summary) = summary {
        records.push(json!({"type": "summary", "summary": summary}));
    }
    let file_ino = hash_bytes(&serde_json::to_vec(&records).ok()?);

    let payload = json!({
        "roots": root_names,
        "slug": slug,
        "file": file,
        "records": records,
        "mtimeMs": latest_ms,
        "fileIno": file_ino,
    });
    let token = format!(
        "--import=data:text/javascript;base64,{}",
        base64_encode(PRELOAD_JS.as_bytes())
    );
    Some(HookPlan {
        transcript_path,
        node_options: merge_node_options(&token),
        payload_env: payload.to_string(),
    })
}

/// Embedded Node.js preload that provides the read-only virtual transcript overlay.
///
/// Guards against double installation with `Symbol.for('agy.claude.hook.v1')`, clones real `fs.Stats`
/// fields from `process.execPath`, and calls `syncBuiltinESMExports()` so ESM `fs` imports see patches.
const PRELOAD_JS: &str = r##"import fs from 'node:fs';
import fsp from 'node:fs/promises';
import nodePath from 'node:path';
import {Readable} from 'node:stream';
import {fileURLToPath} from 'node:url';
import {syncBuiltinESMExports} from 'node:module';

const GUARD = Symbol.for('agy.claude.hook.v1');
if (!globalThis[GUARD]) {
 try {
  const payload = JSON.parse(process.env.AGY_CLAUDE_HOOK_PAYLOAD || 'null');
  if (!payload || !Array.isArray(payload.roots) || payload.roots.length === 0 || !Array.isArray(payload.records)) {
   throw new Error('invalid hook payload');
  }
  const text = payload.records.map((record) => {
   const line = {...record};
   if (typeof line.timestamp === 'number') {
    line.timestamp = new Date(line.timestamp).toISOString();
   }
   return JSON.stringify(line);
  }).join('\n') + '\n';
  const bytes = Buffer.from(text, 'utf8');
  const mtimeMs = payload.mtimeMs;
  const ino = payload.fileIno;
  const isObj = (value) => value !== null && typeof value === 'object';
  const keyOf = (value) => process.platform === 'win32' ? value.toLowerCase() : value;
  const resolve = (value) => {
   if (value instanceof URL) {
    value = fileURLToPath(value);
   }
   if (Buffer.isBuffer(value)) {
    value = value.toString();
   }
   return typeof value === 'string' && value.length > 0 ? nodePath.resolve(value) : null;
  };
  const hashPath = (value) => {
   let hash = 0x811c9dc5;
   for (const byte of Buffer.from(value)) {
    hash = Math.imul(hash ^ byte, 0x01000193);
   }
   hash = (hash >>> 0) || 1;
   return hash === ino ? (hash === 1 ? 2 : hash - 1) : hash;
  };
  const files = new Map();
  const dirs = new Map();
  const entries = [];
  const ensureDir = (path) => {
   const key = keyOf(path);
   if (!dirs.has(key)) {
    dirs.set(key, {path, ino: hashPath(path)});
   }
  };
  const addEntry = (parentPath, name, isFile) => {
   const path = nodePath.join(parentPath, name);
   ensureDir(parentPath);
   entries.push({parentPath, name, isFile, path});
   if (isFile) {
    files.set(keyOf(path), path);
   } else {
    ensureDir(path);
   }
   return path;
  };
  for (const rootValue of payload.roots) {
   const rootPath = nodePath.resolve(rootValue);
   const projectsPath = addEntry(rootPath, 'projects', false);
   const projectPath = addEntry(projectsPath, payload.slug, false);
   addEntry(projectPath, payload.file, true);
  }
  const lookup = (target, fileOnly) => {
   const normalized = resolve(target);
   if (normalized === null) {
    return null;
   }
   const filePath = files.get(keyOf(normalized));
   if (filePath) {
    return {path: filePath, isFile: true, ino};
   }
   const dir = dirs.get(keyOf(normalized));
   return dir && fileOnly !== true ? {path: dir.path, isFile: false, ino: dir.ino} : null;
  };
  const isMissing = (error) => Boolean(error && (error.code === 'ENOENT' || error.code === 'ENOTDIR'));
  const makeErr = (Type, code, message) => Object.assign(new Type(message), {code});
  const encodingOf = (options) => typeof options === 'string' ? options : (isObj(options) && typeof options.encoding === 'string' ? options.encoding : null);
  const formatPath = (value, options) => encodingOf(options) === 'buffer' ? Buffer.from(value) : value;
  const formatData = (data, options) => {
   const encoding = encodingOf(options);
   return encoding ? data.toString(encoding) : Buffer.from(data);
  };
  const originalStatSync = fs.statSync;
  const createStats = (isFile, statIno, useBigInt) => {
   const stat = originalStatSync(process.execPath, useBigInt ? {bigint: true} : undefined);
   const convert = useBigInt ? BigInt : (value) => value;
   const size = isFile ? bytes.length : 0;
   const ms = useBigInt ? BigInt(Math.trunc(mtimeMs)) : mtimeMs;
   Object.assign(stat, {mode: convert(isFile ? 0o100644 : 0o40755), size: convert(size), ino: convert(statIno), nlink: convert(1), blocks: convert(Math.ceil(size / 512)), atimeMs: ms, mtimeMs: ms, ctimeMs: ms, birthtimeMs: ms});
   if (useBigInt) {
    const ns = ms * 1000000n;
    Object.assign(stat, {atimeNs: ns, mtimeNs: ns, ctimeNs: ns, birthtimeNs: ns});
   }
   const instant = stat.mtimeInstant === undefined ? undefined : globalThis.Temporal.Instant.fromEpochMilliseconds(Math.trunc(mtimeMs));
   if (instant !== undefined) {
    for (const prefix of ['atime', 'mtime', 'ctime', 'birthtime']) {
     Object.defineProperty(stat, `${prefix}Instant`, {value: instant, writable: true, configurable: true});
    }
   }
   return stat;
  };
  const createDirent = (child) => Object.assign(Object.create(fs.Dirent.prototype), {name: child.name, parentPath: child.parentPath, path: child.parentPath, isFile: () => child.isFile, isDirectory: () => !child.isFile});
  const MISSING = Symbol('missing');
  const virtualResult = (method, targetPath, args) => {
   const entry = lookup(targetPath, method === 'readFile');
   if (!entry) {
    return MISSING;
   }
   if (method === 'access') {
    const mode = typeof args[0] === 'number' ? args[0] : fs.constants.F_OK;
    const denied = entry.isFile ? fs.constants.W_OK | fs.constants.X_OK : fs.constants.W_OK;
    if ((mode & denied) !== 0) {
     throw makeErr(Error, 'EACCES', 'permission denied');
    }
    return undefined;
   }
   if (method === 'stat' || method === 'lstat') {
    const big = Boolean(isObj(args[0]) && args[0].bigint);
    return createStats(entry.isFile, entry.ino, big);
   }
   if (method === 'realpath') {
    return formatPath(entry.path, args[0]);
   }
   if (method === 'readFile') {
    return formatData(bytes, args[0]);
   }
   return MISSING;
  };
  const settleResult = (method, targetPath, args, error, result, undefOk) => {
   const useVirtual = error ? isMissing(error) : undefOk && result === undefined;
   if (!useVirtual) {
    if (error) {
     throw error;
    }
    return result;
   }
   const fallback = virtualResult(method, targetPath, args);
   if (fallback !== MISSING) {
    return fallback;
   }
   if (error) {
    throw error;
   }
   return result;
  };
  const wrapSync = (original, method, undefOk) => function patchedSync(targetPath, ...args) {
   let error;
   let result;
   try {
    result = original.apply(this, [targetPath, ...args]);
   } catch (caught) {
    error = caught;
   }
   return settleResult(method, targetPath, args, error, result, undefOk);
  };
  const finishCallback = (callback, produce) => {
   let failed = false;
   let value;
   try {
    value = produce();
   } catch (error) {
    failed = true;
    value = error;
   }
   callback(failed ? value : null, failed ? undefined : value);
  };
  const wrapCallback = (original, method, undefOk) => function patchedCallback(targetPath, ...args) {
   const last = args.length > 0 ? args[args.length - 1] : undefined;
   if (typeof last !== 'function') {
    return original.apply(this, [targetPath, ...args]);
   }
   const callback = args.pop();
   return original.call(this, targetPath, ...args, (error, result) => {
    finishCallback(callback, () => settleResult(method, targetPath, args, error, result, undefOk));
   });
  };
  const wrapPromise = (original, method, undefOk) => function patchedPromise(targetPath, ...args) {
   return original.apply(this, [targetPath, ...args]).then(
    (result) => settleResult(method, targetPath, args, null, result, undefOk),
    (error) => settleResult(method, targetPath, args, error, undefined, undefOk),
   );
  };
  const originalRealpathSyncNative = fs.realpathSync.native;
  const originalRealpathNative = fs.realpath.native;
  for (const [name, undefOk] of [['access', false], ['stat', true], ['lstat', true], ['realpath', false], ['readFile', false]]) {
   fs[`${name}Sync`] = wrapSync(fs[`${name}Sync`], name, undefOk);
   fs[name] = wrapCallback(fs[name], name, undefOk);
   fsp[name] = wrapPromise(fsp[name], name, undefOk);
  }
  if (originalRealpathSyncNative) {
   fs.realpathSync.native = wrapSync(originalRealpathSyncNative, 'realpath', false);
  }
  if (originalRealpathNative) {
   fs.realpath.native = wrapCallback(originalRealpathNative, 'realpath', false);
  }
  const originalExistsSync = fs.existsSync;
  fs.existsSync = function patchedExistsSync(targetPath) {
   return originalExistsSync.apply(this, arguments) || Boolean(lookup(targetPath, false));
  };
  const readdirOpts = (options) => {
   const encoding = encodingOf(options) ?? 'utf8';
   return {encoding, withFileTypes: Boolean(isObj(options) && options.withFileTypes), recursive: Boolean(isObj(options) && options.recursive)};
  };
  const entryName = (entry) => {
   if (typeof entry === 'string') {
    return entry;
   }
   if (Buffer.isBuffer(entry)) {
    return entry.toString('utf8');
   }
   const name = entry && entry.name;
   return typeof name === 'string' || Buffer.isBuffer(name) ? name.toString('utf8') : null;
  };
  const realKey = (entry, basePath, recursive) => {
   const name = entryName(entry);
   if (name === null) {
    return null;
   }
   if (!recursive || typeof entry === 'string' || Buffer.isBuffer(entry)) {
    return keyOf(name);
   }
   const parent = entry.parentPath || entry.path;
   if (typeof parent !== 'string' || parent.length === 0) {
    return keyOf(name);
   }
   return keyOf(nodePath.join(nodePath.relative(basePath, nodePath.resolve(parent)), name));
  };
  const formatEntry = (child, relative, options) => {
   const output = options.recursive ? relative : child.name;
   if (!options.withFileTypes) {
    return options.encoding === 'buffer' ? Buffer.from(output) : output;
   }
   const dirent = createDirent(child);
   if (options.encoding === 'buffer') {
    dirent.name = Buffer.from(child.name);
   }
   return dirent;
  };
  const mergeDirEntries = (dirPath, realEntries, options) => {
   const basePath = resolve(dirPath);
   if (basePath === null || !dirs.has(keyOf(basePath))) {
    return realEntries;
   }
   const merged = Array.isArray(realEntries) ? realEntries.slice() : [];
   const seen = new Set();
   for (const entry of merged) {
    const key = realKey(entry, basePath, options.recursive);
    if (key !== null) {
     seen.add(key);
    }
   }
   const baseKey = keyOf(basePath);
   const descendantPrefix = baseKey + nodePath.sep;
   for (const child of entries) {
    const direct = keyOf(child.parentPath) === baseKey;
    const descendant = keyOf(child.path).startsWith(descendantPrefix);
    if (!direct && !(options.recursive && descendant)) {
     continue;
    }
    const relative = nodePath.relative(basePath, child.path);
    const key = keyOf(options.recursive ? relative : child.name);
    if (!seen.has(key)) {
     seen.add(key);
     merged.push(formatEntry(child, relative, options));
    }
   }
   return merged;
  };
  const mergeReaddirResult = (targetPath, error, entries, options) => {
   if (error) {
    const entry = lookup(targetPath, false);
    if (!isMissing(error) || !entry || entry.isFile) {
     throw error;
    }
    return mergeDirEntries(targetPath, [], options);
   }
   return mergeDirEntries(targetPath, entries, options);
  };
  const originalReaddirSync = fs.readdirSync;
  const originalReaddir = fs.readdir;
  const originalPromiseReaddir = fsp.readdir;
  fs.readdirSync = function patchedReaddirSync(targetPath, options) {
   const normalized = readdirOpts(options);
   let error;
   let entries;
   try {
    entries = originalReaddirSync.apply(this, arguments);
   } catch (caught) {
    error = caught;
   }
   return mergeReaddirResult(targetPath, error, entries, normalized);
  };
  fs.readdir = function patchedReaddir(targetPath, ...args) {
   const last = args.length > 0 ? args[args.length - 1] : undefined;
   if (typeof last !== 'function') {
    return originalReaddir.apply(this, [targetPath, ...args]);
   }
   const callback = args.pop();
   const normalized = readdirOpts(args[0]);
   return originalReaddir.call(this, targetPath, ...args, (error, entries) => {
    finishCallback(callback, () => mergeReaddirResult(targetPath, error, entries, normalized));
   });
  };
  fsp.readdir = function patchedPromiseReaddir(targetPath, options) {
   const normalized = readdirOpts(options);
   return originalPromiseReaddir.apply(this, arguments).then(
    (entries) => mergeReaddirResult(targetPath, null, entries, normalized),
    (error) => mergeReaddirResult(targetPath, error, undefined, normalized),
   );
  };
  const originalCreateReadStream = fs.createReadStream;
  const realFileMissing = (targetPath) => {
   try {
    return originalStatSync(targetPath, {throwIfNoEntry: false}) === undefined;
   } catch (error) {
    return isMissing(error);
   }
  };
  const virtualStream = (options) => {
   let start = 0;
   let end = bytes.length;
   if (isObj(options)) {
    if (Number.isFinite(options.start)) {
     start = Math.max(0, Math.trunc(options.start));
    }
    if (Number.isFinite(options.end)) {
     end = Math.min(bytes.length, Math.trunc(options.end) + 1);
    }
   }
   const chunk = bytes.subarray(start, Math.max(start, end));
   const encoding = encodingOf(options);
   return Readable.from(chunk.length === 0 ? [] : [encoding ? chunk.toString(encoding) : Buffer.from(chunk)]);
  };
  fs.createReadStream = function patchedCreateReadStream(targetPath, options) {
   if (isObj(options) && options.fd != null) {
    return originalCreateReadStream.call(this, targetPath, options);
   }
   const useVirtual = lookup(targetPath, true) && realFileMissing(targetPath);
   return useVirtual ? virtualStream(options) : originalCreateReadStream.apply(this, arguments);
  };
  const originalOpen = fsp.open;
  const createHandle = () => {
   let cursor = 0;
   let closed = false;
   const assertOpen = () => {
    if (closed) {
     throw makeErr(Error, 'EBADF', 'bad file descriptor');
    }
   };
   const numberRange = (value, fallback, maximum, name) => {
    if (value === null || value === undefined) {
     return fallback;
    }
    if (!Number.isInteger(value) || value < 0 || value > maximum) {
     throw makeErr(RangeError, 'ERR_OUT_OF_RANGE', `${name} out of range`);
    }
    return value;
   };
   const readPosition = (value) => {
    if (value === undefined || value === null || value === -1 || value === -1n) {
     return [cursor, true];
    }
    if (typeof value === 'number' && Number.isSafeInteger(value) && value >= 0) {
     return [value, false];
    }
    if (typeof value === 'bigint' && value >= 0n && value <= BigInt(Number.MAX_SAFE_INTEGER)) {
     return [Number(value), false];
    }
    throw makeErr(RangeError, 'ERR_OUT_OF_RANGE', 'position out of range');
   };
   return {
    fd: -1,
    async stat(options) {
     assertOpen();
     return createStats(true, ino, Boolean(isObj(options) && options.bigint));
    },
    async read(first, second, third, fourth) {
     assertOpen();
     let buffer = first;
     let options = {offset: second, length: third, position: fourth};
     if (!(first instanceof Uint8Array)) {
      if (ArrayBuffer.isView(first)) {
       throw makeErr(TypeError, 'ERR_INVALID_ARG_TYPE', 'buffer must be a Buffer or Uint8Array');
      }
      options = isObj(first) ? first : {};
      buffer = options.buffer;
     }
     if (buffer === undefined || buffer === null) {
      buffer = Buffer.alloc(16384);
     }
     if (!(buffer instanceof Uint8Array)) {
      throw makeErr(TypeError, 'ERR_INVALID_ARG_TYPE', 'buffer must be a Buffer or Uint8Array');
     }
     const offset = numberRange(options.offset, 0, buffer.byteLength, 'offset');
     const length = numberRange(options.length, buffer.byteLength - offset, buffer.byteLength - offset, 'length');
     const [position, advance] = readPosition(options.position);
     const start = Math.min(position, bytes.length);
     const bytesRead = Math.min(length, bytes.length - start);
     if (bytesRead > 0) {
      new Uint8Array(buffer.buffer, buffer.byteOffset, buffer.byteLength).set(bytes.subarray(start, start + bytesRead), offset);
     }
     if (advance) {
      cursor = start + bytesRead;
     }
     return {bytesRead, buffer};
    },
    async readFile(options) {
     assertOpen();
     const data = bytes.subarray(cursor);
     cursor = bytes.length;
     return formatData(data, options);
    },
    async close() {
     closed = true;
    },
   };
  };
  const canReadFlags = (flags) => {
   if (flags === undefined) {
    return true;
   }
   if (typeof flags === 'string') {
    return flags === 'r' || flags === 'rs' || flags === 'sr';
   }
   if (typeof flags !== 'number' || !Number.isSafeInteger(flags)) {
    return false;
   }
   const writeMask = fs.constants.O_WRONLY | fs.constants.O_RDWR | fs.constants.O_CREAT | fs.constants.O_TRUNC | fs.constants.O_APPEND;
   return (flags & writeMask) === 0;
  };
  fsp.open = function patchedOpen(targetPath, flags, ...args) {
   if (!canReadFlags(flags) && lookup(targetPath, true) && realFileMissing(targetPath)) {
    return Promise.reject(makeErr(Error, 'EACCES', 'permission denied'));
   }
   return originalOpen.apply(this, [targetPath, flags, ...args]).catch((error) => {
    if (!isMissing(error) || !lookup(targetPath, true)) {
     throw error;
    }
    if (!canReadFlags(flags)) {
     throw makeErr(Error, 'EACCES', 'permission denied');
    }
    return createHandle();
   });
  };
  syncBuiltinESMExports();
  globalThis[GUARD] = true;
 } catch {
 }
}
"##;
