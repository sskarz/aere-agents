// Added for Aere Agents.
//! Disk-cached CLI metadata and global probe concurrency gate.
//!
//! At launch the UI probes every installed harness (`ProbeHarness`, then
//! `ListModels`, `who_pays`, and `PlanLimits`). Running all of those CLIs in
//! parallel spikes memory above 700 MiB and burns CPU on every cold start.
//!
//! This module solves both:
//! - A process-wide semaphore (`concurrency = 1`) serializes heavy CLI probe
//!   subprocesses across harnesses, plus a per-harness lock coalesces
//!   duplicate in-flight `ProbeHarness` requests.
//! - A private per-home disk cache (`<home>/private/cli-probes.json`, mode
//!   `0o600`) stores static CLI `--version` output, model/mode lists, per-model
//!   billing tags, and upstream release checks keyed by `(canonical_path, len,
//!   mtime, ino)` plus a one-way SHA-256 hash of `PATH`, harness config,
//!   relevant env vars, and local config/auth `stat` metadata. Auth state is
//!   never disk-cached (external sign-in/out is always revalidated live), and
//!   no raw secrets or API keys ever touch disk.

use crate::lock;
use loft_config::HarnessConfig;
use loft_protocol::{HarnessId, ModeInfo, ModelInfo, Pay};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{OwnedMutexGuard, OwnedSemaphorePermit, Semaphore};

/// Current on-disk schema version. Bumping invalidates older cache files.
const SCHEMA_VERSION: u32 = 2;
/// Cache TTL for static `--version` output and file-stamped model lists (24 h).
const METADATA_TTL_SECS: u64 = 24 * 60 * 60;
/// Shorter model-list TTL for keychain-backed harnesses (`agy`, `kiro`, 15 min).
const KEYCHAIN_MODELS_TTL_SECS: u64 = 15 * 60;

/// On-disk identity of a resolved CLI executable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct BinaryStamp {
    pub path: String,
    pub len: u64,
    pub mtime_secs: u64,
    pub mtime_nanos: u32,
    pub ino: u64,
}

impl BinaryStamp {
    pub(crate) fn of(program: &Path) -> Option<Self> {
        let real = loft_config::canonicalize(program).ok()?;
        let meta = std::fs::metadata(&real).ok()?;
        let (mtime_secs, mtime_nanos) = modified_parts(&meta);
        #[cfg(unix)]
        let ino = std::os::unix::fs::MetadataExt::ino(&meta);
        #[cfg(not(unix))]
        let ino = 0;
        Some(Self {
            path: real.to_string_lossy().into_owned(),
            len: meta.len(),
            mtime_secs,
            mtime_nanos,
            ino,
        })
    }
}

/// Cache key binding static `--version` output to the exact binary, config,
/// and `PATH` (hashed with SHA-256 so no raw env values touch disk).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct VersionKey {
    pub binary: BinaryStamp,
    pub env_hash: String,
}

impl VersionKey {
    pub(crate) fn compute(
        harness: &HarnessId,
        binary_path: &Path,
        hcfg: &HarnessConfig,
        env: &HashMap<String, String>,
    ) -> Option<Self> {
        let binary = BinaryStamp::of(binary_path)?;
        let env_hash = version_fingerprint(harness.as_str(), hcfg, env);
        Some(Self { binary, env_hash })
    }
}

/// Cache key binding model/billing discovery and in-memory status to the exact
/// binary, `PATH`, config, auth/billing env vars, and local config/auth `stat`
/// metadata (hashed with SHA-256 so no raw secrets ever touch disk).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ProbeKey {
    pub binary: BinaryStamp,
    pub env_hash: String,
    pub is_ours: bool,
    pub has_key: bool,
}

impl ProbeKey {
    pub(crate) fn compute(
        harness: &HarnessId,
        binary_path: &Path,
        hcfg: &HarnessConfig,
        env: &HashMap<String, String>,
        is_ours: bool,
        has_key: bool,
    ) -> Option<Self> {
        let binary = BinaryStamp::of(binary_path)?;
        let env_hash = probe_fingerprint(harness.as_str(), hcfg, env);
        Some(Self {
            binary,
            env_hash,
            is_ours,
            has_key,
        })
    }
}

