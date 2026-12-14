#!/usr/bin/env bash
set -euo pipefail

# Decrypts, decompresses, and restores an encrypted POS backup archive into PostgreSQL.
# Usage:
#   ./restore.sh <archive_path.dump.zst.age> <age_identity_file> <target_database_url>

if [[ $# -lt 3 ]]; then
  echo "Usage: $0 <archive_path.dump.zst.age> <age_identity_file> <target_database_url>" >&2
  exit 1
fi

ARCHIVE_PATH="$1"
AGE_IDENTITY="$2"
TARGET_DATABASE_URL="$3"

for bin in age zstd pg_restore sha256sum; do
  command -v "$bin" >/dev/null 2>&1 || { echo "Missing required tool: $bin" >&2; exit 1; }
done

[[ -f "$ARCHIVE_PATH" ]] || { echo "Archive not found: $ARCHIVE_PATH" >&2; exit 1; }
[[ -f "$AGE_IDENTITY" ]] || { echo "Identity file not found: $AGE_IDENTITY" >&2; exit 1; }

SHA_PATH="${ARCHIVE_PATH}.sha256"
if [[ -f "$SHA_PATH" ]]; then
  EXPECTED_SHA="$(awk '{print $1}' "$SHA_PATH")"
  ACTUAL_SHA="$(sha256sum "$ARCHIVE_PATH" | awk '{print $1}')"
  if [[ "$EXPECTED_SHA" != "$ACTUAL_SHA" ]]; then
    echo "SHA-256 mismatch: expected ${EXPECTED_SHA}, got ${ACTUAL_SHA}" >&2
    exit 1
  fi
fi

TMP_DUMP="$(mktemp "${TMPDIR:-/tmp}/pos_restore_XXXXXX.dump")"
cleanup() {
  rm -f "$TMP_DUMP"
}
trap cleanup EXIT

age --decrypt -i "$AGE_IDENTITY" "$ARCHIVE_PATH" | zstd -d -q -c - > "$TMP_DUMP"

pg_restore \
  --clean \
  --if-exists \
  --no-owner \
  --no-privileges \
  -d "$TARGET_DATABASE_URL" \
  "$TMP_DUMP"

echo "Restore completed into target database from ${ARCHIVE_PATH}"
