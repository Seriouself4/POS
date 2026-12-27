use std::collections::HashMap;
use std::fs;
use std::net::SocketAddr;
use std::path::Path;

use axum::http::StatusCode;
use chrono::Utc;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use master_server::routes::updater::{
    PlatformRelease, ReleaseManifest, TauriUpdateResponse, UpdaterStatusResponse,
};
use master_server::routes::{build_router, AppState};
use sqlx::postgres::PgPoolOptions;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

struct TestServer {
    base_url: String,
    handle: JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

fn lazy_pool() -> sqlx::PgPool {
    PgPoolOptions::new()
        .connect_lazy("postgres://postgres@127.0.0.1:1/pos_master")
        .expect("lazy pool")
}

async fn spawn_updater_server(
    updater_dir: Option<&Path>,
    public_base_url: Option<&str>,
    use_bound_url: bool,
) -> TestServer {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let addr: SocketAddr = listener.local_addr().expect("local addr");
    let base_url = format!("http://{addr}");
    let mut state = AppState::new(lazy_pool()).with_admin_token("super-secret-admin-token");
    if let Some(dir) = updater_dir {
        state = state.with_updater_dir(dir);
    }
    if use_bound_url {
        state = state.with_public_base_url(&base_url);
    } else if let Some(u) = public_base_url {
        state = state.with_public_base_url(u);
    }
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(state)).await;
    });
    TestServer { base_url, handle }
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn base64_decode(input: &str) -> Vec<u8> {
    fn val(b: u8) -> u8 {
        match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => 0,
        }
    }
    let bytes: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        if chunk.len() < 4 {
            break;
        }
        let n = ((val(chunk[0]) as u32) << 18)
            | ((val(chunk[1]) as u32) << 12)
            | ((val(chunk[2]) as u32) << 6)
            | (val(chunk[3]) as u32);
        out.push((n >> 16) as u8);
        if chunk[2] != b'=' {
            out.push((n >> 8) as u8);
        }
        if chunk[3] != b'=' {
            out.push(n as u8);
        }
    }
    out
}

