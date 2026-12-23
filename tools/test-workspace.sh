#!/usr/bin/env bash
# Run Rust tests against a disposable local PostgreSQL cluster.
set -euo pipefail
cd "$(dirname "$0")/.."
export RUSTUP_HOME=/data/Apps/rustup
cluster=$(mktemp -d)
cleanup() {
    if [[ -f "$cluster/data/postmaster.pid" ]]; then
        pg_ctl -D "$cluster/data" -m immediate -w stop || return
    fi
    rm -rf -- "$cluster"
}
trap cleanup EXIT
password=$(openssl rand -hex 24)
initdb -D "$cluster/data" -U postgres --auth-local=trust --auth-host=scram-sha-256 \
    --pwfile=<(printf '%s\n' "$password") --no-locale -E UTF8 >/dev/null
port=$(python3 -c 'import socket
with socket.socket() as sock:
    sock.bind(("127.0.0.1", 0))
    print(sock.getsockname()[1])')
pg_ctl -D "$cluster/data" -l "$cluster/postgres.log" \
    -o "-F -h 127.0.0.1 -p $port -k '$cluster'" -w start
export TEST_DATABASE_URL="postgres://postgres:$password@127.0.0.1:$port/postgres"
cargo test --workspace --locked "$@"
