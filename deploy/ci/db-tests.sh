#!/usr/bin/env bash
# CI db-tests stage (2026-11-06): each PostgreSQL suite gets its own database,
# with a small worker pool. The old version ran 22 suites serially on one DB.
set -euo pipefail

PG=db-tests-pg
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
cd "$ROOT/backend"

cleanup() { docker rm -f "$PG" >/dev/null 2>&1 || true; }
trap cleanup EXIT
trap 'exit 1' INT TERM

docker rm -f "$PG" >/dev/null 2>&1 || true
docker run -d --name "$PG" \
  -e POSTGRES_PASSWORD=postgres -e POSTGRES_DB=platform_test \
  -p 5432:5432 postgres:16 \
  -c fsync=off -c synchronous_commit=off -c full_page_writes=off \
  -c max_connections=200

ready=0
for _ in $(seq 1 60); do
  if docker exec "$PG" pg_isready -h 127.0.0.1 -p 5432 -U postgres -d platform_test >/dev/null 2>&1; then
    ready=1
    break
  fi
  sleep 1
done
if [ "$ready" -ne 1 ]; then
  echo "postgres 未在 60s 内就绪" >&2
  docker logs --tail 50 "$PG" || true
  exit 1
fi

sql_ready=0
for _ in $(seq 1 60); do
  if docker exec "$PG" psql -h 127.0.0.1 -p 5432 -U postgres -d platform_test \
    -tAc 'select 1' >/dev/null 2>&1; then
    sql_ready=1
    break
  fi
  sleep 1
done
if [ "$sql_ready" -ne 1 ]; then
  echo "postgres 已在监听但 SQL 层 60s 内不可用" >&2
  docker logs --tail 50 "$PG" || true
  exit 1
fi

LIGHT_SUITES="repos state_version leader tenant_api audit_sink sql_precheck user_role api_keys tool_policy admin_changes token_identity usage column_mask permission_preview platform_overview support_access dashboard datasource datasource_schema datasource_docs_repo datasource_docs_http mask_suggestions ai_enhancement totp_repo totp_http"
HEAVY_SUITES="schema_ahead system_check per_replica_loops state_convergence reencrypt"
SUITES="$LIGHT_SUITES $HEAVY_SUITES"
cargo build -p platform-server -p platform-cli >/dev/null

# One migrated template is cloned per suite; migrating 22 times cost more
# than the tests themselves for the small suites.
docker exec "$PG" psql -h 127.0.0.1 -p 5432 -U postgres -d platform_test \
  -v ON_ERROR_STOP=1 -c "CREATE DATABASE platform_test_template" >/dev/null
DATABASE_URL="postgres://postgres:postgres@127.0.0.1:5432/platform_test_template" \
  ./target/debug/platform-cli db migrate >/dev/null
for name in $SUITES; do
  docker exec "$PG" psql -h 127.0.0.1 -p 5432 -U postgres -d platform_test \
    -v ON_ERROR_STOP=1 -c "CREATE DATABASE platform_test_$name TEMPLATE platform_test_template" >/dev/null
  rm -f "/tmp/db-tests-$name.fail" "/tmp/db-tests-$name.log"
done


run_suite() {
  name=$1
  shift
  url="postgres://postgres:postgres@127.0.0.1:5432/platform_test_$name"
  log="/tmp/db-tests-$name.log"
  if ! TEST_DATABASE_URL="$url" "$@" >"$log" 2>&1; then
    touch "/tmp/db-tests-$name.fail"
    return 1
  fi
  if ! grep -Eq 'test result: ok\. [1-9][0-9]* passed' "$log"; then
    echo "suite $name ran no tests" >>"$log"
    touch "/tmp/db-tests-$name.fail"
    return 1
  fi
  return 0
}

MAX=4
count=0
launch() {
  "$@" &
  count=$((count + 1))
  if [ "$count" -ge "$MAX" ]; then
    wait -n || true
    count=$((count - 1))
  fi
}

