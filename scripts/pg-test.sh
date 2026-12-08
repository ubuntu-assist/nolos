#!/usr/bin/env bash
# The runtime's tests against a real Postgres 16, as CI's `runtime/ts (Postgres 16)` and
# `differential` jobs run them, in a throwaway container: started, used, and removed on exit,
# whatever happens. Part of the commit gate (CLAUDE.md rule 8).
#
#   scripts/pg-test.sh            # npm test, the Postgres suites and the differential suite required
#   scripts/pg-test.sh --no-diff  # npm test with the Postgres suites only
#
# Needs docker and node. Builds `nolos` (debug) for the differential suite. The port is free
# unless PG_TEST_PORT is set; nothing is left running.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
diff=1
for arg in "$@"; do
  case "$arg" in
    --no-diff) diff=0 ;;
    *) echo "usage: scripts/pg-test.sh [--no-diff]" >&2; exit 2 ;;
  esac
done

name="nolos-pg-test-$$"
port="${PG_TEST_PORT:-$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')}"

cleanup() { docker rm -f "$name" >/dev/null 2>&1 || true; }
trap cleanup EXIT INT TERM

echo "pg-test: starting postgres:16 as $name on port $port"
docker run -d --name "$name" -e POSTGRES_PASSWORD=postgres -p "127.0.0.1:$port:5432" postgres:16 >/dev/null
# The image restarts the server once after initdb: wait for a real connection over TCP.
for _ in $(seq 1 90); do
  if docker exec "$name" pg_isready -h 127.0.0.1 -U postgres >/dev/null 2>&1 &&
    docker exec "$name" psql -h 127.0.0.1 -U postgres -c 'select 1' >/dev/null 2>&1; then
    break
  fi
  sleep 1
done
docker exec "$name" psql -h 127.0.0.1 -U postgres -c 'select 1' >/dev/null

export NOLOS_PG_URL="postgres://postgres:postgres@127.0.0.1:$port/postgres"
export NOLOS_REQUIRE_PG=1
if [ "$diff" = 1 ]; then
  (cd "$root" && cargo build -q -p nolos-cli)
  export NOLOS_BIN="$root/target/debug/nolos"
  export NOLOS_REQUIRE_DIFF=1
fi

cd "$root/runtime/ts"
echo "pg-test: npm test on $NOLOS_PG_URL$([ "$diff" = 1 ] && echo ', differential suite included')"
npm test
