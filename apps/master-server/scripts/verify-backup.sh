#!/usr/bin/env bash
set -euo pipefail

# Verifies SHA-256 checksum, optional manifest.json, age decryption, zstd integrity, and pg_restore TOC.
# Usage:
#   ./verify-backup.sh <archive_path.dump.zst.age> [age_identity_file]

if [[ $# -lt 1 ]]; then
  echo "Usage: $0 <archive_path.dump.zst.age> [age_identity_file]" >&2
  exit 1
fi

ARCHIVE_PATH="$1"
AGE_IDENTITY="${2:-}"

command -v sha256sum >/dev/null 2>&1 || { echo "Missing required tool: sha256sum" >&2; exit 1; }
[[ -f "$ARCHIVE_PATH" ]] || { echo "Archive not found: $ARCHIVE_PATH" >&2; exit 1; }

ACTUAL_SHA="$(sha256sum "$ARCHIVE_PATH" | awk '{print $1}')"
SHA_PATH="${ARCHIVE_PATH}.sha256"
if [[ -f "$SHA_PATH" ]]; then
  EXPECTED_SHA="$(awk '{print $1}' "$SHA_PATH")"
  if [[ "$EXPECTED_SHA" != "$ACTUAL_SHA" ]]; then
    echo "SHA-256 mismatch: expected ${EXPECTED_SHA}, got ${ACTUAL_SHA}" >&2
    exit 1
  fi
  echo "OK: .sha256 verified (${ACTUAL_SHA})"
fi

MANIFEST_PATH="${ARCHIVE_PATH%.dump.zst.age}.manifest.json"
if [[ -f "$MANIFEST_PATH" ]]; then
  if ! grep -q "\"sha256\": *\"${ACTUAL_SHA}\"" "$MANIFEST_PATH"; then
    echo "Manifest SHA-256 mismatch in ${MANIFEST_PATH}" >&2
    exit 1
  fi
  echo "OK: manifest.json verified"
fi

if [[ -n "$AGE_IDENTITY" ]]; then
  [[ -f "$AGE_IDENTITY" ]] || { echo "Identity file not found: $AGE_IDENTITY" >&2; exit 1; }
  for bin in age zstd pg_restore; do
    command -v "$bin" >/dev/null 2>&1 || { echo "Missing required tool: $bin" >&2; exit 1; }
  done

  TMP_DUMP="$(mktemp "${TMPDIR:-/tmp}/pos_verify_XXXXXX.dump")"
  trap 'rm -f "$TMP_DUMP"' EXIT

  age --decrypt -i "$AGE_IDENTITY" "$ARCHIVE_PATH" | zstd -t -q -
  age --decrypt -i "$AGE_IDENTITY" "$ARCHIVE_PATH" | zstd -d -q -c - > "$TMP_DUMP"
  pg_restore --list "$TMP_DUMP" >/dev/null
  echo "OK: age decrypt + zstd integrity + pg_restore TOC verified"
fi