fn write_release(dir: &Path, version: &str, filename: &str, payload: &[u8], use_file_alias: bool) -> VerifyingKey {
    fs::write(dir.join(filename), payload).unwrap();
    let signing_key = SigningKey::from_bytes(&[7u8; 32]);
    let verifying_key = signing_key.verifying_key();
    let sig_b64 = base64_encode(&signing_key.sign(payload).to_bytes());
    let sig_file = format!("{filename}.sig");
    fs::write(dir.join(&sig_file), &sig_b64).unwrap();

    if use_file_alias {
        let json = serde_json::json!({
            "version": version,
            "notes": "release notes",
            "pub_date": Utc::now().to_rfc3339(),
            "platforms": {
                "windows-x86_64": {
                    "file": filename,
                    "signature_file": sig_file,
                }
            }
        });
        fs::write(dir.join("releases.json"), serde_json::to_vec(&json).unwrap()).unwrap();
    } else {
        let mut platforms = HashMap::new();
        platforms.insert(
            "windows-x86_64".to_string(),
            PlatformRelease {
                filename: filename.to_string(),
                signature: None,
                signature_file: Some(sig_file),
            },
        );
        let manifest = ReleaseManifest {
            version: version.to_string(),
            notes: "release notes".to_string(),
            pub_date: Utc::now(),
            platforms,
        };
        fs::write(
            dir.join("releases.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
    }
    verifying_key
}

#[tokio::test]
async fn updater_semver_segments_and_arch_enforcement() {
    let dir = TempDir::new().unwrap();
    let _vk = write_release(dir.path(), "1.2.0", "pos_1.2.0_x64.exe", b"payload-1.2.0", true);
    let server = spawn_updater_server(Some(dir.path()), None, true).await;
    let client = reqwest::Client::new();

    // Prerelease < release -> 200
    for older in ["0.9.9", "1.1.9", "1.2.0-alpha", "1.2.0-rc.10", "1.2.0-1"] {
        let resp = client
            .get(format!("{}/api/v1/updates/windows/x86_64/{older}", server.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "expected 200 for {older}");
    }

    // Equal (incl. build metadata) and newer -> 204
    for current_or_newer in ["1.2.0", "1.2.0+build.42", "1.2.1-alpha", "1.10.0", "2.0.0"] {
        let resp = client
            .get(format!(
                "{}/api/v1/updates/windows/x86_64/{current_or_newer}",
                server.base_url
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::NO_CONTENT,
            "expected 204 for {current_or_newer}"
        );
    }

    // Malformed versions -> 400
    for bad_ver in ["1.0", "abc", "v1.0.0", "01.0.0", "1.2.0-01"] {
        let resp = client
            .get(format!("{}/api/v1/updates/windows/x86_64/{bad_ver}", server.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "expected 400 for {bad_ver}"
        );
    }

    // Invalid target/arch -> 400
    for (t, a) in [("Windows", "x86_64"), ("windows", "X86_64"), ("win.dows", "x86_64")] {
        let resp = client
            .get(format!("{}/api/v1/updates/{t}/{a}/0.1.0", server.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "expected 400 for {t}/{a}");
    }

    // Absent architecture -> 204 (never falls back to bare target)
    let wrong_arch = client
        .get(format!("{}/api/v1/updates/windows/aarch64/0.1.0", server.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_arch.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn updater_public_base_url_fails_closed_and_emits_same_origin_https() {
    let dir = TempDir::new().unwrap();
    let artifact = "pos_2.0.0_x64.exe";
    write_release(dir.path(), "2.0.0", artifact, b"payload-2.0.0", false);
    let client = reqwest::Client::new();

    // Missing PUBLIC_BASE_URL fails closed with 503 (never uses Host header)
    let unset = spawn_updater_server(Some(dir.path()), None, false).await;
    let resp = client
        .get(format!("{}/api/v1/updates/windows/x86_64/1.0.0", unset.base_url))
        .header("host", "attacker.example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);

    // Non-HTTPS non-loopback fails closed with 503
    for bad in [
        "http://100.64.0.1:8080",
        "http://master.example.ts.net",
        "https://user:pass@master.example.ts.net",
        "https://master.example.ts.net/extra",
        "https://master.example.ts.net?x=1",
    ] {
        let srv = spawn_updater_server(Some(dir.path()), Some(bad), false).await;
        let resp = client
            .get(format!("{}/api/v1/updates/windows/x86_64/1.0.0", srv.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "expected 503 for {bad}"
        );
    }

    // Valid HTTPS emits exact same-origin URL
    let https_srv = spawn_updater_server(
        Some(dir.path()),
        Some("https://pos.example.ts.net:8443/"),
        false,
    )
    .await;
    let resp = client
        .get(format!("{}/api/v1/updates/windows/x86_64/1.0.0", https_srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: TauriUpdateResponse = resp.json().await.unwrap();
    assert_eq!(
        body.url,
        format!("https://pos.example.ts.net:8443/api/v1/updates/download/{artifact}")
    );
}

#[tokio::test]
async fn updater_pause_flag_and_resume() {
    let dir = TempDir::new().unwrap();
    let artifact = "pos_1.5.0_x64.exe";
    write_release(dir.path(), "1.5.0", artifact, b"payload-1.5.0", false);
    let srv = spawn_updater_server(Some(dir.path()), None, true).await;
    let client = reqwest::Client::new();

    // Paused = true
    fs::write(dir.path().join("paused.json"), r#"{"paused":true,"reason":"qa"}"#).unwrap();
    let chk = client
        .get(format!("{}/api/v1/updates/windows/x86_64/1.0.0", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(chk.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        chk.headers().get("x-pos-updater-paused").and_then(|v| v.to_str().ok()),
        Some("true")
    );
    let dl = client
        .get(format!("{}/api/v1/updates/download/{artifact}", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(dl.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        dl.headers().get("x-pos-updater-paused").and_then(|v| v.to_str().ok()),
        Some("true")
    );

    // Invalid JSON paused.json -> fail-safe pause
    fs::write(dir.path().join("paused.json"), "{corrupt").unwrap();
    let chk2 = client
        .get(format!("{}/api/v1/updates/windows/x86_64/1.0.0", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(chk2.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        chk2.headers().get("x-pos-updater-paused").and_then(|v| v.to_str().ok()),
        Some("true")
    );

    // Removing paused.json resumes normal 200
    fs::remove_file(dir.path().join("paused.json")).unwrap();
    let resumed = client
        .get(format!("{}/api/v1/updates/windows/x86_64/1.0.0", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(resumed.status(), StatusCode::OK);
}

#[tokio::test]
async fn updater_download_security_allowlist_and_symlinks() {
    let dir = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    let secret_file = outside.path().join("secret.exe");
    fs::write(&secret_file, b"top-secret").unwrap();

    let artifact = "pos_1.3.0_x64.exe";
    write_release(dir.path(), "1.3.0", artifact, b"payload-1.3.0", false);
    fs::write(dir.path().join("random.bin"), b"not-listed").unwrap();

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&secret_file, dir.path().join("escape.exe")).unwrap();
    }

    let srv = spawn_updater_server(Some(dir.path()), None, true).await;
    let client = reqwest::Client::new();

    // Unlisted files in updater dir -> 404
    for unlisted in ["releases.json", "random.bin", &format!("{artifact}.sig"), "escape.exe"] {
        let resp = client
            .get(format!("{}/api/v1/updates/download/{unlisted}", srv.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::NOT_FOUND,
            "expected 404 for unlisted file {unlisted}"
        );
    }

    // Unsafe traversal/encoded names -> 400 or 404
    for bad in [".hidden", "a..b.exe", "sub%2Ffile.exe", "sub%5Cfile.exe", "bad%20name.exe"] {
        let resp = client
            .get(format!("{}/api/v1/updates/download/{bad}", srv.base_url))
            .send()
            .await
            .unwrap();
        assert!(
            resp.status() == StatusCode::BAD_REQUEST || resp.status() == StatusCode::NOT_FOUND,
            "expected 400/404 for {bad}, got {}",
            resp.status()
        );
    }
}

#[tokio::test]
async fn updater_concurrent_streaming_downloads_and_status_redaction() {
    let dir = TempDir::new().unwrap();
    let artifact = "pos_3.0.0_x64.exe";
    let payload: Vec<u8> = (0..(512 * 1024)).map(|i| (i % 251) as u8).collect();
    let verifying_key = write_release(dir.path(), "3.0.0", artifact, &payload, true);
    let srv = spawn_updater_server(Some(dir.path()), None, true).await;
    let client = reqwest::Client::new();

    // Check /status redaction (no paths, no secrets, no bearer tokens)
    let status_resp = client
        .get(format!("{}/api/v1/updates/status", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(status_resp.status(), StatusCode::OK);
    let raw_status = status_resp.text().await.unwrap();
    let dir_str = dir.path().to_string_lossy();
    assert!(!raw_status.contains(dir_str.as_ref()), "status leaked path");
    assert!(!raw_status.contains("super-secret-admin-token"), "status leaked secret");
    let parsed_status: UpdaterStatusResponse = serde_json::from_str(&raw_status).unwrap();
    assert!(parsed_status.configured);
    assert!(!parsed_status.paused);
    assert!(parsed_status.public_base_url_configured);
    assert_eq!(parsed_status.latest_version.as_deref(), Some("3.0.0"));
    assert_eq!(parsed_status.platforms, vec!["windows-x86_64".to_string()]);

    // Verify check response + signature
    let check_resp = client
        .get(format!("{}/api/v1/updates/windows/x86_64/2.9.9", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(check_resp.status(), StatusCode::OK);
    let update: TauriUpdateResponse = check_resp.json().await.unwrap();
    let sig_bytes = base64_decode(&update.signature);
    let sig = Signature::from_slice(&sig_bytes).unwrap();
    verifying_key.verify_strict(&payload, &sig).unwrap();

    // 8 parallel streaming downloads verify exact Content-Length + bytes
    let mut handles = Vec::new();
    for _ in 0..8 {
        let c = client.clone();
        let url = update.url.clone();
        let expected_len = payload.len();
        let expected = payload.clone();
        handles.push(tokio::spawn(async move {
            let resp = c.get(&url).send().await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            assert_eq!(
                resp.headers()
                    .get("content-type")
                    .and_then(|v| v.to_str().ok()),
                Some("application/octet-stream")
            );
            assert_eq!(
                resp.headers()
                    .get("cache-control")
                    .and_then(|v| v.to_str().ok()),
                Some("no-store")
            );
            assert_eq!(
                resp.headers()
                    .get("content-length")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<usize>().ok()),
                Some(expected_len)
            );
            let bytes = resp.bytes().await.unwrap();
            assert_eq!(bytes.as_ref(), expected.as_slice());
        }));
    }
    for h in handles {
        h.await.unwrap();
    }
}
