use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::Utc;
use pos_core::crypto::sha256_hex;
use reqwest::redirect::Policy;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use tauri::State;
use tokio::sync::{watch, Notify};

use crate::db::AppState;

pub const STATE_IDLE: &str = "idle";
pub const STATE_CHECKING: &str = "checking";
pub const STATE_DOWNLOADING: &str = "downloading";
pub const STATE_READY: &str = "ready";
pub const STATE_APPLYING: &str = "applying";
pub const STATE_ERROR: &str = "error";
pub const STATE_DISABLED_UNSIGNED: &str = "disabled_unsigned";
pub const STATE_UP_TO_DATE: &str = "up_to_date";

const MAX_CACHED_VERSIONS: usize = 2;
const MAX_PACKAGE_BYTES: u64 = 512 * 1024 * 1024;
const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);
const QUIESCE_TIMEOUT: Duration = Duration::from_secs(5);
const INITIAL_POLL_DELAY: Duration = Duration::from_secs(15);
const BASE_POLL_SECS: u64 = 600;
const POLL_JITTER_SECS: u64 = 300;
const MAX_BACKOFF_SECS: u64 = 3600;
const PAUSED_HEADER: &str = "x-pos-updater-paused";
const PENDING_UPGRADE_FILE: &str = "pending_upgrade.json";
const CACHE_DIR_NAME: &str = "updater-cache";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdaterStatusDto {
    pub state: String,
    pub current_version: String,
    pub available_version: Option<String>,
    pub notes: Option<String>,
    pub last_checked_at: Option<String>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub can_apply: bool,
    pub repair_available: bool,
    pub post_upgrade_verified: bool,
    pub pending_target_version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateManifest {
    pub version: String,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub pub_date: Option<String>,
    pub url: String,
    pub signature: String,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub size: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CachedMeta {
    pub version: String,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub pub_date: Option<String>,
    pub url: String,
    pub signature: String,
    pub sha256: String,
    pub size: u64,
    pub downloaded_at: String,
    pub target: String,
    pub file_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PendingUpgrade {
    pub expected_version: String,
    pub from_version: String,
    pub started_at: String,
    #[serde(default)]
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Vec<PreId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreId {
    Numeric(u64),
    AlphaNum(String),
}

impl Ord for PreId {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (PreId::Numeric(a), PreId::Numeric(b)) => a.cmp(b),
            (PreId::Numeric(_), PreId::AlphaNum(_)) => Ordering::Less,
            (PreId::AlphaNum(_), PreId::Numeric(_)) => Ordering::Greater,
            (PreId::AlphaNum(a), PreId::AlphaNum(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreId {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        self.major
            .cmp(&other.major)
            .then_with(|| self.minor.cmp(&other.minor))
            .then_with(|| self.patch.cmp(&other.patch))
            .then_with(|| match (self.prerelease.is_empty(), other.prerelease.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => {
                    for (a, b) in self.prerelease.iter().zip(other.prerelease.iter()) {
                        let ord = a.cmp(b);
                        if ord != Ordering::Equal {
                            return ord;
                        }
                    }
                    self.prerelease.len().cmp(&other.prerelease.len())
                }
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn parse_numeric_segment(seg: &str) -> Result<u64, String> {
    if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_digit()) {
        return Err("invalid_semver".into());
    }
    if seg.len() > 1 && seg.starts_with('0') {
        return Err("invalid_semver".into());
    }
    seg.parse::<u64>().map_err(|_| "invalid_semver".into())
}

pub fn parse_semver(raw: &str) -> Result<SemVer, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("invalid_semver".into());
    }
    let (without_build, build_opt) = match trimmed.split_once('+') {
        Some((main, build)) => (main, Some(build)),
        None => (trimmed, None),
    };
    if let Some(build) = build_opt {
        if build.is_empty()
            || build.split('.').any(|seg| {
                seg.is_empty()
                    || !seg
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return Err("invalid_semver".into());
        }
    }
    let (core, pre_opt) = match without_build.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parse_numeric_segment(parts.next().ok_or("invalid_semver")?)?;
    let minor = parse_numeric_segment(parts.next().ok_or("invalid_semver")?)?;
    let patch = parse_numeric_segment(parts.next().ok_or("invalid_semver")?)?;
    if parts.next().is_some() {
        return Err("invalid_semver".into());
    }
    let mut prerelease = Vec::new();
    if let Some(pre) = pre_opt {
        if pre.is_empty() {
            return Err("invalid_semver".into());
        }
        for seg in pre.split('.') {
            if seg.is_empty()
                || !seg
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            {
                return Err("invalid_semver".into());
            }
            if seg.bytes().all(|b| b.is_ascii_digit()) {
                prerelease.push(PreId::Numeric(parse_numeric_segment(seg)?));
            } else {
                prerelease.push(PreId::AlphaNum(seg.to_string()));
            }
        }
    }
    Ok(SemVer {
        major,
        minor,
        patch,
        prerelease,
    })
}

pub fn is_strictly_newer(candidate: &str, current: &str) -> Result<bool, String> {
    Ok(parse_semver(candidate)? > parse_semver(current)?)
}

pub type VerifierFn =
    Arc<dyn Fn(&str, &UpdateManifest, &[u8], bool) -> Result<(), String> + Send + Sync>;
pub type InstallerFn =
    Arc<dyn Fn(&UpdateManifest, &[u8], bool) -> Result<(), String> + Send + Sync>;

#[derive(Clone)]
pub struct UpdaterConfig {
    pub endpoints: Vec<String>,
    pub pubkey: String,
    pub current_version: String,
    pub app_data_dir: PathBuf,
    pub target: String,
    pub arch: String,
    pub background_enabled: bool,
    pub allow_loopback: bool,
}

impl UpdaterConfig {
    pub fn default_for_data_dir(app_data_dir: PathBuf) -> Self {
        let endpoint_override = std::env::var("POS_UPDATER_ENDPOINT")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let local_test = env_flag("POS_LOCAL_TEST");
        let disabled = env_flag("POS_DISABLE_AUTO_UPDATER");
        let background_enabled = endpoint_override.is_some() || (!local_test && !disabled);
        let endpoints = endpoint_override.into_iter().collect();
        Self {
            endpoints,
            pubkey: String::new(),
            current_version: env!("CARGO_PKG_VERSION").to_string(),
            app_data_dir,
            target: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            background_enabled,
            allow_loopback: allow_loopback_from_env(),
        }
    }

    pub fn platform_key(&self) -> String {
        format!("{}-{}", self.target, self.arch)
    }
}

fn env_flag(name: &str) -> bool {
    std::env::var(name)
        .ok()
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

pub fn allow_loopback_from_env() -> bool {
    cfg!(test) || env_flag("POS_ALLOW_LOOPBACK_UPDATER")
}

fn is_loopback_host(host: &str) -> bool {
    let normalized = host.trim().to_ascii_lowercase();
    matches!(normalized.as_str(), "127.0.0.1" | "localhost" | "::1" | "[::1]")
}

fn origin_key(url: &Url) -> Option<(String, String, u16)> {
    let scheme = url.scheme().to_ascii_lowercase();
    let host = url.host_str()?.to_ascii_lowercase();
    let port = url.port_or_known_default()?;
    Some((scheme, host, port))
}

pub fn parse_and_validate_url(raw: &str, allow_loopback: bool) -> Result<Url, String> {
    let url = Url::parse(raw.trim()).map_err(|_| "invalid_url".to_string())?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("invalid_url_credentials".into());
    }
    let host = url.host_str().ok_or_else(|| "invalid_url".to_string())?;
    match url.scheme() {
        "https" => Ok(url),
        "http" if allow_loopback && is_loopback_host(host) => Ok(url),
        _ => Err("insecure_url".into()),
    }
}

pub fn validate_same_origin(
    feed_url: &Url,
    download_url_raw: &str,
    allow_loopback: bool,
) -> Result<Url, String> {
    let download_url = parse_and_validate_url(download_url_raw, allow_loopback)?;
    let feed_origin = origin_key(feed_url).ok_or_else(|| "invalid_url".to_string())?;
    let download_origin = origin_key(&download_url).ok_or_else(|| "invalid_url".to_string())?;
    if feed_origin != download_origin {
        return Err("origin_mismatch".into());
    }
    Ok(download_url)
}

fn format_endpoint(template: &str, target: &str, arch: &str, current_version: &str) -> String {
    template
        .replace("{{target}}", target)
        .replace("{{arch}}", arch)
        .replace("{{current_version}}", current_version)
        .replace("{target}", target)
        .replace("{arch}", arch)
        .replace("{current_version}", current_version)
}

fn build_http_client(timeout: Duration) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .redirect(Policy::none())
        .timeout(timeout)
        .build()
        .map_err(|_| "http_client_init_failed".into())
}

fn safe_version_file_segment(version: &str) -> Result<String, String> {
    parse_semver(version)?;
    let safe: String = version
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if safe.is_empty() || safe.contains("..") {
        return Err("invalid_semver".into());
    }
    Ok(safe)
}

fn artifact_filename(version: &str, target: &str) -> Result<String, String> {
    let seg = safe_version_file_segment(version)?;
    let ext = if target == "windows" { "exe" } else { "bin" };
    Ok(format!("pos-update-{seg}.{ext}"))
}

fn meta_path_for(artifact_path: &Path) -> PathBuf {
    let mut name = artifact_path.as_os_str().to_os_string();
    name.push(".meta.json");
    PathBuf::from(name)
}

fn part_path_for(artifact_path: &Path) -> PathBuf {
    let mut name = artifact_path.as_os_str().to_os_string();
    name.push(".part");
    PathBuf::from(name)
}

fn atomic_write_bytes(target: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|_| "fs_write_failed".to_string())?;
    }
    let mut tmp_name = target.as_os_str().to_os_string();
    tmp_name.push(".tmp");
    let tmp_path = PathBuf::from(tmp_name);
    std::fs::write(&tmp_path, bytes).map_err(|_| "fs_write_failed".to_string())?;
    std::fs::rename(&tmp_path, target).map_err(|_| {
        let _ = std::fs::remove_file(&tmp_path);
        "fs_rename_failed".to_string()
    })
}

fn log_updater_event(version: Option<&str>, step: &str, error_code: Option<&str>) {
    tracing::info!(
        updater_version = version.unwrap_or("none"),
        updater_step = step,
        updater_error_code = error_code.unwrap_or("ok"),
        "updater event"
    );
}

fn raw_tauri_manifest(manifest: &UpdateManifest, platform_key: &str) -> serde_json::Value {
    serde_json::json!({
        "version": manifest.version,
        "notes": manifest.notes,
        "pub_date": manifest.pub_date,
        "platforms": {
            platform_key: {
                "url": manifest.url,
                "signature": manifest.signature,
            }
        }
    })
}

fn verify_with_tauri(
    app: &tauri::AppHandle,
    pubkey: &str,
    platform_key: &str,
    manifest: &UpdateManifest,
    bytes: &[u8],
    allow_equal: bool,
) -> Result<(), String> {
    use tauri_plugin_updater::UpdaterExt;
    let builder = app
        .updater_builder()
        .pubkey(pubkey)
        .target(platform_key)
        .version_comparator(move |current, release| {
            if allow_equal {
                release.version >= current
            } else {
                release.version > current
            }
        });
    let updater = builder.build().map_err(|_| "verifier_init_failed".to_string())?;
    let raw = raw_tauri_manifest(manifest, platform_key);
    let update = updater
        .restore_update(raw)
        .map_err(|_| "signature_manifest_invalid".to_string())?
        .ok_or_else(|| "version_not_applicable".to_string())?;
    update
        .verify(bytes)
        .map_err(|_| "signature_invalid".to_string())
}

#[cfg(windows)]
fn install_with_tauri(
    app: &tauri::AppHandle,
    pubkey: &str,
    platform_key: &str,
    manifest: &UpdateManifest,
    bytes: &[u8],
    allow_equal: bool,
) -> Result<(), String> {
    use tauri_plugin_updater::UpdaterExt;
    let builder = app
        .updater_builder()
        .pubkey(pubkey)
        .target(platform_key)
        .version_comparator(move |current, release| {
            if allow_equal {
                release.version >= current
            } else {
                release.version > current
            }
        });
    let updater = builder.build().map_err(|_| "installer_init_failed".to_string())?;
    let raw = raw_tauri_manifest(manifest, platform_key);
    let update = updater
        .restore_update(raw)
        .map_err(|_| "signature_manifest_invalid".to_string())?
        .ok_or_else(|| "version_not_applicable".to_string())?;
    update
        .install(bytes)
        .map_err(|_| "install_launch_failed".to_string())
}

#[cfg(not(windows))]
fn install_with_tauri(
    _app: &tauri::AppHandle,
    _pubkey: &str,
    _platform_key: &str,
    _manifest: &UpdateManifest,
    _bytes: &[u8],
    _allow_equal: bool,
) -> Result<(), String> {
    Err("install_unsupported_os".into())
}

#[derive(Debug, Clone)]
struct StagedUpdate {
    manifest: UpdateManifest,
    artifact_path: PathBuf,
    sha256: String,
    feed_url: Url,
}

#[derive(Debug, Clone)]
struct InternalStatus {
    state: String,
    available_version: Option<String>,
    notes: Option<String>,
    last_checked_at: Option<String>,
    error_code: Option<String>,
    error_message: Option<String>,
    post_upgrade_verified: bool,
    pending_target_version: Option<String>,
    staged: Option<StagedUpdate>,
}

enum FeedOutcome {
    Update(UpdateManifest, Url),
    NoUpdate { paused: bool },
}

pub struct UpdaterManager {
    config: Mutex<UpdaterConfig>,
    status: Mutex<InternalStatus>,
    app_handle: Mutex<Option<tauri::AppHandle>>,
    verifier: Mutex<Option<VerifierFn>>,
    installer: Mutex<Option<InstallerFn>>,
    check_client: reqwest::Client,
    download_client: reqwest::Client,
    in_flight: AtomicBool,
    applying: AtomicBool,
    sync_registered: AtomicBool,
    reconnect_notify: Arc<Notify>,
    shutdown_tx: watch::Sender<bool>,
    shutdown_rx: watch::Receiver<bool>,
    sync_done_tx: watch::Sender<bool>,
    sync_done_rx: watch::Receiver<bool>,
}

impl UpdaterManager {
    pub fn new(config: UpdaterConfig) -> Self {
        let initial_state = if config.pubkey.trim().is_empty() {
            STATE_DISABLED_UNSIGNED
        } else {
            STATE_IDLE
        };
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (sync_done_tx, sync_done_rx) = watch::channel(true);
        let check_client = build_http_client(CHECK_TIMEOUT).expect("valid reqwest check client");
        let download_client =
            build_http_client(DOWNLOAD_TIMEOUT).expect("valid reqwest download client");
        Self {
            config: Mutex::new(config),
            status: Mutex::new(InternalStatus {
                state: initial_state.to_string(),
                available_version: None,
                notes: None,
                last_checked_at: None,
                error_code: None,
                error_message: None,
                post_upgrade_verified: false,
                pending_target_version: None,
                staged: None,
            }),
            app_handle: Mutex::new(None),
            verifier: Mutex::new(None),
            installer: Mutex::new(None),
            check_client,
            download_client,
            in_flight: AtomicBool::new(false),
            applying: AtomicBool::new(false),
            sync_registered: AtomicBool::new(false),
            reconnect_notify: Arc::new(Notify::new()),
            shutdown_tx,
            shutdown_rx,
            sync_done_tx,
            sync_done_rx,
        }
    }

    pub fn default_for_data_dir(app_data_dir: PathBuf) -> Self {
        Self::new(UpdaterConfig::default_for_data_dir(app_data_dir))
    }

    pub fn configure_from_tauri(
        &self,
        app: &tauri::AppHandle,
        plugin_config: &tauri_plugin_updater::Config,
    ) {
        let endpoint_override = std::env::var("POS_UPDATER_ENDPOINT")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let local_test = env_flag("POS_LOCAL_TEST");
        let disabled = env_flag("POS_DISABLE_AUTO_UPDATER");
        let background_enabled = endpoint_override.is_some() || (!local_test && !disabled);
        let endpoints: Vec<String> = if let Some(override_url) = endpoint_override {
            vec![override_url]
        } else {
            plugin_config
                .endpoints
                .iter()
                .map(|u| u.to_string())
                .collect()
        };
        let pubkey = plugin_config.pubkey.trim().to_string();
        let current_version = app.package_info().version.to_string();
        let platform_key = {
            let mut cfg = self.config.lock().expect("updater config lock");
            cfg.endpoints = endpoints;
            cfg.pubkey = pubkey.clone();
            cfg.current_version = current_version;
            cfg.background_enabled = background_enabled;
            cfg.allow_loopback = allow_loopback_from_env();
            cfg.platform_key()
        };
        *self.app_handle.lock().expect("updater app_handle lock") = Some(app.clone());
        let app_v = app.clone();
        let pk_v = platform_key.clone();
        self.set_verifier(Arc::new(move |pk, manifest, bytes, allow_equal| {
            verify_with_tauri(&app_v, pk, &pk_v, manifest, bytes, allow_equal)
        }));
        let app_i = app.clone();
        let pk_i = platform_key;
        self.set_installer(Arc::new(move |manifest, bytes, allow_equal| {
            let pk = pk_i.clone();
            install_with_tauri(&app_i, &pubkey, &pk, manifest, bytes, allow_equal)
        }));
        let mut st = self.status.lock().expect("updater status lock");
        if self.config_snapshot().pubkey.trim().is_empty() {
            st.state = STATE_DISABLED_UNSIGNED.to_string();
            st.staged = None;
        } else if st.state == STATE_DISABLED_UNSIGNED {
            st.state = STATE_IDLE.to_string();
        }
    }

    pub fn set_verifier(&self, verifier: VerifierFn) {
        *self.verifier.lock().expect("updater verifier lock") = Some(verifier);
    }

    pub fn set_installer(&self, installer: InstallerFn) {
        *self.installer.lock().expect("updater installer lock") = Some(installer);
    }

    pub fn config_snapshot(&self) -> UpdaterConfig {
        self.config.lock().expect("updater config lock").clone()
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.config_snapshot().app_data_dir.join(CACHE_DIR_NAME)
    }

    pub fn pending_upgrade_path(&self) -> PathBuf {
        self.config_snapshot()
            .app_data_dir
            .join(PENDING_UPGRADE_FILE)
    }

    pub fn is_enabled(&self) -> bool {
        !self.config_snapshot().pubkey.trim().is_empty()
    }

    pub fn background_enabled(&self) -> bool {
        self.config_snapshot().background_enabled
    }

    pub fn is_applying(&self) -> bool {
        self.applying.load(AtomicOrdering::SeqCst)
    }

    pub fn notify_reconnect(&self) {
        self.reconnect_notify.notify_one();
    }

    pub fn register_sync_worker(&self) -> (watch::Receiver<bool>, SyncDoneGuard) {
        let _ = self.shutdown_tx.send(false);
        let _ = self.sync_done_tx.send(false);
        self.sync_registered.store(true, AtomicOrdering::Release);
        (
            self.shutdown_rx.clone(),
            SyncDoneGuard {
                done_tx: self.sync_done_tx.clone(),
            },
        )
    }

    pub async fn quiesce_sync(&self, timeout: Duration) -> Result<(), String> {
        if !self.sync_registered.load(AtomicOrdering::Acquire) {
            return Ok(());
        }
        let _ = self.shutdown_tx.send(true);
        let mut rx = self.sync_done_rx.clone();
        if *rx.borrow() {
            return Ok(());
        }
        tokio::time::timeout(timeout, async move {
            loop {
                if *rx.borrow() {
                    return Ok(());
                }
                if rx.changed().await.is_err() {
                    return Ok(());
                }
            }
        })
        .await
        .map_err(|_| "sync_quiesce_timeout".to_string())?
    }

    fn restart_sync_worker(&self, state: &AppState) {
        let _ = self.shutdown_tx.send(false);
        let app_handle = self
            .app_handle
            .lock()
            .expect("updater app_handle lock")
            .clone();
        if self.sync_registered.load(AtomicOrdering::Acquire) {
            crate::sync_worker::spawn_sync_worker(state.clone(), app_handle);
        }
    }

    pub fn status(&self) -> UpdaterStatusDto {
        let cfg = self.config_snapshot();
        let repair_available = !cfg.pubkey.trim().is_empty()
            && !self.is_applying()
            && latest_cached_artifact(&cfg.app_data_dir.join(CACHE_DIR_NAME)).is_some();
        let st = self.status.lock().expect("updater status lock");
        let disabled = cfg.pubkey.trim().is_empty();
        let state_str = if disabled {
            STATE_DISABLED_UNSIGNED.to_string()
        } else {
            st.state.clone()
        };
        let can_apply =
            !disabled && !self.is_applying() && st.state == STATE_READY && st.staged.is_some();
        UpdaterStatusDto {
            state: state_str,
            current_version: cfg.current_version,
            available_version: st.available_version.clone(),
            notes: st.notes.clone(),
            last_checked_at: st.last_checked_at.clone(),
            error_code: st.error_code.clone(),
            error_message: st.error_message.clone(),
            can_apply,
            repair_available,
            post_upgrade_verified: st.post_upgrade_verified,
            pending_target_version: st.pending_target_version.clone(),
        }
    }

    pub fn verify_pending_upgrade_on_startup(&self, db_opened_cleanly: bool) {
        let path = self.pending_upgrade_path();
        let Ok(raw) = std::fs::read(&path) else {
            return;
        };
        let cfg = self.config_snapshot();
        let parsed = serde_json::from_slice::<PendingUpgrade>(&raw).ok();
        // Always delete the marker so startup never enters a restart loop.
        let _ = std::fs::remove_file(&path);
        let mut st = self.status.lock().expect("updater status lock");
        match parsed {
            Some(pending) if db_opened_cleanly && pending.expected_version == cfg.current_version => {
                st.post_upgrade_verified = true;
                st.pending_target_version = None;
                st.error_code = None;
                st.error_message = None;
                log_updater_event(Some(&pending.expected_version), "startup_verify", None);
            }
            Some(pending) => {
                st.post_upgrade_verified = false;
                st.pending_target_version = Some(pending.expected_version.clone());
                st.state = if cfg.pubkey.trim().is_empty() {
                    STATE_DISABLED_UNSIGNED.to_string()
                } else {
                    STATE_ERROR.to_string()
                };
                st.error_code = Some("upgrade_verification_failed".to_string());
                st.error_message = Some(
                    "No se confirmó la versión instalada. Revisa las actualizaciones.".to_string(),
                );
                log_updater_event(
                    Some(&pending.expected_version),
                    "startup_verify",
                    Some("upgrade_verification_failed"),
                );
            }
            None => {
                st.post_upgrade_verified = false;
                st.state = if cfg.pubkey.trim().is_empty() {
                    STATE_DISABLED_UNSIGNED.to_string()
                } else {
                    STATE_ERROR.to_string()
                };
                st.error_code = Some("upgrade_marker_corrupt".to_string());
                st.error_message = Some(
                    "No se confirmó la versión instalada. Revisa las actualizaciones.".to_string(),
                );
                log_updater_event(None, "startup_verify", Some("upgrade_marker_corrupt"));
            }
        }
    }

    fn verify_signature(
        &self,
        manifest: &UpdateManifest,
        bytes: &[u8],
        allow_equal: bool,
    ) -> Result<(), String> {
        let cfg = self.config_snapshot();
        if cfg.pubkey.trim().is_empty() {
            return Err("disabled_unsigned".into());
        }
        let verifier = self
            .verifier
            .lock()
            .expect("updater verifier lock")
            .clone()
            .ok_or_else(|| "verifier_unavailable".to_string())?;
        verifier(&cfg.pubkey, manifest, bytes, allow_equal)
    }

    fn run_installer(
        &self,
        manifest: &UpdateManifest,
        bytes: &[u8],
        allow_equal: bool,
    ) -> Result<(), String> {
        let installer = self
            .installer
            .lock()
            .expect("updater installer lock")
            .clone()
            .ok_or_else(|| "installer_unavailable".to_string())?;
        installer(manifest, bytes, allow_equal)
    }

    fn set_error(&self, code: &str, message: &str, keep_staged: bool, version: Option<&str>, step: &str) {
        log_updater_event(version, step, Some(code));
        let mut st = self.status.lock().expect("updater status lock");
        if !keep_staged {
            st.staged = None;
            st.state = STATE_ERROR.to_string();
        } else if st.staged.is_some() {
            st.state = STATE_READY.to_string();
        } else {
            st.state = STATE_ERROR.to_string();
        }
        st.error_code = Some(code.to_string());
        st.error_message = Some(message.to_string());
    }

    async fn fetch_feed(&self, cfg: &UpdaterConfig) -> Result<FeedOutcome, (String, String)> {
        if cfg.endpoints.is_empty() {
            return Err((
                "no_endpoint".into(),
                "No hay servidor de actualizaciones configurado.".into(),
            ));
        }
        let mut last_err = (
            "offline".into(),
            "Sin conexión. Puedes seguir vendiendo.".into(),
        );
        for template in &cfg.endpoints {
            let formatted = format_endpoint(template, &cfg.target, &cfg.arch, &cfg.current_version);
            let url = match parse_and_validate_url(&formatted, cfg.allow_loopback) {
                Ok(u) => u,
                Err(code) => {
                    last_err = (
                        code,
                        "Dirección de actualización no válida.".into(),
                    );
                    continue;
                }
            };
            let resp = match self.check_client.get(url.clone()).send().await {
                Ok(r) => r,
                Err(_) => {
                    last_err = (
                        "offline".into(),
                        "Sin conexión. Puedes seguir vendiendo.".into(),
                    );
                    continue;
                }
            };
            if resp.status().is_redirection() {
                return Err((
                    "redirect_rejected".into(),
                    "Respuesta de actualización no permitida.".into(),
                ));
            }
            if resp.status() == reqwest::StatusCode::NO_CONTENT {
                let paused = resp
                    .headers()
                    .get(PAUSED_HEADER)
                    .and_then(|v| v.to_str().ok())
                    .map(|v| v.eq_ignore_ascii_case("true") || v == "1")
                    .unwrap_or(false);
                return Ok(FeedOutcome::NoUpdate { paused });
            }
            if !resp.status().is_success() {
                last_err = (
                    format!("http_{}", resp.status().as_u16()),
                    "No se pudo revisar actualizaciones. Puedes seguir vendiendo.".into(),
                );
                continue;
            }
            let manifest: UpdateManifest = match resp.json().await {
                Ok(m) => m,
                Err(_) => {
                    return Err((
                        "invalid_manifest".into(),
                        "La respuesta de actualización es inválida.".into(),
                    ));
                }
            };
            let _ = parse_semver(&manifest.version).map_err(|_| {
                (
                    "invalid_version".to_string(),
                    "La versión recibida es inválida.".to_string(),
                )
            })?;
            return Ok(FeedOutcome::Update(manifest, url));
        }
        Err(last_err)
    }

    pub async fn check_and_stage(&self) -> (UpdaterStatusDto, bool) {
        let cfg = self.config_snapshot();
        if cfg.pubkey.trim().is_empty() {
            let mut st = self.status.lock().expect("updater status lock");
            st.state = STATE_DISABLED_UNSIGNED.to_string();
            st.staged = None;
            st.error_code = Some("disabled_unsigned".to_string());
            st.error_message = Some("Actualizaciones desactivadas (sin clave de firma).".to_string());
            drop(st);
            return (self.status(), false);
        }
        if self.is_applying() {
            return (self.status(), false);
        }
        if self
            .in_flight
            .compare_exchange(false, true, AtomicOrdering::SeqCst, AtomicOrdering::SeqCst)
            .is_err()
        {
            return (self.status(), false);
        }
        let _guard = FlagResetGuard(&self.in_flight);

        {
            let mut st = self.status.lock().expect("updater status lock");
            st.state = STATE_CHECKING.to_string();
            st.error_code = None;
            st.error_message = None;
        }

        let now = Utc::now().to_rfc3339();
        let outcome = self.fetch_feed(&cfg).await;
        {
            let mut st = self.status.lock().expect("updater status lock");
            st.last_checked_at = Some(now.clone());
        }

        let (manifest, feed_url) = match outcome {
            Ok(FeedOutcome::NoUpdate { paused }) => {
                let mut st = self.status.lock().expect("updater status lock");
                st.staged = None;
                st.available_version = None;
                st.notes = None;
                st.state = STATE_UP_TO_DATE.to_string();
                if paused {
                    st.error_code = Some("update_paused".to_string());
                    st.error_message = Some("Actualizaciones pausadas por el servidor.".to_string());
                } else {
                    st.error_code = None;
                    st.error_message = None;
                }
                drop(st);
                log_updater_event(None, "check", if paused { Some("update_paused") } else { None });
                return (self.status(), true);
            }
            Ok(FeedOutcome::Update(m, u)) => (m, u),
            Err((code, msg)) => {
                let keep_staged = self
                    .status
                    .lock()
                    .expect("updater status lock")
                    .staged
                    .is_some();
                self.set_error(&code, &msg, keep_staged, None, "check");
                return (self.status(), false);
            }
        };

        let is_newer = match is_strictly_newer(&manifest.version, &cfg.current_version) {
            Ok(v) => v,
            Err(_) => {
                self.set_error(
                    "invalid_version",
                    "La versión recibida es inválida.",
                    false,
                    Some(&manifest.version),
                    "check",
                );
                return (self.status(), false);
            }
        };
        if !is_newer {
            let mut st = self.status.lock().expect("updater status lock");
            st.staged = None;
            st.available_version = None;
            st.notes = None;
            st.state = STATE_UP_TO_DATE.to_string();
            st.error_code = None;
            st.error_message = None;
            drop(st);
            return (self.status(), true);
        }

        let download_url =
            match validate_same_origin(&feed_url, &manifest.url, cfg.allow_loopback) {
                Ok(u) => u,
                Err(code) => {
                    self.set_error(
                        &code,
                        "Origen de descarga no permitido.",
                        false,
                        Some(&manifest.version),
                        "validate_url",
                    );
                    return (self.status(), false);
                }
            };

        let file_name = match artifact_filename(&manifest.version, &cfg.target) {
            Ok(f) => f,
            Err(_) => {
                self.set_error(
                    "invalid_version",
                    "La versión recibida es inválida.",
                    false,
                    Some(&manifest.version),
                    "cache_path",
                );
                return (self.status(), false);
            }
        };
        let cache_dir = cfg.app_data_dir.join(CACHE_DIR_NAME);
        if std::fs::create_dir_all(&cache_dir).is_err() {
            self.set_error(
                "cache_dir_failed",
                "No se pudo preparar la caché de actualizaciones.",
                false,
                Some(&manifest.version),
                "cache_dir",
            );
            return (self.status(), false);
        }
        let artifact_path = cache_dir.join(&file_name);
        let meta_path = meta_path_for(&artifact_path);

        // Reuse already-staged verified file if exact same version and metadata match.
        if let Ok(existing_bytes) = std::fs::read(&artifact_path) {
            if let Ok(meta_bytes) = std::fs::read(&meta_path) {
                if let Ok(meta) = serde_json::from_slice::<CachedMeta>(&meta_bytes) {
                    let digest = sha256_hex(&existing_bytes);
                    let expected_ok = manifest
                        .sha256
                        .as_deref()
                        .map(|h| h.eq_ignore_ascii_case(&digest))
                        .unwrap_or(true);
                    if meta.version == manifest.version
                        && meta.sha256.eq_ignore_ascii_case(&digest)
                        && expected_ok
                        && self.verify_signature(&manifest, &existing_bytes, false).is_ok()
                    {
                        prune_cache(&cache_dir, MAX_CACHED_VERSIONS);
                        let mut st = self.status.lock().expect("updater status lock");
                        st.state = STATE_READY.to_string();
                        st.available_version = Some(manifest.version.clone());
                        st.notes = manifest.notes.clone();
                        st.error_code = None;
                        st.error_message = None;
                        st.staged = Some(StagedUpdate {
                            manifest,
                            artifact_path,
                            sha256: digest,
                            feed_url,
                        });
                        return (self.status(), true);
                    }
                }
            }
        }

        {
            let mut st = self.status.lock().expect("updater status lock");
            st.state = STATE_DOWNLOADING.to_string();
            st.available_version = Some(manifest.version.clone());
            st.notes = manifest.notes.clone();
            st.error_code = None;
            st.error_message = None;
        }

        let resp = match self.download_client.get(download_url).send().await {
            Ok(r) => r,
            Err(_) => {
                self.set_error(
                    "download_offline",
                    "Sin conexión al descargar. Puedes seguir vendiendo.",
                    false,
                    Some(&manifest.version),
                    "download",
                );
                return (self.status(), false);
            }
        };
        if resp.status().is_redirection() || !resp.status().is_success() {
            self.set_error(
                "download_failed",
                "No se pudo descargar la actualización.",
                false,
                Some(&manifest.version),
                "download",
            );
            return (self.status(), false);
        }
        if let Some(len) = resp.content_length() {
            if len > MAX_PACKAGE_BYTES {
                self.set_error(
                    "package_too_large",
                    "El paquete supera el tamaño permitido.",
                    false,
                    Some(&manifest.version),
                    "download",
                );
                return (self.status(), false);
            }
        }
        let bytes = match resp.bytes().await {
            Ok(b) if (b.len() as u64) <= MAX_PACKAGE_BYTES => b.to_vec(),
            _ => {
                self.set_error(
                    "download_failed",
                    "No se pudo descargar la actualización.",
                    false,
                    Some(&manifest.version),
                    "download",
                );
                return (self.status(), false);
            }
        };

        let part_path = part_path_for(&artifact_path);
        if std::fs::write(&part_path, &bytes).is_err() {
            let _ = std::fs::remove_file(&part_path);
            self.set_error(
                "cache_write_failed",
                "No se pudo guardar el paquete descargado.",
                false,
                Some(&manifest.version),
                "stage",
            );
            return (self.status(), false);
        }

        if let Some(expected_size) = manifest.size {
            if bytes.len() as u64 != expected_size {
                let _ = std::fs::remove_file(&part_path);
                self.set_error(
                    "size_mismatch",
                    "El paquete descargado está incompleto.",
                    false,
                    Some(&manifest.version),
                    "verify_size",
                );
                return (self.status(), false);
            }
        }
        let computed_sha = sha256_hex(&bytes);
        if let Some(expected_sha) = manifest.sha256.as_deref() {
            if !computed_sha.eq_ignore_ascii_case(expected_sha.trim()) {
                let _ = std::fs::remove_file(&part_path);
                self.set_error(
                    "sha256_mismatch",
                    "El paquete descargado no pasó la verificación.",
                    false,
                    Some(&manifest.version),
                    "verify_sha256",
                );
                return (self.status(), false);
            }
        }
        if let Err(code) = self.verify_signature(&manifest, &bytes, false) {
            let _ = std::fs::remove_file(&part_path);
            self.set_error(
                &code,
                "La firma del paquete no es válida.",
                false,
                Some(&manifest.version),
                "verify_signature",
            );
            return (self.status(), false);
        }

        let meta = CachedMeta {
            version: manifest.version.clone(),
            notes: manifest.notes.clone(),
            pub_date: manifest.pub_date.clone(),
            url: manifest.url.clone(),
            signature: manifest.signature.clone(),
            sha256: computed_sha.clone(),
            size: bytes.len() as u64,
            downloaded_at: now,
            target: cfg.target.clone(),
            file_name,
        };
        let meta_json = match serde_json::to_vec_pretty(&meta) {
            Ok(j) => j,
            Err(_) => {
                let _ = std::fs::remove_file(&part_path);
                self.set_error(
                    "meta_encode_failed",
                    "No se pudo guardar los metadatos del paquete.",
                    false,
                    Some(&manifest.version),
                    "stage",
                );
                return (self.status(), false);
            }
        };
        if atomic_write_bytes(&meta_path, &meta_json).is_err() {
            let _ = std::fs::remove_file(&part_path);
            self.set_error(
                "meta_write_failed",
                "No se pudo guardar los metadatos del paquete.",
                false,
                Some(&manifest.version),
                "stage",
            );
            return (self.status(), false);
        }
        if std::fs::rename(&part_path, &artifact_path).is_err() {
            let _ = std::fs::remove_file(&part_path);
            let _ = std::fs::remove_file(&meta_path);
            self.set_error(
                "stage_rename_failed",
                "No se pudo finalizar el paquete descargado.",
                false,
                Some(&manifest.version),
                "stage",
            );
            return (self.status(), false);
        }

        prune_cache(&cache_dir, MAX_CACHED_VERSIONS);
        log_updater_event(Some(&manifest.version), "staged", None);

        let mut st = self.status.lock().expect("updater status lock");
        st.state = STATE_READY.to_string();
        st.available_version = Some(manifest.version.clone());
        st.notes = manifest.notes.clone();
        st.error_code = None;
        st.error_message = None;
        st.staged = Some(StagedUpdate {
            manifest,
            artifact_path,
            sha256: computed_sha,
            feed_url,
        });
        drop(st);
        (self.status(), true)
    }

    pub async fn apply_pending_update(&self, state: &AppState) -> Result<UpdaterStatusDto, String> {
        let _gate = state.gate.lock().await;
        if crate::cashier::current(&*state.conn()?)?.is_some() {
            return Err("Cierra la sesión de cajero antes de actualizar.".into());
        }
        let cfg = self.config_snapshot();
        if cfg.pubkey.trim().is_empty() {
            return Err("Actualizaciones desactivadas (sin clave de firma).".into());
        }
        let staged = {
            let st = self.status.lock().expect("updater status lock");
            if st.state != STATE_READY {
                return Err("No hay una actualización lista para aplicar.".into());
            }
            st.staged
                .clone()
                .ok_or_else(|| "No hay una actualización lista para aplicar.".to_string())?
        };

        if self
            .applying
            .compare_exchange(false, true, AtomicOrdering::SeqCst, AtomicOrdering::SeqCst)
            .is_err()
        {
            return Err("Ya hay una actualización en curso.".into());
        }
        let _apply_guard = FlagResetGuard(&self.applying);

        {
            let mut st = self.status.lock().expect("updater status lock");
            st.state = STATE_APPLYING.to_string();
            st.error_code = None;
            st.error_message = None;
        }

        // Recheck feed approval before closing DB.
        match self.fetch_feed(&cfg).await {
            Ok(FeedOutcome::NoUpdate { paused }) => {
                let mut st = self.status.lock().expect("updater status lock");
                st.staged = None;
                st.available_version = None;
                st.notes = None;
                st.state = STATE_UP_TO_DATE.to_string();
                st.error_code = Some(if paused {
                    "update_paused".to_string()
                } else {
                    "update_withdrawn".to_string()
                });
                st.error_message = Some(if paused {
                    "Actualización pausada por el servidor.".to_string()
                } else {
                    "La actualización ya no está disponible.".to_string()
                });
                drop(st);
                log_updater_event(
                    Some(&staged.manifest.version),
                    "recheck",
                    if paused {
                        Some("update_paused")
                    } else {
                        Some("update_withdrawn")
                    },
                );
                return Ok(self.status());
            }
            Ok(FeedOutcome::Update(latest, _)) => {
                if latest.version != staged.manifest.version {
                    let mut st = self.status.lock().expect("updater status lock");
                    st.staged = None;
                    st.available_version = Some(latest.version.clone());
                    st.notes = latest.notes.clone();
                    st.state = STATE_IDLE.to_string();
                    st.error_code = Some("version_changed".to_string());
                    st.error_message = Some(
                        "Hay una nueva versión. Revisa actualizaciones de nuevo.".to_string(),
                    );
                    drop(st);
                    log_updater_event(
                        Some(&staged.manifest.version),
                        "recheck",
                        Some("version_changed"),
                    );
                    return Ok(self.status());
                }
            }
            Err((_, _)) => {
                // Keep cached update staged and DB open when offline.
                self.set_error(
                    "offline",
                    "Sin conexión. Puedes seguir vendiendo.",
                    true,
                    Some(&staged.manifest.version),
                    "recheck",
                );
                return Ok(self.status());
            }
        }

        // Double SHA-256 + signature verification immediately before install.
        let bytes = match std::fs::read(&staged.artifact_path) {
            Ok(b) => b,
            Err(_) => {
                self.set_error(
                    "cache_missing",
                    "No se encontró el paquete descargado. Revisa de nuevo.",
                    false,
                    Some(&staged.manifest.version),
                    "double_verify",
                );
                return Ok(self.status());
            }
        };
        let digest = sha256_hex(&bytes);
        let manifest_sha_ok = staged
            .manifest
            .sha256
            .as_deref()
            .map(|h| h.eq_ignore_ascii_case(&digest))
            .unwrap_or(true);
        if !digest.eq_ignore_ascii_case(&staged.sha256) || !manifest_sha_ok {
            let _ = std::fs::remove_file(&staged.artifact_path);
            let _ = std::fs::remove_file(meta_path_for(&staged.artifact_path));
            self.set_error(
                "integrity_mismatch",
                "El paquete descargado no pasó la verificación.",
                false,
                Some(&staged.manifest.version),
                "double_verify",
            );
            return Ok(self.status());
        }
        if let Err(code) = self.verify_signature(&staged.manifest, &bytes, false) {
            let _ = std::fs::remove_file(&staged.artifact_path);
            let _ = std::fs::remove_file(meta_path_for(&staged.artifact_path));
            self.set_error(
                &code,
                "La firma del paquete no es válida.",
                false,
                Some(&staged.manifest.version),
                "double_verify",
            );
            return Ok(self.status());
        }

        let _ = validate_same_origin(&staged.feed_url, &staged.manifest.url, cfg.allow_loopback);
        self.execute_install_sequence(state, &cfg, &staged.manifest, &bytes, false, "update")
            .await
    }

    pub async fn run_repair_install(&self, state: &AppState) -> Result<UpdaterStatusDto, String> {
        let _gate = state.gate.lock().await;
        if crate::cashier::current(&*state.conn()?)?.is_some() {
            return Err("Cierra la sesión de cajero antes de reparar.".into());
        }
        let cfg = self.config_snapshot();
        if cfg.pubkey.trim().is_empty() {
            return Err("Actualizaciones desactivadas (sin clave de firma).".into());
        }
        let (meta, artifact_path) = latest_cached_artifact(&cfg.app_data_dir.join(CACHE_DIR_NAME))
            .ok_or_else(|| "No hay paquete de reparación en caché.".to_string())?;
        if parse_semver(&meta.version)? < parse_semver(&cfg.current_version)? {
            return Err("No hay un paquete de reparación compatible en caché.".into());
        }

        if self
            .applying
            .compare_exchange(false, true, AtomicOrdering::SeqCst, AtomicOrdering::SeqCst)
            .is_err()
        {
            return Err("Ya hay una actualización en curso.".into());
        }
        let _apply_guard = FlagResetGuard(&self.applying);

        {
            let mut st = self.status.lock().expect("updater status lock");
            st.state = STATE_APPLYING.to_string();
            st.error_code = None;
            st.error_message = None;
        }

        let bytes = match std::fs::read(&artifact_path) {
            Ok(b) => b,
            Err(_) => {
                self.set_error(
                    "repair_cache_missing",
                    "No se encontró el paquete de reparación.",
                    false,
                    Some(&meta.version),
                    "repair_verify",
                );
                return Ok(self.status());
            }
        };
        let digest = sha256_hex(&bytes);
        if !digest.eq_ignore_ascii_case(&meta.sha256) || bytes.len() as u64 != meta.size {
            let _ = std::fs::remove_file(&artifact_path);
            let _ = std::fs::remove_file(meta_path_for(&artifact_path));
            self.set_error(
                "repair_integrity_mismatch",
                "El paquete de reparación no pasó la verificación.",
                false,
                Some(&meta.version),
                "repair_verify",
            );
            return Ok(self.status());
        }

        let manifest = UpdateManifest {
            version: meta.version.clone(),
            notes: meta.notes.clone(),
            pub_date: meta.pub_date.clone(),
            url: meta.url.clone(),
            signature: meta.signature.clone(),
            sha256: Some(meta.sha256.clone()),
            size: Some(meta.size),
        };
        if let Err(code) = self.verify_signature(&manifest, &bytes, true) {
            let _ = std::fs::remove_file(&artifact_path);
            let _ = std::fs::remove_file(meta_path_for(&artifact_path));
            self.set_error(
                &code,
                "La firma del paquete de reparación no es válida.",
                false,
                Some(&manifest.version),
                "repair_verify",
            );
            return Ok(self.status());
        }

        self.execute_install_sequence(state, &cfg, &manifest, &bytes, true, "repair")
            .await
    }

    async fn execute_install_sequence(
        &self,
        state: &AppState,
        cfg: &UpdaterConfig,
        manifest: &UpdateManifest,
        bytes: &[u8],
        allow_equal: bool,
        kind: &str,
    ) -> Result<UpdaterStatusDto, String> {
        let pending_path = cfg.app_data_dir.join(PENDING_UPGRADE_FILE);
        let pending = PendingUpgrade {
            expected_version: manifest.version.clone(),
            from_version: cfg.current_version.clone(),
            started_at: Utc::now().to_rfc3339(),
            kind: kind.to_string(),
        };
        let pending_bytes =
            serde_json::to_vec_pretty(&pending).map_err(|_| "pending_encode_failed".to_string())?;
        if atomic_write_bytes(&pending_path, &pending_bytes).is_err() {
            self.set_error(
                "pending_write_failed",
                "No se pudo preparar la actualización. Puedes seguir vendiendo.",
                kind == "update",
                Some(&manifest.version),
                "pending_marker",
            );
            return Ok(self.status());
        }

        if let Err(code) = self.quiesce_sync(QUIESCE_TIMEOUT).await {
            let _ = std::fs::remove_file(&pending_path);
            self.restart_sync_worker(state);
            self.set_error(
                &code,
                "Sincronización ocupada. Intenta de nuevo.",
                kind == "update",
                Some(&manifest.version),
                "quiesce",
            );
            return Ok(self.status());
        }

        if let Err(code) = state.release_for_update() {
            let _ = std::fs::remove_file(&pending_path);
            self.restart_sync_worker(state);
            self.set_error(
                &code,
                "No se pudo liberar la base de datos. Intenta de nuevo.",
                kind == "update",
                Some(&manifest.version),
                "release_db",
            );
            return Ok(self.status());
        }

        log_updater_event(Some(&manifest.version), "install_launch", None);
        if let Err(code) = self.run_installer(manifest, bytes, allow_equal) {
            let _ = std::fs::remove_file(&pending_path);
            let reopen_err = state.reopen_after_failed_update().err();
            self.restart_sync_worker(state);
            let final_code = if reopen_err.is_some() {
                "install_and_reopen_failed"
            } else {
                code.as_str()
            };
            self.set_error(
                final_code,
                "No se pudo iniciar el instalador. Puedes seguir vendiendo.",
                false,
                Some(&manifest.version),
                "install",
            );
            return Ok(self.status());
        }

        Ok(self.status())
    }
}

pub struct SyncDoneGuard {
    done_tx: watch::Sender<bool>,
}

impl Drop for SyncDoneGuard {
    fn drop(&mut self) {
        let _ = self.done_tx.send(true);
    }
}

struct FlagResetGuard<'a>(&'a AtomicBool);

impl Drop for FlagResetGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, AtomicOrdering::SeqCst);
    }
}

pub fn prune_cache(cache_dir: &Path, max_keep: usize) {
    let Ok(entries) = std::fs::read_dir(cache_dir) else {
        return;
    };
    let mut valid: Vec<(SemVer, String, PathBuf, PathBuf)> = Vec::new();
    let mut meta_files: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        if name.ends_with(".part") || name.ends_with(".tmp") {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        if name.ends_with(".meta.json") {
            meta_files.push(path);
        }
    }
    for meta_path in meta_files {
        let Ok(raw) = std::fs::read(&meta_path) else {
            let _ = std::fs::remove_file(&meta_path);
            continue;
        };
        let Ok(meta) = serde_json::from_slice::<CachedMeta>(&raw) else {
            let _ = std::fs::remove_file(&meta_path);
            continue;
        };
        let artifact_path = cache_dir.join(&meta.file_name);
        if !artifact_path.is_file() {
            let _ = std::fs::remove_file(&meta_path);
            continue;
        }
        let Ok(ver) = parse_semver(&meta.version) else {
            let _ = std::fs::remove_file(&artifact_path);
            let _ = std::fs::remove_file(&meta_path);
            continue;
        };
        valid.push((ver, meta.downloaded_at, artifact_path, meta_path));
    }
    valid.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    for (_, _, artifact_path, meta_path) in valid.into_iter().skip(max_keep) {
        let _ = std::fs::remove_file(artifact_path);
        let _ = std::fs::remove_file(meta_path);
    }
}

pub fn latest_cached_artifact(cache_dir: &Path) -> Option<(CachedMeta, PathBuf)> {
    let entries = std::fs::read_dir(cache_dir).ok()?;
    let mut best: Option<(SemVer, String, CachedMeta, PathBuf)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if !name.ends_with(".meta.json") {
            continue;
        }
        let Ok(raw) = std::fs::read(&path) else {
            continue;
        };
        let Ok(meta) = serde_json::from_slice::<CachedMeta>(&raw) else {
            continue;
        };
        let artifact_path = cache_dir.join(&meta.file_name);
        if !artifact_path.is_file() {
            continue;
        }
        let Ok(ver) = parse_semver(&meta.version) else {
            continue;
        };
        let replace = match &best {
            None => true,
            Some((best_ver, best_ts, _, _)) => {
                ver > *best_ver || (ver == *best_ver && meta.downloaded_at > *best_ts)
            }
        };
        if replace {
            best = Some((ver, meta.downloaded_at.clone(), meta, artifact_path));
        }
    }
    best.map(|(_, _, meta, path)| (meta, path))
}