/// Cached CLI `--version` result for one harness.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CachedVersion {
    pub key: VersionKey,
    pub version: Option<String>,
    pub cached_at_secs: u64,
}

/// Cached `list_models` (+ modes + optional timestamped per-model pay tags).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CachedModels {
    pub key: ProbeKey,
    pub models: Vec<ModelInfo>,
    pub modes: Vec<ModeInfo>,
    #[serde(default)]
    pub by_model: HashMap<String, Option<Pay>>,
    #[serde(default)]
    pub pays_at_secs: Option<u64>,
    pub cached_at_secs: u64,
}

impl CachedModels {
    /// Age of `by_model` billing tags, if present and not from the future.
    pub(crate) fn pays_age(&self) -> Option<Duration> {
        if self.by_model.is_empty() {
            return None;
        }
        let at = self.pays_at_secs?;
        let now = unix_now_secs();
        (now >= at).then(|| Duration::from_secs(now - at))
    }
}

/// Cached upstream latest-release check (npm / Homebrew).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CachedRelease {
    pub version: Option<String>,
    pub checked_at_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DiskFile {
    version: u32,
    #[serde(default)]
    versions: HashMap<String, CachedVersion>,
    #[serde(default)]
    models: HashMap<String, CachedModels>,
    #[serde(default)]
    releases: HashMap<String, CachedRelease>,
}

impl Default for DiskFile {
    fn default() -> Self {
        Self {
            version: SCHEMA_VERSION,
            versions: HashMap::new(),
            models: HashMap::new(),
            releases: HashMap::new(),
        }
    }
}

struct DiskState {
    path: Option<PathBuf>,
    loaded: bool,
    data: DiskFile,
}

impl DiskState {
    fn ensure_loaded(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        let Some(path) = &self.path else {
            return;
        };
        let Ok(bytes) = std::fs::read(path) else {
            return;
        };
        if let Ok(file) = serde_json::from_slice::<DiskFile>(&bytes)
            && file.version == SCHEMA_VERSION
        {
            self.data = file;
        }
    }

