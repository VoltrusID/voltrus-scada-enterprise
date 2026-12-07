#!/usr/bin/env bash
# Tests for deploy/deploy.sh with fake sudo, systemctl, curl, ssh and sleep on PATH.
#
# Each fake node is a directory under $FAKE_ROOT: its install dir, whether `voltrus` runs,
# whether it is the active node of the pair, and which versions never get ready. The fake
# curl answers /api/v1/health/ready from that state (the version comes from the installed
# binary, which in the test archives is a text file), the fake ssh runs the command as that
# node. Every call is appended to $FAKE_ROOT/log, so the tests can check the order.
#
# Usage: deploy/tests/deploy_test.sh
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
DEPLOY="${HERE}/../deploy.sh"
PASS=0 FAIL=0

setup() {
    FAKE_ROOT="$(mktemp -d)"
    export FAKE_ROOT
    mkdir -p "$FAKE_ROOT/bin" "$FAKE_ROOT/releases"
    : > "$FAKE_ROOT/log"
    write_stubs
    export PATH="$FAKE_ROOT/bin:$PATH"
    export VOLTRUS_DOWNLOAD_BASE="https://dl.example.test"
    export VOLTRUS_READY_TIMEOUT=5 VOLTRUS_PAIR_TIMEOUT=5
    unset VOLTRUS_SERVICES VOLTRUS_INSTALL_DIR VERSION FAKE_NODE || true
    make_release 0.56.0
    make_release 0.57.0
}

teardown() { rm -rf "$FAKE_ROOT"; }

# make_release <version>: an archive with a fake `voltrus` that names its version.
make_release() {
    local v=$1 d="$FAKE_ROOT/pkg-$1"
    mkdir -p "$d"
    printf '%s\n' "$v" > "$d/voltrus"
    printf 'sim\n' > "$d/modbus-sim"
    tar -czf "$FAKE_ROOT/releases/voltrus-v${v}-linux-x86_64.tar.gz" -C "$d" .
}

# node <name> <installed version>: a fake node with that version installed and running.
node() {
    local n=$1 v=$2
    mkdir -p "$FAKE_ROOT/$n/opt/voltrus"
    tar -xzf "$FAKE_ROOT/releases/voltrus-v${v}-linux-x86_64.tar.gz" -C "$FAKE_ROOT/$n/opt/voltrus"
    printf 'db of %s\n' "$n" > "$FAKE_ROOT/$n/opt/voltrus/voltrus.db"
    echo running > "$FAKE_ROOT/$n/voltrus.state"
}

write_stubs() {
    local b="$FAKE_ROOT/bin"
    cat > "$b/sudo" <<'EOF'
#!/usr/bin/env bash
exec "$@"
EOF
    cat > "$b/sleep" <<'EOF'
#!/usr/bin/env bash
exit 0
EOF
    cat > "$b/systemctl" <<'EOF'
#!/usr/bin/env bash
n=${FAKE_NODE:-local}
echo "$n systemctl $*" >> "$FAKE_ROOT/log"
case "$1:$2" in
    start:voltrus) echo running > "$FAKE_ROOT/$n/voltrus.state" ;;
    stop:voltrus) echo stopped > "$FAKE_ROOT/$n/voltrus.state" ;;
esac
exit 0
EOF
    cat > "$b/ssh" <<'EOF'
#!/usr/bin/env bash
host=$1; shift
echo "ssh $host: $*" >> "$FAKE_ROOT/log"
export FAKE_NODE=$host VOLTRUS_INSTALL_DIR="$FAKE_ROOT/$host/opt/voltrus"
exec bash -c "$*"
EOF
    cat > "$b/curl" <<'EOF'
#!/usr/bin/env bash
# Enough of curl for deploy.sh: -o, -w, -D -, -X, -f, --data-binary, and one URL.
n=${FAKE_NODE:-local}
out="" fmt="" dump="" method=GET fail=false url=""
while [ $# -gt 0 ]; do
    case "$1" in
        -o) out=$2; shift 2 ;;
        -w) fmt=$2; shift 2 ;;
        -D) dump=$2; shift 2 ;;
        -X) method=$2; shift 2 ;;
        -H|-m|--retry) shift 2 ;;
        --data-binary) method=POST; cat > /dev/null; shift 2 ;;
        -*f*) case "$1" in -fL|-f|-fsS) fail=true ;; esac; shift ;;
        http*) url=$1; shift ;;
        *) shift ;;
    esac
