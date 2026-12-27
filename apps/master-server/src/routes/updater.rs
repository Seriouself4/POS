//! Signed Tauri v2 updater check (`200` + `.sig` or `204` up-to-date), diagnostics, and streaming download.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::Ipv6Addr;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use axum::body::Body;
use axum::extract::{Path as AxumPath, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio_util::io::ReaderStream;

use crate::routes::AppState;

const PAUSED_HEADER: &str = "x-pos-updater-paused";
const STREAM_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseManifest {
    pub version: String,
    #[serde(default)]
    pub notes: String,
    pub pub_date: DateTime<Utc>,
    pub platforms: HashMap<String, PlatformRelease>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlatformRelease {
    #[serde(alias = "file")]
    pub filename: String,
    #[serde(default)]
    pub signature: Option<String>,
    #[serde(default)]
    pub signature_file: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TauriUpdateResponse {
    pub version: String,
    pub notes: String,
    pub pub_date: DateTime<Utc>,
    pub url: String,
    pub signature: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdaterStatusResponse {
    pub configured: bool,
    pub paused: bool,
    pub public_base_url_configured: bool,
    pub latest_version: Option<String>,
    pub platforms: Vec<String>,
}

#[derive(Debug, Serialize)]
struct UpdaterError {
    error: String,
}

#[derive(Debug, Deserialize)]
struct PauseFlag {
    paused: bool,
}

#[derive(Debug, Clone, Eq)]
struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Vec<PreId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PreId {
    Numeric(String),
    AlphaNum(String),
}

impl Ord for PreId {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (PreId::Numeric(a), PreId::Numeric(b)) => a.len().cmp(&b.len()).then_with(|| a.cmp(b)),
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

impl PartialEq for SemVer {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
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
                (false, false) => self.prerelease.cmp(&other.prerelease),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

pub async fn status(State(state): State<AppState>) -> Response {
    let public_base_url_configured = state
        .public_base_url
        .as_deref()
        .and_then(validate_public_base_url)
        .is_some();

    let Some(updater_dir) = &state.updater_dir else {
        return no_store_json(
            StatusCode::OK,
            UpdaterStatusResponse {
                configured: false,
                paused: false,
                public_base_url_configured,
                latest_version: None,
                platforms: Vec::new(),
            },
        );
    };

    let paused = is_paused(updater_dir).await;
    let (latest_version, platforms) = match read_manifest(updater_dir).await {
        ManifestLoad::Ok(release) if parse_semver(&release.version).is_some() => {
            let mut keys: Vec<String> = release.platforms.keys().cloned().collect();
            keys.sort();
            (Some(release.version), keys)
        }
        ManifestLoad::Ok(_) => {
            tracing::warn!("updater manifest contains invalid semver version");
            (None, Vec::new())
        }
        ManifestLoad::Missing => (None, Vec::new()),
        ManifestLoad::Invalid => {
            tracing::warn!("updater manifest could not be read or parsed");
            (None, Vec::new())
        }
    };

    no_store_json(
        StatusCode::OK,
        UpdaterStatusResponse {
            configured: public_base_url_configured,
            paused,
            public_base_url_configured,
            latest_version,
            platforms,
        },
    )
}

pub async fn check_update(
    State(state): State<AppState>,
    AxumPath((target, arch, current_version)): AxumPath<(String, String, String)>,
) -> Response {
    if !is_valid_segment(&target) || !is_valid_segment(&arch) {
        return error_response(StatusCode::BAD_REQUEST, "invalid target or architecture");
    }

    let Some(current_ver) = parse_semver(&current_version) else {
        return error_response(StatusCode::BAD_REQUEST, "invalid semver version");
    };

    let Some(updater_dir) = &state.updater_dir else {
        return no_content_response(false);
    };

    if is_paused(updater_dir).await {
        return no_content_response(true);
    }

    let release = match read_manifest(updater_dir).await {
        ManifestLoad::Ok(r) => r,
        ManifestLoad::Missing => return no_content_response(false),
        ManifestLoad::Invalid => {
            tracing::warn!("updater manifest is unreadable or invalid JSON");
            return error_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "release manifest unavailable",
            );
        }
    };

    let Some(release_ver) = parse_semver(&release.version) else {
        tracing::warn!("updater manifest has invalid semver version");
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "invalid release manifest version",
        );
    };

    if release_ver <= current_ver {
        return no_content_response(false);
    }

    let platform_key = format!("{target}-{arch}");
    let Some(platform) = release.platforms.get(&platform_key) else {
        return no_content_response(false);
    };

    if !is_safe_filename(&platform.filename) {
        tracing::warn!("updater manifest contains unsafe artifact filename");
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "unsafe release artifact filename",
        );
    }

    let Some(origin) = state
        .public_base_url
        .as_deref()
        .and_then(validate_public_base_url)
    else {
        tracing::warn!("updater PUBLIC_BASE_URL is missing or invalid; failing closed");
        return error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "updater public base URL is not configured",
        );
    };

    let Some(_) = resolve_contained_file(updater_dir, &platform.filename).await else {
        tracing::warn!("updater release artifact missing or escapes updater directory");
        return error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "release artifact unavailable",
        );
    };

    let Ok(signature) = resolve_signature(updater_dir, platform).await else {
        tracing::warn!("updater release signature unavailable or invalid");
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "release signature unavailable",
        );
    };

    let url = format!("{origin}/api/v1/updates/download/{}", platform.filename);

    no_store_json(
        StatusCode::OK,
        TauriUpdateResponse {
            version: release.version,
            notes: release.notes,
            pub_date: release.pub_date,
            url,
            signature,
        },
    )
}