fn jitter_seconds() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos() as u64;
    let id_byte = uuid::Uuid::new_v4().as_bytes()[0] as u64;
    (nanos ^ (id_byte.wrapping_mul(2_654_435_761))) % (POLL_JITTER_SECS + 1)
}

pub fn spawn_updater_loop(state: AppState) {
    if !state.updater.background_enabled() || !state.updater.is_enabled() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(INITIAL_POLL_DELAY).await;
        let mut backoff_secs = BASE_POLL_SECS;
        loop {
            let (_, ok) = state.updater.check_and_stage().await;
            let wait_secs = if ok {
                backoff_secs = BASE_POLL_SECS;
                BASE_POLL_SECS + jitter_seconds()
            } else {
                let current = backoff_secs;
                backoff_secs = (backoff_secs * 2).min(MAX_BACKOFF_SECS);
                current
            };
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(wait_secs)) => {}
                _ = state.updater.reconnect_notify.notified() => {
                    backoff_secs = BASE_POLL_SECS;
                }
            }
        }
    });
}

#[tauri::command]
pub async fn get_updater_status(state: State<'_, AppState>) -> Result<UpdaterStatusDto, String> {
    Ok(state.updater.status())
}

#[tauri::command]
pub async fn check_for_updates(state: State<'_, AppState>) -> Result<UpdaterStatusDto, String> {
    let (dto, _) = state.updater.check_and_stage().await;
    Ok(dto)
}