# Light suites: 2–3s each, 4 workers.
launch run_suite repos cargo test -p platform-storage --test repos -- --test-threads=1
launch run_suite state_version cargo test -p platform-storage --test state_version -- --test-threads=1
launch run_suite leader cargo test -p platform-server --bin platform-server leader::tests -- --test-threads=1
launch run_suite tenant_api cargo test -p platform-admin --test tenant_api -- --test-threads=1
launch run_suite audit_sink cargo test -p platform-admin --test audit_sink -- --test-threads=1
launch run_suite sql_precheck cargo test -p platform-admin --test sql_precheck_http -- --test-threads=1
launch run_suite user_role cargo test -p platform-admin --test user_role_http -- --test-threads=1
launch run_suite api_keys cargo test -p platform-admin --test api_keys_http -- --test-threads=1
launch run_suite tool_policy cargo test -p platform-admin --test tool_policy_http -- --test-threads=1
launch run_suite admin_changes cargo test -p platform-admin --test admin_changes_http -- --test-threads=1
launch run_suite token_identity cargo test -p platform-admin --test token_identity_http -- --test-threads=1
launch run_suite usage cargo test -p platform-admin --test usage_http -- --test-threads=1
launch run_suite column_mask cargo test -p platform-admin --test column_mask_http -- --test-threads=1
launch run_suite permission_preview cargo test -p platform-admin --test permission_preview_http -- --test-threads=1
launch run_suite platform_overview cargo test -p platform-admin --test platform_overview_http -- --test-threads=1
launch run_suite support_access cargo test -p platform-admin --test support_access_http -- --test-threads=1
launch run_suite dashboard cargo test -p platform-admin --test dashboard_http -- --test-threads=1
launch run_suite datasource cargo test -p platform-admin --test datasource_http -- --test-threads=1
launch run_suite datasource_schema cargo test -p platform-admin --test datasource_schema_http -- --test-threads=1
launch run_suite datasource_docs_repo cargo test -p platform-storage --test datasource_docs_repo -- --test-threads=1
launch run_suite ai_sessions_repo cargo test -p platform-storage --test ai_sessions_repo -- --test-threads=1
launch run_suite ai_sessions_http cargo test -p platform-admin --test ai_sessions_http -- --test-threads=1
launch run_suite datasource_docs_http cargo test -p platform-admin --test datasource_docs_http -- --test-threads=1
launch run_suite mask_suggestions cargo test -p platform-admin --test mask_suggestions_http -- --test-threads=1
launch run_suite ai_enhancement cargo test -p platform-admin --test ai_enhancement_http -- --test-threads=1
launch run_suite totp_repo cargo test -p platform-storage --test totp_repo -- --test-threads=1
launch run_suite totp_http cargo test -p platform-admin --test totp_http -- --test-threads=1
wait || true

# Heavy suites start real server processes. 2 workers keeps CPU / DB contention
# low enough for the 20–30s convergence windows; the light suites already ran
# above, so this wave only contains the five long server suites.
MAX=2
count=0
launch run_suite schema_ahead cargo test -p platform-server --test schema_ahead -- --test-threads=1
launch run_suite system_check cargo test -p platform-server --test system_check -- --test-threads=1
launch run_suite per_replica_loops cargo test -p platform-server --test per_replica_loops -- --test-threads=1
launch run_suite state_convergence cargo test -p platform-server --test state_convergence -- --test-threads=1
launch run_suite reencrypt cargo test -p platform-server --test reencrypt_reconcile -- --test-threads=1
wait || true


failed=0
for name in $SUITES; do
  log="/tmp/db-tests-$name.log"
  if [ -e "/tmp/db-tests-$name.fail" ]; then
    failed=1
    echo "===== suite failed: $name =====" >&2
    cat "$log" >&2 || true
  else
    tail -n 1 "$log" || true
  fi
done

# Representative schema check: the per-suite `run_suite` assertion above
# already proves each suite executed at least one test. Some suites (leader /
# schema-ahead / per-replica / convergence) intentionally use their own temp
# databases, so requiring tables in every suite DB would be a false negative.
tables=$(docker exec "$PG" psql -h 127.0.0.1 -p 5432 -U postgres \
  -d platform_test_repos -tAc \
  "select count(*) from information_schema.tables where table_schema='public'")
if [ "$tables" -lt 1 ]; then
  echo "platform_test_repos 里没有任何表：DB 用例疑似被静默跳过" >&2
  failed=1
fi

if [ "$failed" -ne 0 ]; then
  exit 1
fi