pub async fn download_file(
    State(state): State<AppState>,
    AxumPath(filename): AxumPath<String>,
) -> Response {
    if !is_safe_filename(&filename) {
        return error_response(StatusCode::BAD_REQUEST, "invalid filename");
    }

    let Some(updater_dir) = &state.updater_dir else {
        return not_found_response();
    };

    if is_paused(updater_dir).await {
        return paused_service_unavailable();
    }

    let release = match read_manifest(updater_dir).await {
        ManifestLoad::Ok(r) => r,
        ManifestLoad::Missing => return not_found_response(),
        ManifestLoad::Invalid => {
            tracing::warn!("updater manifest invalid while serving download");
            return error_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "release manifest unavailable",
            );
        }
    };

    let allowlisted = release.platforms.values().any(|p| p.filename == filename);
    if !allowlisted {
        return not_found_response();
    }

    let Some(canonical_file) = resolve_contained_file(updater_dir, &filename).await else {
        return not_found_response();
    };

    let file = match tokio::fs::File::open(&canonical_file).await {
        Ok(f) => f,
        Err(_) => return not_found_response(),
    };

    let meta = match file.metadata().await {
        Ok(m) if m.is_file() => m,
        _ => return not_found_response(),
    };

    let content_length = meta.len().to_string();
    let stream = ReaderStream::with_capacity(file, STREAM_CHUNK_BYTES);

    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "application/octet-stream")
        .header(CONTENT_LENGTH, content_length)
        .header(CACHE_CONTROL, "no-store")
        .header("x-content-type-options", "nosniff")
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

enum ManifestLoad {
    Ok(ReleaseManifest),
    Missing,
    Invalid,
}

async fn read_manifest(updater_dir: &Path) -> ManifestLoad {
    let manifest_path = updater_dir.join("releases.json");
    let bytes = match tokio::fs::read(&manifest_path).await {
        Ok(b) => b,
        Err(err) if err.kind() == ErrorKind::NotFound => return ManifestLoad::Missing,
        Err(_) => return ManifestLoad::Invalid,
    };

    match serde_json::from_slice::<ReleaseManifest>(&bytes) {
        Ok(release) => ManifestLoad::Ok(release),
        Err(_) => ManifestLoad::Invalid,
    }
}

async fn is_paused(updater_dir: &Path) -> bool {
    let pause_path = updater_dir.join("paused.json");
    let bytes = match tokio::fs::read(&pause_path).await {
        Ok(b) => b,
        Err(err) if err.kind() == ErrorKind::NotFound => return false,
        Err(_) => {
            tracing::warn!("updater pause flag unreadable; failing safe as paused");
            return true;
        }
    };

    match serde_json::from_slice::<PauseFlag>(&bytes) {
        Ok(flag) => flag.paused,
        Err(_) => {
            tracing::warn!("updater pause flag invalid JSON; failing safe as paused");
            true
        }
    }
}

async fn resolve_contained_file(updater_dir: &Path, filename: &str) -> Option<PathBuf> {
    if !is_safe_filename(filename) {
        return None;
    }

    let canonical_dir = tokio::fs::canonicalize(updater_dir).await.ok()?;
    let candidate = canonical_dir.join(filename);
    let canonical_file = tokio::fs::canonicalize(&candidate).await.ok()?;

    if !canonical_file.starts_with(&canonical_dir)
        || canonical_file.parent() != Some(canonical_dir.as_path())
    {
        return None;
    }

    let meta = tokio::fs::metadata(&canonical_file).await.ok()?;
    if !meta.is_file() {
        return None;
    }

    Some(canonical_file)
}

