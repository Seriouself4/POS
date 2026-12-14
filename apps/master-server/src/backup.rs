//! Encrypted PostgreSQL backup pipeline (`pg_dump` -> `zstd` -> `age` + SHA-256 manifest)
//! with local + Google Drive target directories, 30-day rotation, verification, and restore.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Duration, NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::crypto::{constant_time_eq, sha256_file};

#[derive(Debug, Clone)]
pub struct BackupConfig {
    pub database_url: String,
    pub local_dir: PathBuf,
    pub gdrive_dir: Option<PathBuf>,
    pub age_recipient: String,
    pub retention_days: i64,
    pub prefix: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackupManifest {
    pub archive_filename: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub created_at: DateTime<Utc>,
    pub encrypted: bool,
    pub compression: String,
    pub format: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupRunResult {
    pub archive_path: PathBuf,
    pub sha256_path: PathBuf,
    pub manifest_path: PathBuf,
    pub gdrive_archive_path: Option<PathBuf>,
    pub manifest: BackupManifest,
    pub pruned_files: usize,
}

/// Runs `pg_dump --format=custom` -> `zstd` -> `age -r <recipient>`, writes `.sha256` and
/// `.manifest.json`, copies artifacts to `gdrive_dir` (if configured), and rotates old backups.
pub fn run_backup(config: &BackupConfig) -> Result<BackupRunResult> {
    fs::create_dir_all(&config.local_dir).context("failed to create local backup directory")?;
    if let Some(gdrive_dir) = &config.gdrive_dir {
        fs::create_dir_all(gdrive_dir).context("failed to create gdrive backup directory")?;
    }

    let now = Utc::now();
    let stamp = now.format("%Y%m%dT%H%M%SZ");
    let base_name = format!("{}_{}", config.prefix, stamp);
    let archive_filename = format!("{base_name}.dump.zst.age");
    let sha_filename = format!("{archive_filename}.sha256");
    let manifest_filename = format!("{base_name}.manifest.json");

    let archive_path = config.local_dir.join(&archive_filename);
    let temp_archive_path = config.local_dir.join(format!(".{archive_filename}.tmp"));

    let pg_dump_out = Command::new("pg_dump")
        .arg("--format=custom")
        .arg("--no-owner")
        .arg("--no-privileges")
        .arg(&config.database_url)
        .output()
        .context("failed to spawn pg_dump")?;
    if !pg_dump_out.status.success() {
        bail!(
            "pg_dump failed ({}): {}",
            pg_dump_out.status,
            String::from_utf8_lossy(&pg_dump_out.stderr)
        );
    }

    let mut zstd_child = Command::new("zstd")
        .args(["-q", "-T0", "-c", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("failed to spawn zstd")?;
    if let Some(mut stdin) = zstd_child.stdin.take() {
        stdin
            .write_all(&pg_dump_out.stdout)
            .context("failed to pipe pg_dump to zstd")?;
    }
    let zstd_out = zstd_child
        .wait_with_output()
        .context("failed waiting for zstd")?;
    if !zstd_out.status.success() {
        bail!(
            "zstd compression failed ({}): {}",
            zstd_out.status,
            String::from_utf8_lossy(&zstd_out.stderr)
        );
    }

    let mut age_child = Command::new("age")
        .args(["-r", &config.age_recipient, "-o"])
        .arg(&temp_archive_path)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("failed to spawn age")?;
    if let Some(mut stdin) = age_child.stdin.take() {
        stdin
            .write_all(&zstd_out.stdout)
            .context("failed to pipe compressed dump to age")?;
    }
    let age_out = age_child
        .wait_with_output()
        .context("failed waiting for age")?;
    if !age_out.status.success() {
        let _ = fs::remove_file(&temp_archive_path);
        bail!(
            "age encryption failed ({}): {}",
            age_out.status,
            String::from_utf8_lossy(&age_out.stderr)
        );
    }

    fs::rename(&temp_archive_path, &archive_path).context("failed to finalize backup archive")?;

    let sha256 = sha256_file(&archive_path)?;
    let size_bytes = fs::metadata(&archive_path)?.len();
    let manifest = BackupManifest {
        archive_filename: archive_filename.clone(),
        sha256: sha256.clone(),
        size_bytes,
        created_at: now,
        encrypted: true,
        compression: "zstd".to_string(),
        format: "pg_dump_custom".to_string(),
    };

    let sha_path = config.local_dir.join(&sha_filename);
    fs::write(&sha_path, format!("{sha256}  {archive_filename}\n"))
        .context("failed to write .sha256 file")?;

    let manifest_path = config.local_dir.join(&manifest_filename);
    let manifest_json = serde_json::to_vec_pretty(&manifest)?;
    fs::write(&manifest_path, &manifest_json).context("failed to write manifest.json")?;

    let mut gdrive_archive_path = None;
    if let Some(gdrive_dir) = &config.gdrive_dir {
        let dst_archive = gdrive_dir.join(&archive_filename);
        let dst_sha = gdrive_dir.join(&sha_filename);
        let dst_manifest = gdrive_dir.join(&manifest_filename);
        fs::copy(&archive_path, &dst_archive).context("failed to copy archive to gdrive dir")?;
        fs::copy(&sha_path, &dst_sha).context("failed to copy sha256 to gdrive dir")?;
        fs::copy(&manifest_path, &dst_manifest).context("failed to copy manifest to gdrive dir")?;
        gdrive_archive_path = Some(dst_archive);
    }

    let mut pruned_files = rotate_backups(&config.local_dir, &config.prefix, config.retention_days, now)?;
    if let Some(gdrive_dir) = &config.gdrive_dir {
        pruned_files += rotate_backups(gdrive_dir, &config.prefix, config.retention_days, now)?;
    }

    Ok(BackupRunResult {
        archive_path,
        sha256_path: sha_path,
        manifest_path,
        gdrive_archive_path,
        manifest,
        pruned_files,
    })
}

/// Deletes backup artifacts older than `retention_days` relative to `now` based on filename
/// timestamp (`<prefix>_YYYYMMDDTHHMMSSZ...`) or file modification time as fallback.
pub fn rotate_backups(
    dir: &Path,
    prefix: &str,
    retention_days: i64,
    now: DateTime<Utc>,
) -> Result<usize> {
    if !dir.exists() {
        return Ok(0);
    }
    let cutoff = now - Duration::days(retention_days);
    let mut removed = 0usize;

    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with(prefix) {
            continue;
        }
        let is_backup_artifact = name.ends_with(".dump.zst.age")
            || name.ends_with(".dump.zst.age.sha256")
            || name.ends_with(".manifest.json");
        if !is_backup_artifact {
            continue;
        }

        let file_time = parse_backup_timestamp(name, prefix).or_else(|| {
            entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .map(DateTime::<Utc>::from)
        });

        if let Some(ts) = file_time {
            if ts < cutoff {
                fs::remove_file(&path)?;
                removed += 1;
            }
        }
    }

    Ok(removed)
}

fn parse_backup_timestamp(filename: &str, prefix: &str) -> Option<DateTime<Utc>> {
    let rest = filename.strip_prefix(prefix)?.strip_prefix('_')?;
    if rest.len() < 16 {
        return None;
    }
    let ts_str = &rest[..16];
    let naive = NaiveDateTime::parse_from_str(ts_str, "%Y%m%dT%H%M%SZ").ok()?;
    Some(DateTime::from_naive_utc_and_offset(naive, Utc))
}

/// Verifies the `.sha256` checksum, optional `.manifest.json`, and tests `age` decryption + `zstd -t` integrity.
pub fn verify_backup(
    archive_path: &Path,
    sha_path: Option<&Path>,
    manifest_path: Option<&Path>,
    age_identity_path: Option<&Path>,
) -> Result<String> {
    let actual_sha = sha256_file(archive_path)?;

    if let Some(sha_file) = sha_path {
        let contents = fs::read_to_string(sha_file).context("failed to read sha256 file")?;
        let expected = contents
            .split_whitespace()
            .next()
            .context("empty sha256 file")?;
        if !constant_time_eq(actual_sha.as_bytes(), expected.as_bytes()) {
            bail!("sha256 mismatch: expected {expected}, got {actual_sha}");
        }
    }

    if let Some(m_path) = manifest_path {
        let bytes = fs::read(m_path).context("failed to read manifest.json")?;
        let manifest: BackupManifest = serde_json::from_slice(&bytes)?;
        if !constant_time_eq(actual_sha.as_bytes(), manifest.sha256.as_bytes()) {
            bail!(
                "manifest sha256 mismatch: expected {}, got {actual_sha}",
                manifest.sha256
            );
        }
    }

    if let Some(identity) = age_identity_path {
        let decrypted = decrypt_backup_bytes(archive_path, identity)?;
        let mut zstd_test = Command::new("zstd")
            .args(["-t", "-q", "-"])
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("failed to spawn zstd -t")?;
        if let Some(mut stdin) = zstd_test.stdin.take() {
            stdin.write_all(&decrypted)?;
        }
        let out = zstd_test.wait_with_output()?;
        if !out.status.success() {
            bail!(
                "zstd integrity test failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    Ok(actual_sha)
}

fn decrypt_backup_bytes(archive_path: &Path, age_identity_path: &Path) -> Result<Vec<u8>> {
    let age_out = Command::new("age")
        .arg("--decrypt")
        .arg("-i")
        .arg(age_identity_path)
        .arg(archive_path)
        .output()
        .context("failed to spawn age --decrypt")?;
    if !age_out.status.success() {
        bail!(
            "age decryption failed ({}): {}",
            age_out.status,
            String::from_utf8_lossy(&age_out.stderr)
        );
    }
    Ok(age_out.stdout)
}

/// Decrypts, decompresses, and restores a `.dump.zst.age` archive into `target_database_url` via `pg_restore`.
pub fn restore_backup(
    archive_path: &Path,
    age_identity_path: &Path,
    target_database_url: &str,
) -> Result<()> {
    let decrypted = decrypt_backup_bytes(archive_path, age_identity_path)?;

    let mut zstd_child = Command::new("zstd")
        .args(["-d", "-q", "-c", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("failed to spawn zstd -d")?;
    if let Some(mut stdin) = zstd_child.stdin.take() {
        stdin.write_all(&decrypted)?;
    }
    let zstd_out = zstd_child.wait_with_output()?;
    if !zstd_out.status.success() {
        bail!(
            "zstd decompression failed ({}): {}",
            zstd_out.status,
            String::from_utf8_lossy(&zstd_out.stderr)
        );
    }

    let tmp_dump = std::env::temp_dir().join(format!(
        "pos_restore_{}_{}.dump",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::write(&tmp_dump, &zstd_out.stdout)?;

    let restore_out = Command::new("pg_restore")
        .arg("--clean")
        .arg("--if-exists")
        .arg("--no-owner")
        .arg("--no-privileges")
        .arg("-d")
        .arg(target_database_url)
        .arg(&tmp_dump)
        .output()
        .context("failed to spawn pg_restore")?;
    let _ = fs::remove_file(&tmp_dump);

    if !restore_out.status.success() {
        bail!(
            "pg_restore failed ({}): {}",
            restore_out.status,
            String::from_utf8_lossy(&restore_out.stderr)
        );
    }

    Ok(())
}