    fn save(&self) {
        let Some(path) = &self.path else {
            return;
        };
        let Ok(bytes) = serde_json::to_vec(&self.data) else {
            return;
        };
        let tmp = path.with_extension("json.tmp");
        let mut opts = std::fs::File::options();
        opts.create(true).write(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        if let Ok(mut file) = opts.open(&tmp) {
            use std::io::Write as _;
            if file.write_all(&bytes).is_ok() {
                let _ = std::fs::rename(&tmp, path);
            } else {
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }
}

/// Process-wide CLI probe serializer and per-home metadata disk cache.
pub(crate) struct CliProbeCache {
    /// Limits concurrent heavy CLI probe/model/limits subprocesses to 1.
    gate: Arc<Semaphore>,
    /// Coalesces concurrent `ProbeHarness` calls for the same harness.
    probing: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Last `ProbeKey` stored alongside each in-memory `harness_status_cache` entry.
    status_keys: Mutex<HashMap<String, Option<ProbeKey>>>,
    disk: Mutex<DiskState>,
}

impl CliProbeCache {
    pub(crate) fn new(path: Option<PathBuf>) -> Self {
        Self {
            gate: Arc::new(Semaphore::new(1)),
            probing: Mutex::default(),
            status_keys: Mutex::default(),
            disk: Mutex::new(DiskState {
                path,
                loaded: false,
                data: DiskFile::default(),
            }),
        }
    }

    /// Record the `ProbeKey` that produced an in-memory `harness_status_cache` entry.
    pub(crate) fn set_status_key(&self, harness: &HarnessId, key: Option<ProbeKey>) {
        lock(&self.status_keys).insert(harness.as_str().to_owned(), key);
    }

    /// Whether the recorded in-memory status key matches `key` (returns `true`
    /// if no key was recorded, e.g. when a test seeds `harness_status_cache` directly).
    pub(crate) fn status_key_matches(&self, harness: &HarnessId, key: &Option<ProbeKey>) -> bool {
        lock(&self.status_keys)
            .get(harness.as_str())
            .is_none_or(|recorded| recorded == key)
    }

    pub(crate) fn clear_status_key(&self, harness: &HarnessId) {
        lock(&self.status_keys).remove(harness.as_str());
    }

    pub(crate) fn clear_all_status_keys(&self) {
        lock(&self.status_keys).clear();
    }

    /// Acquire the single global CLI probe permit so heavy CLIs never spike
    /// memory simultaneously during startup.
    pub(crate) async fn acquire(&self) -> Option<OwnedSemaphorePermit> {
        self.gate.clone().acquire_owned().await.ok()
    }

    /// Per-harness mutex so concurrent `ProbeHarness` callers share one probe.
    pub(crate) async fn probe_lock(&self, harness: &HarnessId) -> OwnedMutexGuard<()> {
        let one = lock(&self.probing)
            .entry(harness.as_str().to_owned())
            .or_default()
            .clone();
        one.lock_owned().await
    }

    /// Look up a fresh disk-cached `--version` result matching `key`.
    pub(crate) fn get_version(
        &self,
        harness: &HarnessId,
        key: &VersionKey,
    ) -> Option<Option<String>> {
        let mut disk = lock(&self.disk);
        disk.ensure_loaded();
        let entry = disk.data.versions.get(harness.as_str())?;
        if entry.key != *key {
            return None;
        }
        let now = unix_now_secs();
        (now >= entry.cached_at_secs && now - entry.cached_at_secs < METADATA_TTL_SECS)
            .then(|| entry.version.clone())
    }

    /// Store a successful `--version` result on disk.
    pub(crate) fn put_version(
        &self,
        harness: &HarnessId,
        key: VersionKey,
        version: Option<String>,
    ) {
        let mut disk = lock(&self.disk);
        disk.ensure_loaded();
        disk.data.versions.insert(
            harness.as_str().to_owned(),
            CachedVersion {
                key,
                version,
                cached_at_secs: unix_now_secs(),
            },
        );
        disk.save();
    }

    /// Look up fresh disk-cached models/modes matching `key`.
    pub(crate) fn get_models(&self, harness: &HarnessId, key: &ProbeKey) -> Option<CachedModels> {
        let mut disk = lock(&self.disk);
        disk.ensure_loaded();
        let entry = disk.data.models.get(harness.as_str())?;
        if entry.key != *key || entry.models.is_empty() {
            return None;
        }
        let ttl = if uses_keychain_auth(harness.as_str()) {
            KEYCHAIN_MODELS_TTL_SECS
        } else {
            METADATA_TTL_SECS
        };
        let now = unix_now_secs();
        (now >= entry.cached_at_secs && now - entry.cached_at_secs < ttl).then(|| entry.clone())
    }

    /// Store non-empty model & mode discovery results on disk.
    pub(crate) fn put_models(
        &self,
        harness: &HarnessId,
        key: ProbeKey,
        models: Vec<ModelInfo>,
        modes: Vec<ModeInfo>,
    ) {
        if models.is_empty() {
            return;
        }
        let mut disk = lock(&self.disk);
        disk.ensure_loaded();
        let (existing_pay, existing_pays_at) = disk
            .data
            .models
            .get(harness.as_str())
            .filter(|prev| prev.key == key)
            .map(|prev| (prev.by_model.clone(), prev.pays_at_secs))
            .unwrap_or_default();
        disk.data.models.insert(
            harness.as_str().to_owned(),
            CachedModels {
                key,
                models,
                modes,
                by_model: existing_pay,
                pays_at_secs: existing_pays_at,
                cached_at_secs: unix_now_secs(),
            },
        );
        disk.save();
    }

    /// Attach per-model `who_pays` tags to an existing cached models entry
    /// only when its source `ProbeKey` still matches.
    pub(crate) fn put_pays(
        &self,
        harness: &HarnessId,
        key: &ProbeKey,
        by_model: &HashMap<String, Option<Pay>>,
    ) {
        let mut disk = lock(&self.disk);
        disk.ensure_loaded();
        let Some(entry) = disk.data.models.get_mut(harness.as_str()) else {
            return;
        };
        if entry.key != *key {
            return;
        }
        entry.by_model.clone_from(by_model);
        entry.pays_at_secs = Some(unix_now_secs());
        disk.save();
    }

    /// Drop cached version & models for `harness` (sign-in/out, update, config change).
    pub(crate) fn forget(&self, harness: &HarnessId) {
        let mut disk = lock(&self.disk);
        disk.ensure_loaded();
        let a = disk.data.versions.remove(harness.as_str()).is_some();
        let b = disk.data.models.remove(harness.as_str()).is_some();
        if a || b {
            disk.save();
        }
    }

    /// Look up a fresh disk-cached upstream release check for `url`, returning
    /// `(version, age_secs)` so callers preserve the original freshness window.
    pub(crate) fn get_release(
        &self,
        url: &str,
        fresh_secs: u64,
        failed_fresh_secs: u64,
    ) -> Option<(Option<String>, u64)> {
        let mut disk = lock(&self.disk);
        disk.ensure_loaded();
        let entry = disk.data.releases.get(url)?;
        let ttl = if entry.version.is_some() {
            fresh_secs
        } else {
            failed_fresh_secs
        };
        let now = unix_now_secs();
        if now < entry.checked_at_secs {
            return None;
        }
        let age = now - entry.checked_at_secs;
        (age < ttl).then(|| (entry.version.clone(), age))
    }

    /// Persist an upstream release check answer on disk.
    pub(crate) fn put_release(&self, url: &str, version: Option<String>) {
        let mut disk = lock(&self.disk);
        disk.ensure_loaded();
        disk.data.releases.insert(
            url.to_owned(),
            CachedRelease {
                version,
                checked_at_secs: unix_now_secs(),
            },
        );
        disk.save();
    }

    /// Drop all persisted release checks (e.g. after updating a managed CLI).
    pub(crate) fn forget_releases(&self) {
        let mut disk = lock(&self.disk);
        disk.ensure_loaded();
        if !disk.data.releases.is_empty() {
            disk.data.releases.clear();
            disk.save();
        }
    }
}

pub(crate) fn uses_keychain_auth(harness: &str) -> bool {
    matches!(
        harness,
        HarnessId::CODEX | HarnessId::ANTIGRAVITY | HarnessId::KIRO
    )
}

/// Detect test harnesses that point `$SHELL` (in process env or `CoreOptions.env`)
/// outside standard system shell directories (including fake scripts named `sh` or `bash`).
pub(crate) fn has_custom_shell(env: &HashMap<String, String>) -> bool {
    #[cfg(unix)]
    {
        let proc_shell = std::env::var("SHELL").ok();
        let opt_shell = env.get("SHELL").cloned();
        [proc_shell, opt_shell]
            .into_iter()
            .flatten()
            .any(|shell| !is_standard_shell_path(&shell))
    }
    #[cfg(not(unix))]
    {
        let _ = env;
        false
    }
}

#[cfg(unix)]
fn is_standard_shell_path(shell: &str) -> bool {
    const SYSTEM_DIRS: [&str; 10] = [
        "/bin",
        "/usr/bin",
        "/usr/local/bin",
        "/opt/homebrew/bin",
        "/opt/local/bin",
        "/usr/pkg/bin",
        "/run/current-system/sw/bin",
        "/nix/store",
        "/etc/profiles",
        "/sbin",
    ];
    let path = Path::new(shell);
    if !path.is_absolute() {
        return false;
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let known_name = matches!(
        name,
        "sh" | "bash" | "zsh" | "fish" | "dash" | "ksh" | "tcsh" | "csh" | "nu" | "elvish" | "pwsh"
    );
    known_name && SYSTEM_DIRS.iter().any(|dir| path.starts_with(dir))
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn modified_parts(meta: &std::fs::Metadata) -> (u64, u32) {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()))
}

fn feed(hasher: &mut Sha256, tag: &str, val: &str) {
    hasher.update(tag.as_bytes());
    hasher.update([0]);
    hasher.update(val.as_bytes());
    hasher.update([0]);
}

fn finish_hex(hasher: Sha256) -> String {
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// SHA-256 fingerprint for `--version`: covers harness id, configured path,
/// harness env overrides, and `PATH` (in case a wrapper resolves another
/// interpreter or helper from `PATH`).
fn version_fingerprint(
    harness: &str,
    hcfg: &HarnessConfig,
    env: &HashMap<String, String>,
) -> String {
    let mut hasher = Sha256::new();
    feed(&mut hasher, "harness", harness);
    feed(&mut hasher, "cfg_path", &hcfg.path);
    for (k, v) in &hcfg.env {
        feed(&mut hasher, "cfg_env_k", k);
        feed(&mut hasher, "cfg_env_v", v);
    }
    if let Some(path) = env.get("PATH") {
        feed(&mut hasher, "env_path", path);
    }
    finish_hex(hasher)
}

/// One-way SHA-256 fingerprint of harness config, `PATH`, auth/billing env
/// vars, and `stat` metadata (never contents!) of local CLI auth/config files.
fn probe_fingerprint(harness: &str, hcfg: &HarnessConfig, env: &HashMap<String, String>) -> String {
    let mut hasher = Sha256::new();
    feed(&mut hasher, "harness", harness);
    feed(&mut hasher, "cfg_path", &hcfg.path);
    for (k, v) in &hcfg.env {
        feed(&mut hasher, "cfg_env_k", k);
        feed(&mut hasher, "cfg_env_v", v);
    }

    // Hash `PATH` plus every auth/billing/home/config env var relevant to probes.
    let relevant: BTreeMap<&str, &str> = env
        .iter()
        .filter(|(name, _)| env_affects_probe(name))
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    for (k, v) in relevant {
        feed(&mut hasher, "env_k", k);
        feed(&mut hasher, "env_v", v);
    }

    // Stat-only fingerprint of local auth & config files so external login,
    // logout, or provider edits invalidate immediately without reading contents.
    for path in auth_file_paths(harness, env) {
        let stamp = std::fs::metadata(&path).ok().map(|meta| {
            let (secs, nanos) = modified_parts(&meta);
            format!("{}:{secs}:{nanos}", meta.len())
        });
        feed(
            &mut hasher,
            "auth_stat",
            &format!("{}={}", path.display(), stamp.as_deref().unwrap_or("-")),
        );
    }

    finish_hex(hasher)
}

fn env_affects_probe(name: &str) -> bool {
    if crate::who_pays::decides(name) {
        return true;
    }
    matches!(
        name,
        "HOME"
            | "USERPROFILE"
            | "XDG_CONFIG_HOME"
            | "XDG_DATA_HOME"
            | "CLAUDE_CONFIG_DIR"
            | "CODEX_HOME"
            | "COPILOT_HOME"
            | "COPILOT_PROVIDER_BASE_URL"
            | "GH_CONFIG_DIR"
            | "OPENCODE_CONFIG"
            | "OPENCODE_CONFIG_DIR"
            | "GEMINI_CONFIG_DIR"
            | "APPDATA"
            | "AppData"
            | "LOCALAPPDATA"
    )
}

fn auth_file_paths(harness: &str, env: &HashMap<String, String>) -> Vec<PathBuf> {
    let home = env
        .get("HOME")
        .or_else(|| env.get("USERPROFILE"))
        .map(PathBuf::from)
        .or_else(std::env::home_dir);
    let xdg_config = env
        .get("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|h| h.join(".config")));
    let xdg_data = env
        .get("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|h| h.join(".local").join("share")));
    let mut out = Vec::new();
    match harness {
        HarnessId::CLAUDE => {
            if let Some(h) = &home {
                out.push(h.join(".claude.json"));
                out.push(h.join(".claude").join(".credentials.json"));
            }
            if let Some(dir) = env.get("CLAUDE_CONFIG_DIR").map(PathBuf::from) {
                out.push(dir.join("settings.json"));
                out.push(dir.join(".credentials.json"));
            } else if let Some(h) = &home {
                out.push(h.join(".claude").join("settings.json"));
            }
        }
        HarnessId::CODEX => {
            let codex_home = env
                .get("CODEX_HOME")
                .map(PathBuf::from)
                .or_else(|| home.as_ref().map(|h| h.join(".codex")));
            if let Some(dir) = codex_home {
                out.push(dir.join("auth.json"));
                out.push(dir.join("config.toml"));
            }
        }
        HarnessId::OPENCODE => {
            if let Some(data) = &xdg_data {
                out.push(data.join("opencode").join("auth.json"));
            }
            if let Some(cfg) = &xdg_config {
                let dir = cfg.join("opencode");
                out.push(dir.join("opencode.json"));
                out.push(dir.join("opencode.jsonc"));
                out.push(dir.join("config.json"));
            }
            if let Some(file) = env.get("OPENCODE_CONFIG").filter(|v| !v.is_empty()) {
                out.push(PathBuf::from(file));
            }
            if let Some(dir) = env.get("OPENCODE_CONFIG_DIR").filter(|v| !v.is_empty()) {
                let dir = PathBuf::from(dir);
                out.push(dir.join("opencode.json"));
                out.push(dir.join("opencode.jsonc"));
            }
        }
        HarnessId::ANTIGRAVITY => {
            if let Some(h) = &home {
                let agy = h.join(".gemini").join("antigravity-cli");
                out.push(agy.join("settings.json"));
                out.push(agy.join("oauth_creds.json"));
                out.push(h.join(".gemini").join("settings.json"));
                out.push(h.join(".gemini").join("oauth_creds.json"));
            }
        }
        HarnessId::KIRO => {
            if let Some(h) = &home {
                out.push(h.join(".kiro").join("settings").join("cli.json"));
                #[cfg(target_os = "macos")]
                out.push(
                    h.join("Library")
                        .join("Application Support")
                        .join("kiro-cli")
                        .join("data.sqlite3"),
                );
            }
            if let Some(data) = &xdg_data {
                out.push(data.join("kiro-cli").join("data.sqlite3"));
            }
        }
        HarnessId::COPILOT => {
            let copilot_home = env
                .get("COPILOT_HOME")
                .map(PathBuf::from)
                .or_else(|| home.as_ref().map(|h| h.join(".copilot")));
            if let Some(dir) = copilot_home {
                out.push(dir.join("config.json"));
            }
            if let Some(gh) = crate::gh_folder(env, home.as_deref()) {
                out.push(gh.join("hosts.yml"));
            }
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn binary_stamp_and_disk_cache_invalidate_on_binary_path_or_env_change() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("claude");
        std::fs::write(&bin, "#!/bin/sh\necho 1.0.0\n").unwrap();
        let cache_file = dir.path().join("cli-probes.json");

        let harness = HarnessId::claude();
        let hcfg = HarnessConfig::default();
        let mut env = HashMap::from([
            ("HOME".to_owned(), dir.path().display().to_string()),
            ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
        ]);
        let vkey1 = VersionKey::compute(&harness, &bin, &hcfg, &env).unwrap();
        let key1 = ProbeKey::compute(&harness, &bin, &hcfg, &env, false, false).unwrap();

        let cache = CliProbeCache::new(Some(cache_file.clone()));
        cache.put_version(&harness, vkey1.clone(), Some("1.0.0".into()));
        cache.put_models(
            &harness,
            key1.clone(),
            vec![ModelInfo {
                id: "m1".into(),
                display_name: "M1".into(),
                ..Default::default()
            }],
            vec![ModeInfo {
                id: Some("default".into()),
                name: "Default".into(),
                ..Default::default()
            }],
        );

        // Fresh instance reads back from disk cleanly.
        let reloaded = CliProbeCache::new(Some(cache_file.clone()));
        assert_eq!(
            reloaded.get_version(&harness, &vkey1).flatten().as_deref(),
            Some("1.0.0")
        );
        let models = reloaded.get_models(&harness, &key1).unwrap();
        assert_eq!(models.models.len(), 1);
        assert_eq!(models.modes.len(), 1);

        // PATH change invalidates both version and model keys.
        let mut env_other_path = env.clone();
        env_other_path.insert("PATH".into(), "/opt/node/bin:/usr/bin".into());
        let vkey_path = VersionKey::compute(&harness, &bin, &hcfg, &env_other_path).unwrap();
        let key_path =
            ProbeKey::compute(&harness, &bin, &hcfg, &env_other_path, false, false).unwrap();
        assert_ne!(vkey1, vkey_path);
        assert_ne!(key1, key_path);

        // API key change invalidates model key without writing any secret to disk.
        env.insert("ANTHROPIC_API_KEY".into(), "super-secret-value".into());
        let key2 = ProbeKey::compute(&harness, &bin, &hcfg, &env, false, false).unwrap();
        assert_ne!(key1, key2);
        assert!(reloaded.get_models(&harness, &key2).is_none());
        let raw = std::fs::read_to_string(&cache_file).unwrap();
        assert!(!raw.contains("super-secret-value"));

        // put_pays rejects a mismatched ProbeKey and accepts the matching one.
        let pays = HashMap::from([("m1".into(), None)]);
        reloaded.put_pays(&harness, &key2, &pays);
        assert!(
            reloaded
                .get_models(&harness, &key1)
                .unwrap()
                .pays_age()
                .is_none()
        );
        reloaded.put_pays(&harness, &key1, &pays);
        assert!(
            reloaded
                .get_models(&harness, &key1)
                .unwrap()
                .pays_age()
                .is_some()
        );

        // Replacing binary invalidates stamp.
        let next = dir.path().join("claude.next");
        std::fs::write(&next, "#!/bin/sh\necho 2.0.0-updated\n").unwrap();
        std::fs::rename(&next, &bin).unwrap();
        env.remove("ANTHROPIC_API_KEY");
        let vkey3 = VersionKey::compute(&harness, &bin, &hcfg, &env).unwrap();
        assert_ne!(vkey1.binary, vkey3.binary);
        assert!(reloaded.get_version(&harness, &vkey3).is_none());
    }

    #[test]
    fn auth_and_config_file_stat_changes_invalidate_probe_key() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("agent");
        std::fs::write(&bin, "bin").unwrap();
        let hcfg = HarnessConfig::default();

        // Codex auth.json
        let codex_home = dir.path().join(".codex");
        std::fs::create_dir_all(&codex_home).unwrap();
        let env = HashMap::from([("CODEX_HOME".into(), codex_home.display().to_string())]);
        let codex = HarnessId(HarnessId::CODEX.into());
        let before = ProbeKey::compute(&codex, &bin, &hcfg, &env, false, false).unwrap();
        std::fs::write(codex_home.join("auth.json"), r#"{"tokens":{"a":1}}"#).unwrap();
        let after = ProbeKey::compute(&codex, &bin, &hcfg, &env, false, false).unwrap();
        assert_ne!(before, after);

        // OpenCode config & auth.json
        let xdg_data = dir.path().join("data");
        std::fs::create_dir_all(xdg_data.join("opencode")).unwrap();
        let oc_env = HashMap::from([("XDG_DATA_HOME".into(), xdg_data.display().to_string())]);
        let opencode = HarnessId(HarnessId::OPENCODE.into());
        let oc_before = ProbeKey::compute(&opencode, &bin, &hcfg, &oc_env, false, false).unwrap();
        std::fs::write(xdg_data.join("opencode").join("auth.json"), "{}").unwrap();
        let oc_after = ProbeKey::compute(&opencode, &bin, &hcfg, &oc_env, false, false).unwrap();
        assert_ne!(oc_before, oc_after);
    }

    #[cfg(unix)]
    #[test]
    fn custom_shell_paths_disable_disk_cache_even_when_named_sh_or_bash() {
        assert!(is_standard_shell_path("/bin/zsh"));
        assert!(is_standard_shell_path("/usr/bin/bash"));
        assert!(is_standard_shell_path("/opt/homebrew/bin/fish"));
        assert!(!is_standard_shell_path("/tmp/fake-test/sh"));
        assert!(!is_standard_shell_path("/tmp/fake-test/bash"));
        assert!(!is_standard_shell_path("/tmp/fake-test/shell"));
        assert!(!is_standard_shell_path("bash"));
    }

    #[tokio::test]
    async fn global_gate_serializes_concurrent_probes() {
        let cache = Arc::new(CliProbeCache::new(None));
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let mut tasks = Vec::new();
        for _ in 0..4 {
            let cache = cache.clone();
            let active = active.clone();
            let peak = peak.clone();
            tasks.push(tokio::spawn(async move {
                let _permit = cache.acquire().await.unwrap();
                let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(10)).await;
                active.fetch_sub(1, Ordering::SeqCst);
            }));
        }
        for task in tasks {
            task.await.unwrap();
        }
        assert_eq!(peak.load(Ordering::SeqCst), 1);
    }
}