async fn resolve_signature(updater_dir: &Path, platform: &PlatformRelease) -> Result<String, ()> {
    if let Some(sig) = &platform.signature {
        let trimmed = sig.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }

    let sig_filename = platform
        .signature_file
        .clone()
        .unwrap_or_else(|| format!("{}.sig", platform.filename));
    if !is_safe_filename(&sig_filename) {
        return Err(());
    }

    let sig_path = resolve_contained_file(updater_dir, &sig_filename)
        .await
        .ok_or(())?;
    let raw = tokio::fs::read_to_string(&sig_path).await.map_err(|_| ())?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(());
    }
    Ok(trimmed.to_string())
}

fn is_valid_segment(s: &str) -> bool {
    (1..=32).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

fn is_safe_filename(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.contains("..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
}

fn validate_public_base_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let (scheme_raw, rest) = trimmed.split_once("://")?;
    let scheme = scheme_raw.to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return None;
    }
    if rest.is_empty()
        || rest.bytes().any(|b| {
            b <= b' '
                || b == 0x7f
                || matches!(b, b'/' | b'\\' | b'?' | b'#' | b'@')
        })
    {
        return None;
    }

    let (host, port) = if let Some(after_bracket) = rest.strip_prefix('[') {
        let (addr_str, remainder) = after_bracket.split_once(']')?;
        let ipv6 = Ipv6Addr::from_str(addr_str).ok()?;
        let port = parse_optional_port(remainder)?;
        (format!("[{ipv6}]"), port)
    } else {
        let (host_raw, port_opt) = match rest.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (rest, None),
        };
        if port_opt.is_some_and(|p| p.contains(':')) {
            return None;
        }
        let host_lower = host_raw.to_ascii_lowercase();
        if !is_valid_host(&host_lower) {
            return None;
        }
        let port = match port_opt {
            Some(p) => Some(parse_port(p)?),
            None => None,
        };
        (host_lower, port)
    };

    if scheme == "http" && host != "127.0.0.1" && host != "localhost" {
        return None;
    }

    match port {
        Some(p) => Some(format!("{scheme}://{host}:{p}")),
        None => Some(format!("{scheme}://{host}")),
    }
}

fn parse_optional_port(remainder: &str) -> Option<Option<u16>> {
    if remainder.is_empty() {
        return Some(None);
    }
    let port_str = remainder.strip_prefix(':')?;
    Some(Some(parse_port(port_str)?))
}

fn parse_port(s: &str) -> Option<u16> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let p = s.parse::<u16>().ok()?;
    (p > 0).then_some(p)
}

fn is_valid_host(host: &str) -> bool {
    if host.is_empty() || host.starts_with('.') || host.ends_with('.') {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    })
}

fn parse_semver(input: &str) -> Option<SemVer> {
    if input.is_empty() {
        return None;
    }

    let (without_build, build_opt) = match input.split_once('+') {
        Some((before, build)) => (before, Some(build)),
        None => (input, None),
    };

    if let Some(build) = build_opt {
        if build.is_empty() || !build.split('.').all(is_valid_build_id) {
            return None;
        }
    }

    let (core, pre_opt) = match without_build.split_once('-') {
        Some((before, pre)) => (before, Some(pre)),
        None => (without_build, None),
    };

    let mut parts = core.split('.');
    let major = parse_numeric_core(parts.next()?)?;
    let minor = parse_numeric_core(parts.next()?)?;
    let patch = parse_numeric_core(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }

    let prerelease = match pre_opt {
        Some(pre) => {
            if pre.is_empty() {
                return None;
            }
            let mut ids = Vec::new();
            for raw in pre.split('.') {
                ids.push(parse_prerelease_id(raw)?);
            }
            ids
        }
        None => Vec::new(),
    };

    Some(SemVer {
        major,
        minor,
        patch,
        prerelease,
    })
}

fn parse_numeric_core(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if s.len() > 1 && s.starts_with('0') {
        return None;
    }
    s.parse::<u64>().ok()
}