#[tauri::command]
pub async fn apply_pending_update(state: State<'_, AppState>) -> Result<UpdaterStatusDto, String> {
    state.updater.apply_pending_update(&state).await
}

#[tauri::command]
pub async fn run_repair_install(state: State<'_, AppState>) -> Result<UpdaterStatusDto, String> {
    state.updater.run_repair_install(&state).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn mock_ok_verifier() -> VerifierFn {
        Arc::new(|_pk, _manifest, _bytes, _allow_equal| Ok(()))
    }

    fn mock_fail_verifier() -> VerifierFn {
        Arc::new(|_pk, _manifest, _bytes, _allow_equal| Err("signature_invalid".into()))
    }

    fn test_config(dir: &Path, endpoint: String, pubkey: &str) -> UpdaterConfig {
        UpdaterConfig {
            endpoints: vec![endpoint],
            pubkey: pubkey.to_string(),
            current_version: "0.1.0".to_string(),
            app_data_dir: dir.to_path_buf(),
            target: "windows".to_string(),
            arch: "x86_64".to_string(),
            background_enabled: false,
            allow_loopback: true,
        }
    }

    #[test]
    fn semver_parsing_and_ordering() {
        assert!(is_strictly_newer("0.1.1", "0.1.0").unwrap());
        assert!(is_strictly_newer("1.0.0", "1.0.0-beta.2").unwrap());
        assert!(is_strictly_newer("1.0.0-beta.10", "1.0.0-beta.2").unwrap());
        assert!(is_strictly_newer("1.0.0-beta", "1.0.0-alpha.1").unwrap());
        assert!(!is_strictly_newer("0.1.0", "0.1.0").unwrap());
        assert!(!is_strictly_newer("0.1.0+build.2", "0.1.0+build.1").unwrap());
        assert!(!is_strictly_newer("0.0.9", "0.1.0").unwrap());
        assert!(parse_semver("01.2.3").is_err());
        assert!(parse_semver("1.2").is_err());
        assert!(parse_semver("1.2.3-").is_err());
        assert!(parse_semver("1.2.3-01").is_err());
        assert!(parse_semver("v1.2.3").is_err());
    }

    #[test]
    fn origin_and_scheme_validation() {
        let https_feed =
            parse_and_validate_url("https://pos-master.ts.net/api/v1/updates/windows/x86_64/0.1.0", false)
                .unwrap();
        assert!(validate_same_origin(
            &https_feed,
            "https://pos-master.ts.net/downloads/pos.exe",
            false
        )
        .is_ok());
        assert!(validate_same_origin(
            &https_feed,
            "http://pos-master.ts.net/downloads/pos.exe",
            false
        )
        .is_err());
        assert!(validate_same_origin(
            &https_feed,
            "https://evil.ts.net/downloads/pos.exe",
            false
        )
        .is_err());
        assert!(validate_same_origin(
            &https_feed,
            "https://pos-master.ts.net:8443/downloads/pos.exe",
            false
        )
        .is_err());
        assert!(parse_and_validate_url("http://127.0.0.1:8080/feed", false).is_err());
        assert!(parse_and_validate_url("http://127.0.0.1:8080/feed", true).is_ok());
    }

    #[tokio::test]
    async fn empty_pubkey_fails_closed() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = UpdaterManager::new(test_config(
            tmp.path(),
            "http://127.0.0.1:1/api/v1/updates/{target}/{arch}/{current_version}".into(),
            "",
        ));
        let (dto, ok) = mgr.check_and_stage().await;
        assert!(!ok);
        assert_eq!(dto.state, STATE_DISABLED_UNSIGNED);
        assert!(!dto.can_apply);
        assert!(!dto.repair_available);
    }

    #[tokio::test]
    async fn mock_server_200_stages_without_auth_and_204_paused_clears() {
        let tmp = tempfile::tempdir().unwrap();
        let payload = b"fake-signed-installer-payload-v0.2.0".to_vec();
        let sha = sha256_hex(&payload);

        // Bind a single real listener that knows its own URL.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let seen_auth = Arc::new(Mutex::new(Vec::new()));
        let seen_auth_bg = seen_auth.clone();
        let paused_flag = Arc::new(AtomicBool::new(false));
        let paused_bg = paused_flag.clone();
        let payload_bg = payload.clone();
        let sha_bg = sha.clone();
        let base_bg = base_url.clone();
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let seen_auth = seen_auth_bg.clone();
                let paused = paused_bg.clone();
                let payload = payload_bg.clone();
                let sha = sha_bg.clone();
                let base = base_bg.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let mut lines = req.lines();
                    let path = lines.next().unwrap_or("").split_whitespace().nth(1).unwrap_or("/");
                    for line in lines {
                        if line.to_ascii_lowercase().starts_with("authorization:") {
                            seen_auth.lock().unwrap().push(line.to_string());
                        }
                    }
                    let (status, headers, body) = if path == "/pkg/pos-0.2.0.exe" {
                        (200, vec![], payload)
                    } else if paused.load(AtomicOrdering::SeqCst) {
                        (204, vec![("x-pos-updater-paused", "true")], vec![])
                    } else {
                        let body = serde_json::to_vec(&UpdateManifest {
                            version: "0.2.0".into(),
                            notes: Some("Notas 0.2.0".into()),
                            pub_date: None,
                            url: format!("{base}/pkg/pos-0.2.0.exe"),
                            signature: "sig-ok".into(),
                            sha256: Some(sha),
                            size: Some(payload.len() as u64),
                        })
                        .unwrap();
                        (200, vec![("Content-Type", "application/json")], body)
                    };
                    let reason = if status == 204 { "No Content" } else { "OK" };
                    let mut resp = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
                        body.len()
                    );
                    for (k, v) in headers {
                        resp.push_str(&format!("{k}: {v}\r\n"));
                    }
                    resp.push_str("\r\n");
                    let _ = socket.write_all(resp.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                });
            }
        });

        let mgr = UpdaterManager::new(test_config(
            tmp.path(),
            format!("{base_url}/api/v1/updates/{{{{target}}}}/{{{{arch}}}}/{{{{current_version}}}}"),
            "TEST_PUBKEY",
        ));
        mgr.set_verifier(mock_ok_verifier());

        let (dto, ok) = mgr.check_and_stage().await;
        assert!(ok);
        assert_eq!(dto.state, STATE_READY);
        assert!(dto.can_apply);
        assert!(dto.repair_available);
        assert_eq!(dto.available_version.as_deref(), Some("0.2.0"));
        assert!(seen_auth.lock().unwrap().is_empty());

        // Switch server to 204 paused and confirm check clears ready state.
        paused_flag.store(true, AtomicOrdering::SeqCst);
        let (dto2, ok2) = mgr.check_and_stage().await;
        assert!(ok2);
        assert_eq!(dto2.state, STATE_UP_TO_DATE);
        assert!(!dto2.can_apply);
        assert_eq!(dto2.error_code.as_deref(), Some("update_paused"));

        srv.abort();
    }

    #[tokio::test]
    async fn tampered_sha256_and_bad_signature_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let payload = b"tampered-bytes".to_vec();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let base_bg = base.clone();
        let bad_sha = "0".repeat(64);
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let payload = payload.clone();
                let bad_sha = bad_sha.clone();
                let base = base_bg.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req.lines().next().unwrap_or("").split_whitespace().nth(1).unwrap_or("/");
                    let body = if path == "/pkg.exe" {
                        payload
                    } else {
                        serde_json::to_vec(&UpdateManifest {
                            version: "0.2.0".into(),
                            notes: None,
                            pub_date: None,
                            url: format!("{base}/pkg.exe"),
                            signature: "sig".into(),
                            sha256: Some(bad_sha),
                            size: None,
                        })
                        .unwrap()
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                });
            }
        });

        let mgr = UpdaterManager::new(test_config(
            tmp.path(),
            format!("{base}/feed"),
            "TEST_PUBKEY",
        ));
        mgr.set_verifier(mock_fail_verifier());
        let (dto, ok) = mgr.check_and_stage().await;
        assert!(!ok);
        assert_eq!(dto.state, STATE_ERROR);
        assert_eq!(dto.error_code.as_deref(), Some("sha256_mismatch"));
        assert!(!dto.can_apply);
        assert!(!dto.repair_available);
        srv.abort();
    }

    #[test]
    fn cache_prunes_to_two_versions_and_removes_part_files() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join(CACHE_DIR_NAME);
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("stale.part"), b"partial").unwrap();
        for (i, ver) in ["0.1.0", "0.2.0", "0.3.0"].iter().enumerate() {
            let fname = artifact_filename(ver, "windows").unwrap();
            let data = format!("pkg-{ver}");
            let ap = cache.join(&fname);
            std::fs::write(&ap, data.as_bytes()).unwrap();
            let meta = CachedMeta {
                version: (*ver).into(),
                notes: None,
                pub_date: None,
                url: "https://pos-master.ts.net/pkg.exe".into(),
                signature: "sig".into(),
                sha256: sha256_hex(data.as_bytes()),
                size: data.len() as u64,
                downloaded_at: format!("2026-12-26T00:0{i}:00Z"),
                target: "windows".into(),
                file_name: fname,
            };
            std::fs::write(meta_path_for(&ap), serde_json::to_vec(&meta).unwrap()).unwrap();
        }
        prune_cache(&cache, MAX_CACHED_VERSIONS);
        assert!(!cache.join("stale.part").exists());
        assert!(!cache.join("pos-update-0.1.0.exe").exists());
        assert!(cache.join("pos-update-0.2.0.exe").exists());
        assert!(cache.join("pos-update-0.3.0.exe").exists());
        let (latest, _) = latest_cached_artifact(&cache).unwrap();
        assert_eq!(latest.version, "0.3.0");
    }

    #[test]
    fn pending_upgrade_verified_and_mismatch_no_loop() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = UpdaterManager::new(test_config(tmp.path(), "https://pos-master.ts.net/f".into(), "PK"));

        let pending = PendingUpgrade {
            expected_version: "0.1.0".into(),
            from_version: "0.0.9".into(),
            started_at: Utc::now().to_rfc3339(),
            kind: "update".into(),
        };
        std::fs::write(mgr.pending_upgrade_path(), serde_json::to_vec(&pending).unwrap()).unwrap();
        mgr.verify_pending_upgrade_on_startup(true);
        assert!(!mgr.pending_upgrade_path().exists());
        assert!(mgr.status().post_upgrade_verified);
        assert!(mgr.status().error_code.is_none());

        let mismatch = PendingUpgrade {
            expected_version: "0.9.9".into(),
            from_version: "0.1.0".into(),
            started_at: Utc::now().to_rfc3339(),
            kind: "update".into(),
        };
        std::fs::write(mgr.pending_upgrade_path(), serde_json::to_vec(&mismatch).unwrap()).unwrap();
        mgr.verify_pending_upgrade_on_startup(true);
        assert!(!mgr.pending_upgrade_path().exists());
        let st = mgr.status();
        assert!(!st.post_upgrade_verified);
        assert_eq!(st.pending_target_version.as_deref(), Some("0.9.9"));
        assert_eq!(st.error_code.as_deref(), Some("upgrade_verification_failed"));
    }

    #[tokio::test]
    async fn single_flight_dedupes_concurrent_checks() {
        let tmp = tempfile::tempdir().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = hits.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let hits = hits_bg.clone();
                tokio::spawn(async move {
                    hits.fetch_add(1, AtomicOrdering::SeqCst);
                    let mut buf = vec![0u8; 1024];
                    let _ = socket.read(&mut buf).await;
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    let _ = socket
                        .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                });
            }
        });
        let mgr = Arc::new(UpdaterManager::new(test_config(
            tmp.path(),
            format!("{base}/feed"),
            "TEST_PUBKEY",
        )));
        let m1 = mgr.clone();
        let m2 = mgr.clone();
        let (r1, r2) = tokio::join!(m1.check_and_stage(), m2.check_and_stage());
        assert_eq!(hits.load(AtomicOrdering::SeqCst), 1);
        assert!(r1.1 || r2.1);
        srv.abort();
    }

    #[tokio::test]
    async fn apply_rejects_signed_in_and_reopens_db_on_install_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let db_path = tmp.path().join("pos-desktop.sqlite3");
        let state = AppState::open(&db_path).unwrap();

        // Simulate signed-in session in current_actor.
        {
            let c = state.conn().unwrap();
            let sess = pos_core::accounts::Session {
                account: pos_core::accounts::Account {
                    id: uuid::Uuid::new_v4(),
                    username: "ana".into(),
                    grants: vec!["sell".into()],
                    enabled: true,
                    version: 1,
                },
                token: "t".into(),
                event_token: "et".into(),
                expires_at: Utc::now() + chrono::Duration::hours(1),
            };
            c.execute(
                "INSERT INTO current_actor(session, nonce, offline, device) VALUES(?1, 'n1', 0, 'd1')",
                [serde_json::to_string(&sess).unwrap()],
            )
            .unwrap();
        }
        let err = state.updater.apply_pending_update(&state).await.unwrap_err();
        assert!(err.contains("Cierra la sesión"));

        // Sign out and test full apply + pre-exit install failure -> DB reopened cleanly.
        state.conn().unwrap().execute("DELETE FROM current_actor", []).unwrap();
        let payload = b"installer-v0.2.0".to_vec();
        let sha = sha256_hex(&payload);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let base_bg = base.clone();
        let payload_bg = payload.clone();
        let sha_bg = sha.clone();
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let base = base_bg.clone();
                let payload = payload_bg.clone();
                let sha = sha_bg.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req.lines().next().unwrap_or("").split_whitespace().nth(1).unwrap_or("/");
                    let body = if path == "/pkg.exe" {
                        payload
                    } else {
                        serde_json::to_vec(&UpdateManifest {
                            version: "0.2.0".into(),
                            notes: None,
                            pub_date: None,
                            url: format!("{base}/pkg.exe"),
                            signature: "sig".into(),
                            sha256: Some(sha),
                            size: Some(payload.len() as u64),
                        })
                        .unwrap()
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                });
            }
        });

        {
            let mut cfg = state.updater.config.lock().unwrap();
            cfg.endpoints = vec![format!("{base}/feed")];
            cfg.pubkey = "TEST_PUBKEY".into();
            cfg.current_version = "0.1.0".into();
            cfg.allow_loopback = true;
        }
        state.updater.set_verifier(mock_ok_verifier());
        state
            .updater
            .set_installer(Arc::new(|_, _, _| Err("shell_execute_failed".into())));

        let (staged, ok) = state.updater.check_and_stage().await;
        assert!(ok);
        assert_eq!(staged.state, STATE_READY);

        let after = state.updater.apply_pending_update(&state).await.unwrap();
        assert_eq!(after.state, STATE_ERROR);
        assert_eq!(after.error_code.as_deref(), Some("shell_execute_failed"));
        assert!(!state.updater.is_applying());
        assert!(!state.updater.pending_upgrade_path().exists());

        // DB must still be reopened and queryable on the original file.
        let store_count: i64 = state
            .conn()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM stores", [], |r| r.get(0))
            .unwrap();
        assert!(store_count >= 1);
        srv.abort();
    }

    #[test]
    fn release_and_reopen_file_db_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let db_path = tmp.path().join("pos-desktop.sqlite3");
        let state = AppState::open(&db_path).unwrap();
        state.release_for_update().unwrap();
        state.reopen_after_failed_update().unwrap();
        let count: i64 = state
            .conn()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM stores", [], |r| r.get(0))
            .unwrap();
        assert!(count >= 1);
    }

    #[tokio::test]
    async fn repair_install_allows_current_version_and_verifies_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let db_path = tmp.path().join("pos-desktop.sqlite3");
        let state = AppState::open(&db_path).unwrap();
        let cache = state.updater.cache_dir();
        std::fs::create_dir_all(&cache).unwrap();
        let payload = b"repair-installer-0.1.0".to_vec();
        let fname = artifact_filename("0.1.0", "linux").unwrap();
        let ap = cache.join(&fname);
        std::fs::write(&ap, &payload).unwrap();
        let meta = CachedMeta {
            version: "0.1.0".into(),
            notes: None,
            pub_date: None,
            url: "https://pos-master.ts.net/pos.bin".into(),
            signature: "sig-repair".into(),
            sha256: sha256_hex(&payload),
            size: payload.len() as u64,
            downloaded_at: Utc::now().to_rfc3339(),
            target: "linux".into(),
            file_name: fname,
        };
        std::fs::write(meta_path_for(&ap), serde_json::to_vec(&meta).unwrap()).unwrap();
        {
            let mut cfg = state.updater.config.lock().unwrap();
            cfg.pubkey = "TEST_PUBKEY".into();
            cfg.current_version = "0.1.0".into();
        }
        let saw_allow_equal = Arc::new(AtomicBool::new(false));
        let saw_v = saw_allow_equal.clone();
        state.updater.set_verifier(Arc::new(move |_, _, _, allow_equal| {
            saw_v.store(allow_equal, AtomicOrdering::SeqCst);
            Ok(())
        }));
        let saw_i = Arc::new(AtomicBool::new(false));
        let saw_ib = saw_i.clone();
        state.updater.set_installer(Arc::new(move |_, _, allow_equal| {
            saw_ib.store(allow_equal, AtomicOrdering::SeqCst);
            Ok(())
        }));
        let dto = state.updater.run_repair_install(&state).await.unwrap();
        assert!(saw_allow_equal.load(AtomicOrdering::SeqCst));
        assert!(saw_i.load(AtomicOrdering::SeqCst));
        assert!(dto.error_code.is_none());
        assert!(state.updater.pending_upgrade_path().exists());
    }
}
