#!/usr/bin/env bash
# Run the full local CI matrix (cloud PR CI is disabled; see docs/ci-local-verification.md).
#
# Requirements: cargo/rustup, pnpm (corepack), Docker (incl. buildx), and a Docker
# daemon. Heavy steps run serially; do not run this beside another full build.
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$ROOT"

STAMP=$(date -u +%Y%m%dT%H%M%SZ)
LOG_DIR="${LOCAL_CI_LOG_DIR:-$ROOT/.ci-local/$STAMP}"
mkdir -p "$LOG_DIR"

SKIP_DB=0
SKIP_E2E=0
SKIP_SECURITY=0
SKIP_COVERAGE=0
SKIP_IMAGE=0
DRY_RUN=0

usage() {
  cat <<'USAGE'
Usage: deploy/ci/local-all.sh [options]

Runs: backend fmt/clippy/check/test -> db-tests -> frontend verify -> e2e
      -> security (cargo audit + trivy fs) -> coverage -> image build.

Options:
  --skip-db         skip deploy/ci/db-tests.sh
  --skip-e2e        skip Playwright (needs PG16 + backend + Chromium)
  --skip-security   skip cargo audit + trivy fs
  --skip-coverage   skip cargo llvm-cov (non-gating in CI)
  --skip-image      skip deploy/Dockerfile.allinone build
  --dry-run         print the steps and exit (no tools required)
  -h, --help        show this help

Logs: .ci-local/<UTC stamp>/ (override with LOCAL_CI_LOG_DIR).
USAGE
}

while [ $# -gt 0 ]; do
  case "$1" in
    --skip-db) SKIP_DB=1 ;;
    --skip-e2e) SKIP_E2E=1 ;;
    --skip-security) SKIP_SECURITY=1 ;;
    --skip-coverage) SKIP_COVERAGE=1 ;;
    --skip-image) SKIP_IMAGE=1 ;;
    --dry-run) DRY_RUN=1 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "unknown option: $1" >&2; usage >&2; exit 2 ;;
  esac
  shift
done

if [ "$DRY_RUN" -eq 1 ]; then
  echo "local CI steps (dry run):"
  echo "  1. backend: fmt / clippy / check / test --workspace"
  echo "  2. config: docker compose config (app + dev)"
  [ "$SKIP_DB" -eq 0 ] && echo "  3. db-tests: bash deploy/ci/db-tests.sh"
  echo "  4. frontend: pnpm install --frozen-lockfile + verify"
  [ "$SKIP_E2E" -eq 0 ] && echo "  5. e2e: PG16 + platform-server + viewer + pnpm e2e"
  [ "$SKIP_SECURITY" -eq 0 ] && echo "  6. security: cargo audit + trivy fs"
  [ "$SKIP_COVERAGE" -eq 0 ] && echo "  7. coverage: cargo llvm-cov (non-gating)"
  [ "$SKIP_IMAGE" -eq 0 ] && echo "  8. image: docker buildx build deploy/Dockerfile.allinone"
  echo "logs would go to: $LOG_DIR"
  exit 0
fi

need() {
  command -v "$1" >/dev/null 2>&1 || {
    echo "local CI: missing '$1' (install it or run with --dry-run)" >&2
    exit 2
  }
}
need cargo
need rustup
need pnpm
need docker
docker info >/dev/null 2>&1 || {
  echo "local CI: Docker daemon is not reachable" >&2
  exit 2
}
docker buildx version >/dev/null 2>&1 || {
  echo "local CI: docker buildx is required for the image step" >&2
  exit 2
}

run_step() {
  local name=$1
  local fn=$2
  local start end
  echo
  echo "[local-ci] >>> $name"
  start=$(date +%s)
  # Run the step in a subshell with errexit enabled, so a failing command
  # inside the function cannot be masked by its cleanup/trap. The pipeline
  # keeps live output while writing the per-step log.
  set +e
  ( set -e; "$fn" ) 2>&1 | tee "$LOG_DIR/$name.log"
  status=${PIPESTATUS[0]}
  set -e
  if [ "$status" -ne 0 ]; then
    echo "[local-ci] FAIL $name (log: $LOG_DIR/$name.log)" >&2
    exit 1
  fi
  end=$(date +%s)
  echo "[local-ci] PASS $name ($((end - start))s)"
}