done
echo "$n curl $method $url" >> "$FAKE_ROOT/log"
dir="$FAKE_ROOT/$n"
running() { [ "$(cat "$dir/voltrus.state" 2>/dev/null)" = running ]; }
reply() { # reply <code> <body>
    if [ -n "$dump" ]; then printf 'HTTP/1.1 %s\r\nSet-Cookie: voltrus_token=tok-%s; Path=/; HttpOnly\r\n\r\n' "$1" "$n"; fi
    if [ -n "$out" ]; then printf '%s' "$2" > "$out"; elif [ -z "$dump" ]; then printf '%s' "$2"; fi
    if [ -n "$fmt" ]; then printf '%s' "${fmt//%\{http_code\}/$1}"; fi
    if [ "$fail" = true ] && [ "$1" -ge 400 ]; then exit 22; fi
    exit 0
}
case "$url" in
    https://dl.example.test/releases/*)
        f="${url##*%2F}"
        cp "$FAKE_ROOT/releases/$f" "$out" || exit 22
        exit 0 ;;
esac
running || exit 7
version="$(cat "$FAKE_ROOT/$n/opt/voltrus/voltrus")"
case "$url" in
    */api/v1/health/ready)
        if grep -qx "$version" "$dir/broken" 2>/dev/null; then
            # A broken release: the readiness route is missing, the SPA answers.
            reply 200 '<!doctype html><html><body>Voltrus</body></html>'
        fi
        reply 200 "{\"status\":\"ready\",\"reason\":null,\"version\":\"$version\",\"active\":true}" ;;
    */api/v1/ha/active)
        if [ "$(cat "$dir/active" 2>/dev/null)" = 1 ]; then reply 200 '{"active":true}'; fi
        reply 503 '{"active":false}' ;;
    */api/v1/auth/login) reply 200 '{"ok":true}' ;;
    */api/v1/ha/status) reply 200 '{"role":"x","sync_state":"streaming"}' ;;
    */api/v1/ha/force-failover*)
        for other in "$FAKE_ROOT"/*/active; do echo 1 > "$other"; done
        echo 0 > "$dir/active"
        reply 200 '{"status":"failover_complete"}' ;;
esac
reply 404 'not found'
EOF
    chmod +x "$b"/*
}

check() { # check <description> <command...>
    local what=$1; shift
    if "$@"; then
        PASS=$((PASS + 1)); echo "  ok   $what"
    else
        FAIL=$((FAIL + 1)); echo "  FAIL $what"
    fi
}
installed() { [ "$(cat "$FAKE_ROOT/$1/opt/voltrus/voltrus")" = "$2" ]; }
prev_is() { [ "$(cat "$FAKE_ROOT/$1/opt/voltrus.prev/voltrus")" = "$2" ]; }
logged() { grep -q -- "$1" "$FAKE_ROOT/log"; }
not_logged() { ! logged "$1"; }
# line number of the first log line matching
at() { grep -n -- "$1" "$FAKE_ROOT/log" | head -n 1 | cut -d: -f1; }
before() { local a b; a=$(at "$1"); b=$(at "$2"); [ -n "$a" ] && [ -n "$b" ] && [ "$a" -lt "$b" ]; }

run_deploy() { # run_deploy <args...>: sets RC
    RC=0
    "$DEPLOY" "$@" > "$FAKE_ROOT/out" 2>&1 || RC=$?
}

test_single_success() {
    echo "single host: deploy succeeds"
    setup
    node local 0.56.0
    export VOLTRUS_INSTALL_DIR="$FAKE_ROOT/local/opt/voltrus" VOLTRUS_SERVICES=voltrus
    run_deploy 0.57.0
    check "exit 0" [ "$RC" = 0 ]
    check "new version installed" installed local 0.57.0
    check "previous install kept in .prev" prev_is local 0.56.0
    check "database kept in .prev" test -f "$FAKE_ROOT/local/opt/voltrus.prev/voltrus.db"
    check "readiness probed on /api/v1/health/ready" logged "local curl GET http://localhost:3000/api/v1/health/ready"
    check "old /api/health not used" not_logged "/api/health "
    teardown
}

test_single_rollback() {
    echo "single host: new version answers the SPA page, rolls back"
    setup
    node local 0.56.0
    echo 0.57.0 > "$FAKE_ROOT/local/broken"
    export VOLTRUS_INSTALL_DIR="$FAKE_ROOT/local/opt/voltrus" VOLTRUS_SERVICES=voltrus
    run_deploy 0.57.0
    check "exit 1" [ "$RC" = 1 ]
    check "previous version back in place" installed local 0.56.0
    check "previous database back in place" grep -q "db of local" "$FAKE_ROOT/local/opt/voltrus/voltrus.db"
    check "failed install kept for inspection" test "$(cat "$FAKE_ROOT/local/opt/voltrus.failed/voltrus")" = 0.57.0
    check "voltrus running again" test "$(cat "$FAKE_ROOT/local/voltrus.state")" = running
    check "says it rolled back" grep -q "Rolled back" "$FAKE_ROOT/out"
    local probes
    probes=$(awk '/local systemctl start voltrus/ {n++} n == 1 && /health\/ready/ {c++} END {print c+0}' "$FAKE_ROOT/log")
    check "5 readiness probes on the new version (timeout 5 s), got $probes" [ "$probes" = 5 ]
    teardown
}

test_single_wrong_version() {
    echo "single host: ready but still the old version (binary not replaced), rolls back"
    setup
    node local 0.56.0
    # An archive whose binary reports 0.56.0 under the 0.57.0 name.
    cp "$FAKE_ROOT/releases/voltrus-v0.56.0-linux-x86_64.tar.gz" "$FAKE_ROOT/releases/voltrus-v0.57.0-linux-x86_64.tar.gz"
    export VOLTRUS_INSTALL_DIR="$FAKE_ROOT/local/opt/voltrus" VOLTRUS_SERVICES=voltrus
    run_deploy v0.57.0
    check "exit 1" [ "$RC" = 1 ]
    check "says it rolled back" grep -q "Rolled back" "$FAKE_ROOT/out"
    teardown
}

test_pair_order() {
    echo "pair: standby first, switchover, then the old primary"
    setup
    node a 0.56.0; echo 1 > "$FAKE_ROOT/a/active"
    node b 0.56.0; echo 0 > "$FAKE_ROOT/b/active"
    export VOLTRUS_ADMIN_PASSWORD='pa"ss'
    run_deploy --pair a b 0.57.0
    check "exit 0" [ "$RC" = 0 ]
    check "a on new version" installed a 0.57.0
    check "b on new version" installed b 0.57.0
    check "b (standby) active now" test "$(cat "$FAKE_ROOT/b/active")" = 1
    check "a standby now" test "$(cat "$FAKE_ROOT/a/active")" = 0
    check "standby b stopped before the switchover" before "b systemctl stop voltrus" "a curl POST http://localhost:3000/api/v1/ha/force-failover"
    check "standby b ready on the new version before the switchover" before "b curl GET http://localhost:3000/api/v1/health/ready" "a curl POST http://localhost:3000/api/v1/ha/force-failover"
    check "active a not stopped before the switchover" before "a curl POST http://localhost:3000/api/v1/ha/force-failover" "a systemctl stop voltrus"
    check "switchover asked on the active node only" not_logged "b curl POST http://localhost:3000/api/v1/ha/force-failover"
    check "a upgraded only after b answered active following the switchover" awk '
        /a curl POST .*force-failover/ { sw = 1 }
        sw && /b curl GET .*ha\/active/ { probed = 1 }
        /a systemctl stop voltrus/ { exit !(sw && probed) }' "$FAKE_ROOT/log"
    check "only voltrus restarted on pair nodes" not_logged "systemctl stop modbus-sim"
    check "password not on any command line" not_logged 'pa"ss'
    teardown
}

test_pair_standby_not_ready() {
    echo "pair: the upgraded standby is not ready, it rolls back and the active node is untouched"
    setup
    node a 0.56.0; echo 0 > "$FAKE_ROOT/a/active"
    node b 0.56.0; echo 1 > "$FAKE_ROOT/b/active"
    echo 0.57.0 > "$FAKE_ROOT/a/broken"
    export VOLTRUS_ADMIN_PASSWORD=secret
    run_deploy --pair a b 0.57.0
    check "exit non-zero" [ "$RC" != 0 ]
    check "standby a rolled back" installed a 0.56.0
    check "active b untouched" installed b 0.56.0
    check "b never stopped" not_logged "b systemctl stop"
    check "no switchover" not_logged "force-failover"
    check "b still active" test "$(cat "$FAKE_ROOT/b/active")" = 1
    check "error names the nodes" grep -q "a was not ready on v0.57.0 and rolled back; b was not touched" "$FAKE_ROOT/out"
    teardown
}

test_pair_needs_one_active() {
    echo "pair: two active nodes, refuses to start"
    setup
    node a 0.56.0; echo 1 > "$FAKE_ROOT/a/active"
    node b 0.56.0; echo 1 > "$FAKE_ROOT/b/active"
    export VOLTRUS_ADMIN_PASSWORD=secret
    run_deploy --pair a b 0.57.0
    check "exit non-zero" [ "$RC" != 0 ]
    check "nothing stopped" not_logged "systemctl stop"
    teardown
}

test_single_success
test_single_rollback
test_single_wrong_version
test_pair_order
test_pair_standby_not_ready
test_pair_needs_one_active

echo "passed ${PASS}, failed ${FAIL}"
[ "$FAIL" = 0 ]