fn is_valid_build_id(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn parse_prerelease_id(s: &str) -> Option<PreId> {
    if !is_valid_build_id(s) {
        return None;
    }
    if s.bytes().all(|b| b.is_ascii_digit()) {
        if s.len() > 1 && s.starts_with('0') {
            return None;
        }
        Some(PreId::Numeric(s.to_string()))
    } else {
        Some(PreId::AlphaNum(s.to_string()))
    }
}

fn no_store_json<T: Serialize>(status: StatusCode, payload: T) -> Response {
    let mut resp = (status, Json(payload)).into_response();
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn error_response(status: StatusCode, message: &str) -> Response {
    no_store_json(
        status,
        UpdaterError {
            error: message.to_string(),
        },
    )
}

fn not_found_response() -> Response {
    let mut resp = StatusCode::NOT_FOUND.into_response();
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn no_content_response(paused: bool) -> Response {
    let mut resp = StatusCode::NO_CONTENT.into_response();
    let headers = resp.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if paused {
        headers.insert(PAUSED_HEADER, HeaderValue::from_static("true"));
    }
    resp
}

fn paused_service_unavailable() -> Response {
    let mut resp = error_response(StatusCode::SERVICE_UNAVAILABLE, "updates are paused");
    resp.headers_mut()
        .insert(PAUSED_HEADER, HeaderValue::from_static("true"));
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_ordering_and_validation() {
        assert!(parse_semver("1.0.0-alpha").unwrap() < parse_semver("1.0.0-alpha.1").unwrap());
        assert!(parse_semver("1.0.0-alpha.1").unwrap() < parse_semver("1.0.0-alpha.beta").unwrap());
        assert!(parse_semver("1.0.0-alpha.beta").unwrap() < parse_semver("1.0.0-beta").unwrap());
        assert!(parse_semver("1.0.0-beta").unwrap() < parse_semver("1.0.0-beta.2").unwrap());
        assert!(parse_semver("1.0.0-beta.2").unwrap() < parse_semver("1.0.0-beta.11").unwrap());
        assert!(parse_semver("1.0.0-beta.11").unwrap() < parse_semver("1.0.0-rc.1").unwrap());
        assert!(parse_semver("1.0.0-rc.1").unwrap() < parse_semver("1.0.0").unwrap());
        assert!(parse_semver("1.0.0-1").unwrap() < parse_semver("1.0.0-alpha").unwrap());
        assert!(parse_semver("1.0.0-2").unwrap() < parse_semver("1.0.0-10").unwrap());
        assert_eq!(
            parse_semver("1.0.0+build.1").unwrap().cmp(&parse_semver("1.0.0+build.2").unwrap()),
            Ordering::Equal
        );
        assert!(parse_semver("0.9.9").unwrap() < parse_semver("0.10.0").unwrap());
        assert!(parse_semver("1.2.3").unwrap() < parse_semver("2.0.0").unwrap());

        for bad in [
            "",
            "1.0",
            "1",
            "1.0.0.0",
            "v1.0.0",
            "01.0.0",
            "1.01.0",
            "1.0.01",
            "1.0.0-01",
            "1.0.0-",
            "1.0.0+",
            "1.0.0-alpha..1",
            "1.0.0+build..1",
            "abc",
            "../",
            " 1.0.0",
            "1.0.0 ",
        ] {
            assert!(parse_semver(bad).is_none(), "expected invalid semver: {bad}");
        }
    }

    #[test]
    fn public_base_url_validation() {
        assert_eq!(
            validate_public_base_url("https://pos.example.ts.net/").as_deref(),
            Some("https://pos.example.ts.net")
        );
        assert_eq!(
            validate_public_base_url("https://POS.Example.ts.net:8443///").as_deref(),
            Some("https://pos.example.ts.net:8443")
        );
        assert_eq!(
            validate_public_base_url("http://127.0.0.1:8080/").as_deref(),
            Some("http://127.0.0.1:8080")
        );
        assert_eq!(
            validate_public_base_url("http://localhost:8080").as_deref(),
            Some("http://localhost:8080")
        );
        assert_eq!(
            validate_public_base_url("http://LOCALHOST").as_deref(),
            Some("http://localhost")
        );
        for bad in [
            "",
            "http://pos.example.ts.net",
            "http://100.64.0.1:8080",
            "http://127.0.0.1.evil.com",
            "http://localhost.evil.com:8080",
            "http://[::1]:8080",
            "https://user:pass@pos.example.ts.net",
            "https://pos.example.ts.net?foo=bar",
            "https://pos.example.ts.net#frag",
            "https://pos.example.ts.net/subpath",
            "ftp://pos.example.ts.net",
            "https://pos.example.ts.net:0",
            "https://pos.example.ts.net:99999",
            "https://",
        ] {
            assert!(
                validate_public_base_url(bad).is_none(),
                "expected invalid PUBLIC_BASE_URL: {bad}"
            );
        }
    }

    #[test]
    fn segment_and_filename_validation() {
        assert!(is_valid_segment("windows"));
        assert!(is_valid_segment("x86_64"));
        assert!(is_valid_segment("linux-arm64"));
        assert!(!is_valid_segment(""));
        assert!(!is_valid_segment("Windows"));
        assert!(!is_valid_segment("a".repeat(33).as_str()));
        assert!(!is_valid_segment("../windows"));

        assert!(is_safe_filename("pos-desktop_0.2.0_x64-setup.exe"));
        assert!(!is_safe_filename(""));
        assert!(!is_safe_filename(".hidden"));
        assert!(!is_safe_filename("a..b.exe"));
        assert!(!is_safe_filename("sub/file.exe"));
        assert!(!is_safe_filename("sub\\file.exe"));
        assert!(!is_safe_filename("file\0.exe"));
        assert!(!is_safe_filename("file%2f.exe"));
        assert!(!is_safe_filename("file name.exe"));
    }
}