step_backend() {
  cd "$ROOT/backend"
  cargo fmt --all --check
  cargo clippy --workspace --all-targets -- -D warnings
  cargo check --workspace --all-targets
  cargo test --workspace
}

step_config() {
  cd "$ROOT"
  JWT_SECRET=ci-only-not-a-real-secret \
  MASTER_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
    docker compose -f docker-compose.yml config >/dev/null
  JWT_SECRET=ci-only-not-a-real-secret \
  MASTER_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
    docker compose -f docker-compose.dev.yml config >/dev/null
}

step_db() {
  bash "$ROOT/deploy/ci/db-tests.sh"
}

step_frontend() {
  cd "$ROOT"
  pnpm --dir frontend install --frozen-lockfile
  pnpm --dir frontend verify
}

step_e2e() {
  local pg=local-ci-e2e-pg
  local mysql=local-ci-e2e-mysql
  local server_pid=0
  cleanup_e2e() {
    # The EXIT trap can fire after this function returned, so the locals above
    # may be out of scope; fall back to the fixed names.
    local pid="${server_pid:-0}"
    if [ "$pid" -ne 0 ]; then
      kill "$pid" >/dev/null 2>&1 || true
      wait "$pid" >/dev/null 2>&1 || true
    fi
    docker rm -f "${pg:-local-ci-e2e-pg}" >/dev/null 2>&1 || true
    docker rm -f "${mysql:-local-ci-e2e-mysql}" >/dev/null 2>&1 || true
  }
  trap cleanup_e2e EXIT

  docker rm -f "$pg" >/dev/null 2>&1 || true
  docker run -d --name "$pg" \
    -e POSTGRES_PASSWORD=postgres -e POSTGRES_DB=platform \
    -p 5432:5432 postgres:16 >/dev/null

  local ready=0
  for _ in $(seq 1 60); do
    if docker exec "$pg" pg_isready -h 127.0.0.1 -p 5432 -U postgres -d platform >/dev/null 2>&1; then
      ready=1
      break
    fi
    sleep 1
  done
  [ "$ready" -eq 1 ] || {
    echo "PostgreSQL not ready on 127.0.0.1:5432" >&2
    docker logs --tail 50 "$pg" >&2 || true
    return 1
  }

  # §52/§53 跨库补全 e2e：MySQL 多库（mdb_a 默认 + mdb_b），由 26-sql-completion-db 使用。
  docker rm -f "$mysql" >/dev/null 2>&1 || true
  docker run -d --name "$mysql" \
    -e MYSQL_ROOT_PASSWORD=root -e MYSQL_DATABASE=mdb_a \
    -p 3306:3306 "${E2E_MYSQL_IMAGE:-mysql:8.0}" >/dev/null
  local mysql_ready=0
  for _ in $(seq 1 60); do
    if docker exec "$mysql" mysqladmin ping -h127.0.0.1 -uroot -proot >/dev/null 2>&1; then
      mysql_ready=1
      break
    fi
    sleep 1
  done
  [ "$mysql_ready" -eq 1 ] || {
    echo "MySQL not ready on 127.0.0.1:3306" >&2
    docker logs --tail 50 "$mysql" >&2 || true
    return 1
  }
  docker exec "$mysql" mysql -h127.0.0.1 -uroot -proot -e "
    CREATE DATABASE IF NOT EXISTS mdb_b;
    CREATE TABLE IF NOT EXISTS mdb_a.ta (id INT PRIMARY KEY, name VARCHAR(64));
    CREATE TABLE IF NOT EXISTS mdb_b.tb (code INT PRIMARY KEY, label VARCHAR(64), note TEXT);
  " >/dev/null

  cd "$ROOT/backend"
  cargo build -p platform-server -p platform-cli
  cd "$ROOT"
  # §46：e2e 需要能写入带隧道的数据源（只放行写入，真实连通由真机用例覆盖）
  PLATFORM_JWT_SECRET=e2e-only-not-a-real-secret \
  PLATFORM_MASTER_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
  PLATFORM_BOOTSTRAP_ADMIN_USERNAME=admin \
  PLATFORM_BOOTSTRAP_ADMIN_PASSWORD=admin123 \
  PLATFORM_SSH_TUNNEL_ENABLED=true \
  ./backend/target/debug/platform-server -f config/default.yaml \
    >"$LOG_DIR/platform-server.log" 2>&1 &
  server_pid=$!

  local healthy=0
  for _ in $(seq 1 30); do
    if curl -sf http://127.0.0.1:3000/api/v1/health >/dev/null 2>&1; then
      healthy=1
      break
    fi
    sleep 1
  done
  [ "$healthy" -eq 1 ] || {
    echo "platform-server did not become healthy; see $LOG_DIR/platform-server.log" >&2
    return 1
  }

  ./backend/target/debug/platform-cli user add \
    --database-url "postgres://postgres:postgres@127.0.0.1:5432/platform" \
    --tenant default --username viewer --password viewer123 --role viewer || true

  cd "$ROOT/frontend"
  pnpm install --frozen-lockfile
  pnpm exec playwright install --with-deps chromium
  E2E_USER=admin E2E_PASSWORD=admin123 \
  E2E_VIEWER_USER=viewer E2E_VIEWER_PASSWORD=viewer123 \
  E2E_MYSQL_HOST=127.0.0.1 E2E_MYSQL_PORT=3306 E2E_MYSQL_USER=root \
  E2E_MYSQL_PASSWORD=root E2E_MYSQL_DATABASE=mdb_a E2E_MYSQL_SCHEMA=mdb_b \
  E2E_MYSQL_TABLE=tb E2E_MYSQL_COLUMN=code \
  E2E_METRICS=1 CI=1 pnpm e2e

  cleanup_e2e
  trap - EXIT
}

step_security() {
  cd "$ROOT/backend"
  if ! command -v cargo-audit >/dev/null 2>&1; then
    cargo install cargo-audit --locked --root "$ROOT/.ci-cache/audit"
  fi
  PATH="$ROOT/.ci-cache/audit/bin:$PATH" cargo audit

  cd "$ROOT"
  docker run --rm -v "$ROOT:/workspace" -w /workspace \
    aquasec/trivy@sha256:91c3a842834563a6860dbaec5af7c1949df5caf988f9632ef5cbb0a5cd59d8f8 \
    fs --scanners vuln,secret,misconfig --severity HIGH,CRITICAL \
    --ignore-unfixed --ignorefile .trivyignore.yaml --exit-code 1 \
    --no-progress --skip-dirs .git --skip-dirs frontend/node_modules \
    --skip-dirs backend/target --skip-dirs backend/target-cov \
    --skip-dirs .pnpm-store --skip-dirs .ci-cache --skip-dirs .ci-local \
    --skip-dirs coverage /workspace
}

step_coverage() {
  cd "$ROOT"
  rustup component add llvm-tools-preview
  if [ ! -x "$ROOT/.ci-cache/cov/bin/cargo-llvm-cov" ]; then
    cargo install cargo-llvm-cov --locked --root "$ROOT/.ci-cache/cov"
  fi
  mkdir -p "$ROOT/coverage"
  if ! PATH="$ROOT/.ci-cache/cov/bin:$PATH" CARGO_TARGET_DIR="$ROOT/backend/target-cov" \
    bash -c 'cd "$1/backend" && cargo llvm-cov --workspace --lcov --output-path "$1/coverage/lcov.info" && cargo llvm-cov report --summary-only | tee "$1/coverage/summary.txt"' _ "$ROOT"; then
    echo "coverage failed (non-gating, same as CI)" >&2
    return 0
  fi
}

step_image() {
  cd "$ROOT"
  docker buildx build --progress=plain --platform linux/amd64 \
    -f deploy/Dockerfile.allinone -t local/dataaigateway-app:ci --load .
}

run_step backend step_backend
run_step config step_config
if [ "$SKIP_DB" -eq 0 ]; then run_step db-tests step_db; else echo "[local-ci] SKIP db-tests"; fi
run_step frontend step_frontend
if [ "$SKIP_E2E" -eq 0 ]; then run_step e2e step_e2e; else echo "[local-ci] SKIP e2e"; fi
if [ "$SKIP_SECURITY" -eq 0 ]; then run_step security step_security; else echo "[local-ci] SKIP security"; fi
if [ "$SKIP_COVERAGE" -eq 0 ]; then run_step coverage step_coverage; else echo "[local-ci] SKIP coverage"; fi
if [ "$SKIP_IMAGE" -eq 0 ]; then run_step image step_image; else echo "[local-ci] SKIP image"; fi

echo
echo "[local-ci] ALL PASS (logs: $LOG_DIR)"
