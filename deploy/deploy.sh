#!/usr/bin/env bash
set -euo pipefail

# Deploy an official Voltrus release (open core plus Enterprise) to this host, or to a hot
# standby pair over ssh.
#
# release.sh publishes releases to the R2 bucket voltrus-releases and the download worker
# serves them at dl-voltrus-scada.voltrus.id; there are no releases to fetch from GitHub
# with `gh`. "latest" follows the worker's /latest redirect (highest version in D1). A
# version (v0.47.1 or 0.47.1) is read from voltrus/<tag>/<platform>/ in the bucket.
#
# Usage:
#   deploy.sh [latest|VERSION]                  this host
#   deploy.sh --pair HOST_A HOST_B [VERSION]    a hot standby pair, from an operator machine
#   deploy.sh --rollback                        this host: go back to the previous install
#   deploy.sh --archive FILE [--expect-version vX.Y.Z]
#                                               this host, from an archive already here
#
# One host: stop the services, keep the current install as ${INSTALL_DIR}.prev (binary,
# config and database, copied while stopped), extract, start, then wait until
# GET /api/v1/health/ready answers 200 with {"status":"ready"} and the new version. If it
# does not within VOLTRUS_READY_TIMEOUT seconds (default 60), the previous install is put
# back and started again, and the script exits 1. The failed install is left in
# ${INSTALL_DIR}.failed for inspection.
#
# A pair (the order of core/deploy/helm/voltrus-scada/upgrade-pair.sh): find the active
# node (GET /api/v1/ha/active), upgrade the standby, wait until it streams again, controlled
# switchover (POST /api/v1/ha/force-failover on the active node), then upgrade the old
# primary, now the standby. Each node rolls itself back as above if it is not ready; the
# pair deploy stops at the first failure and says which node runs which version. Every
# step runs over ssh on the node (curl to localhost there), so only ssh to the nodes is
# needed. The switchover and /api/v1/ha/status need an admin session:
# VOLTRUS_ADMIN_PASSWORD (and VOLTRUS_ADMIN_USER, default admin).
#
# Environment:
#   VERSION                 release when no argument is given (default latest)
#   VOLTRUS_INSTALL_DIR     install directory (default /opt/voltrus)
#   VOLTRUS_SERVICES        systemd units to stop and start (default "voltrus modbus-sim
#                           modbus-sim-1"; in pair mode the default on the nodes is "voltrus")
#   VOLTRUS_PORT            HTTP port of the server (default 3000)
#   VOLTRUS_READY_TIMEOUT   seconds to wait for readiness before rolling back (default 60)
#   VOLTRUS_PAIR_TIMEOUT    seconds per pair step: streaming, switchover (default 300)
#   VOLTRUS_SSH             ssh command for pair mode (default ssh)
#   VOLTRUS_DOWNLOAD_BASE   download worker (default https://dl-voltrus-scada.voltrus.id)

INSTALL_DIR="${VOLTRUS_INSTALL_DIR:-/opt/voltrus}"
PREV_DIR="${INSTALL_DIR}.prev"
FAILED_DIR="${INSTALL_DIR}.failed"
DOWNLOAD_BASE="${VOLTRUS_DOWNLOAD_BASE:-https://dl-voltrus-scada.voltrus.id}"
PLATFORM="linux-x86_64"
PORT="${VOLTRUS_PORT:-3000}"
READY_URL="http://localhost:${PORT}/api/v1/health/ready"
READY_TIMEOUT="${VOLTRUS_READY_TIMEOUT:-60}"
PAIR_TIMEOUT="${VOLTRUS_PAIR_TIMEOUT:-300}"
SSH="${VOLTRUS_SSH:-ssh}"

MODE=single
ARCHIVE_FILE=""
EXPECT_VERSION=""
PAIR_A="" PAIR_B=""
VERSION="${VERSION:-latest}"

log() { printf '==> %s\n' "$*"; }
die() { printf 'ERROR: %s\n' "$*" >&2; exit 1; }

while [ $# -gt 0 ]; do
    case "$1" in
        --pair) MODE=pair; PAIR_A=${2:?--pair needs two hosts}; PAIR_B=${3:?--pair needs two hosts}; shift 3 ;;
        --rollback) MODE=rollback; shift ;;
        --archive) MODE=archive; ARCHIVE_FILE=${2:?--archive needs a file}; shift 2 ;;
        --expect-version) EXPECT_VERSION=${2:?--expect-version needs a version}; shift 2 ;;
        -h|--help) awk 'NR > 3 && /^#/ { sub(/^# ?/, ""); print; next } NR > 3 { exit }' "$0"; exit 0 ;;
        -*) die "unknown option $1" ;;
        *) VERSION=$1; shift ;;
    esac
done

if [ -n "${VOLTRUS_SERVICES:-}" ]; then
    read -r -a SERVICES <<< "$VOLTRUS_SERVICES"
else
    SERVICES=(voltrus modbus-sim modbus-sim-1)
fi

WORKDIR="$(mktemp -d)"
trap 'rm -rf "$WORKDIR"' EXIT

# ---------------------------------------------------------------------------------------
# Readiness

# One probe. Ready means HTTP 200 and a JSON body with "status":"ready". The SPA fallback
# answers 200 with HTML for unknown paths, so the status code alone proves nothing. With
# an expected version, the body must also report it (the new binary is the one answering).
ready_once() {
    local body="${WORKDIR}/ready.json" code
    code="$(curl -sS -m 5 -o "$body" -w '%{http_code}' "$READY_URL" 2>/dev/null)" || return 1
    [ "$code" = 200 ] || return 1
    head -c 1 "$body" | grep -q '{' || return 1
    grep -q '"status":"ready"' "$body" || return 1
    if [ -n "$EXPECT_VERSION" ]; then
        grep -Eq "\"version\":\"${EXPECT_VERSION#v}[\"+]" "$body" || return 1
    fi
}

# wait_ready <seconds>: probe once a second until ready or the time is up.
wait_ready() {
    local limit=$1 elapsed=0
    until ready_once; do
        elapsed=$((elapsed + 1))
        if [ "$elapsed" -ge "$limit" ]; then
            return 1
        fi
        sleep 1
    done
}

last_ready_answer() {
    if [ -s "${WORKDIR}/ready.json" ]; then
        printf 'last answer of %s: %s\n' "$READY_URL" "$(head -c 300 "${WORKDIR}/ready.json")" >&2
    else
        printf 'no answer from %s\n' "$READY_URL" >&2
    fi
}

# ---------------------------------------------------------------------------------------
# One host

stop_services() {
    for svc in "${SERVICES[@]}"; do
        sudo systemctl stop "$svc" || true
    done
}

start_services() {
    # A unit that fails to start is caught by the readiness check, which rolls back.
    for svc in "${SERVICES[@]}"; do
        sudo systemctl start "$svc" || printf 'WARNING: systemctl start %s failed\n' "$svc" >&2
    done
}

# Put ${PREV_DIR} back in place and start it. Exit 1 when it is ready again (the deploy
# failed, the host runs the previous version), 2 when even that is not ready.
rollback_local() {
    [ -d "$PREV_DIR" ] || die "no previous install in ${PREV_DIR} to roll back to"
    log "Rolling back to the previous install (${PREV_DIR})..."
    stop_services
    sudo rm -rf "$FAILED_DIR"
    if [ -d "$INSTALL_DIR" ]; then
        sudo mv "$INSTALL_DIR" "$FAILED_DIR"
    fi
    sudo cp -a "$PREV_DIR" "$INSTALL_DIR"
    start_services
    EXPECT_VERSION=""
    if wait_ready "$READY_TIMEOUT"; then
        log "Rolled back: the previous install is ready again. The failed one is in ${FAILED_DIR}."
        return 0
    fi
    last_ready_answer
    sudo systemctl status "${SERVICES[0]}" --no-pager || true
    printf 'ERROR: the previous install is not ready either after %ss\n' "$READY_TIMEOUT" >&2
    exit 2
}

install_local() {
    local archive=$1
    [ -f "$archive" ] || die "archive ${archive} not found"

    log "Stopping services..."
    stop_services
    sleep 1

    local have_prev=false
    if [ -d "$INSTALL_DIR" ]; then
        # Copied while stopped, so the database in it is consistent. A new version may
        # migrate the database, so a rollback restores the database with the binary.
        log "Keeping the current install as ${PREV_DIR}..."
        sudo rm -rf "$PREV_DIR"
        sudo cp -a "$INSTALL_DIR" "$PREV_DIR"
        have_prev=true
    else
        sudo mkdir -p "$INSTALL_DIR"
    fi

    log "Extracting to ${INSTALL_DIR}..."
    sudo tar -xzf "$archive" -C "${INSTALL_DIR}/" --overwrite
    sudo chmod +x "${INSTALL_DIR}/voltrus"
    if [ -f "${INSTALL_DIR}/modbus-sim" ]; then sudo chmod +x "${INSTALL_DIR}/modbus-sim"; fi
    # The web UI is inside the binary. A static/ folder from an older release would override it
    # and keep serving the old UI, so remove it.
    sudo rm -rf "${INSTALL_DIR}/static"

    log "Starting services..."
    start_services

    log "Waiting up to ${READY_TIMEOUT}s for ${READY_URL}${EXPECT_VERSION:+ (version ${EXPECT_VERSION#v})}..."
    if wait_ready "$READY_TIMEOUT"; then
        log "Deploy complete: ready${EXPECT_VERSION:+ on ${EXPECT_VERSION}}."
        return 0
    fi
    printf 'ERROR: not ready after %ss\n' "$READY_TIMEOUT" >&2
    last_ready_answer
    sudo systemctl status "${SERVICES[0]}" --no-pager || true
    if [ "$have_prev" = true ]; then
        rollback_local
    fi
    exit 1
}

# ---------------------------------------------------------------------------------------
# Download

resolve_release() {
    if [ "$VERSION" = "latest" ]; then
        URL="$(curl -fsS -o /dev/null -w '%{redirect_url}' "${DOWNLOAD_BASE}/latest?platform=${PLATFORM}")" \
            || die "could not resolve the latest ${PLATFORM} release from ${DOWNLOAD_BASE}"
        [ -n "$URL" ] || die "${DOWNLOAD_BASE} has no ${PLATFORM} release"
        ARCHIVE="$(basename "$(printf '%s' "$URL" | sed 's/%2F/\//g')")"
        VERSION="$(printf '%s' "$ARCHIVE" | sed -E 's/^voltrus-(v[^-]+)-.*/\1/')"
        log "Resolved latest to ${VERSION}"
    else
        case "$VERSION" in v*) ;; *) VERSION="v${VERSION}" ;; esac
        ARCHIVE="voltrus-${VERSION}-${PLATFORM}.tar.gz"
        URL="${DOWNLOAD_BASE}/releases/voltrus%2F${VERSION}%2F${PLATFORM}%2F${ARCHIVE}"
    fi
}

download() {
    resolve_release
    log "Downloading ${ARCHIVE}..."
    curl -fL --retry 3 -o "${WORKDIR}/${ARCHIVE}" "$URL"
}

# ---------------------------------------------------------------------------------------
# A pair

on() { # on <host> <command>: run a shell command on a node
    local host=$1; shift
    # shellcheck disable=SC2086 # VOLTRUS_SSH may carry options
    $SSH "$host" "$@"
}

is_active() { on "$1" "curl -fsS -m 5 -o /dev/null http://localhost:${PORT}/api/v1/ha/active" >/dev/null 2>&1; }

json_escape() { printf '%s' "$1" | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g'; }

# api <host> <GET|POST> <path>: sign in as the admin on the node and call the path there.
# The credentials go through stdin, not the command line.
api() {
    local host=$1 method=$2 path=$3
    printf '{"username":"%s","password":"%s"}' \
        "$(json_escape "$ADMIN_USER")" "$(json_escape "$ADMIN_PASSWORD")" |
        on "$host" "tok=\$(curl -sS -m 10 -D - -o /dev/null -H 'Content-Type: application/json' \
--data-binary @- http://localhost:${PORT}/api/v1/auth/login | sed -n 's/^[Ss]et-[Cc]ookie: voltrus_token=\\([^;]*\\).*/\\1/p' | head -n 1) \
&& [ -n \"\$tok\" ] && curl -fsS -m 120 -X ${method} -H \"Cookie: voltrus_token=\$tok\" 'http://localhost:${PORT}${path}'"
}

streaming() { api "$1" GET /api/v1/ha/status 2>/dev/null | grep -q '"sync_state":"streaming"'; }

wait_for() { # wait_for <description> <command...>
    local what=$1 elapsed=0; shift
    until "$@"; do
        elapsed=$((elapsed + 1))
        if [ "$elapsed" -ge "$PAIR_TIMEOUT" ]; then
            printf 'ERROR: timeout after %ss: %s\n' "$PAIR_TIMEOUT" "$what" >&2
            return 1
        fi
        sleep 1
    done
    log "ok: ${what}"
}

# run_remote <host> <arguments for this script>: copy this script (and the archive) to the
# node and run it there in single-host mode.
run_remote() {
    local host=$1; shift
    local dir rc=0
    dir="$(on "$host" 'mktemp -d /tmp/voltrus-deploy.XXXXXX')" || die "cannot reach ${host}"
    on "$host" "cat > '${dir}/deploy.sh'" < "$0"
    if [ "$1" = --archive ]; then
        on "$host" "cat > '${dir}/${ARCHIVE}'" < "${WORKDIR}/${ARCHIVE}"
        set -- --archive "${dir}/${ARCHIVE}" "${@:3}"
    fi
    on "$host" "VOLTRUS_SERVICES='${VOLTRUS_SERVICES:-voltrus}' VOLTRUS_PORT='${PORT}' \
VOLTRUS_READY_TIMEOUT='${READY_TIMEOUT}' bash '${dir}/deploy.sh' $*" < /dev/null || rc=$?
    on "$host" "rm -rf '${dir}'" < /dev/null || true
    return "$rc"
}

deploy_pair() {
    ADMIN_USER="${VOLTRUS_ADMIN_USER:-admin}"
    ADMIN_PASSWORD="${VOLTRUS_ADMIN_PASSWORD:?set VOLTRUS_ADMIN_PASSWORD (an admin password; the switchover needs an admin session)}"

    local active standby
    if is_active "$PAIR_A" && ! is_active "$PAIR_B"; then
        active=$PAIR_A standby=$PAIR_B
    elif is_active "$PAIR_B" && ! is_active "$PAIR_A"; then
        active=$PAIR_B standby=$PAIR_A
    else
        die "need exactly one active node (GET /api/v1/ha/active on ${PAIR_A} and ${PAIR_B}); nothing changed"
    fi
    log "Pair: active ${active}, standby ${standby}; deploying ${VERSION}"
    wait_for "${standby} streaming before the upgrade" streaming "$standby" \
        || die "${standby} does not stream from ${active}; nothing changed"

    # 1. the standby
    log "[1/3] Upgrading the standby ${standby}..."
    run_remote "$standby" --archive "$ARCHIVE" --expect-version "$VERSION" \
        || die "${standby} was not ready on ${VERSION} and rolled back; ${active} was not touched and is still active"
    if ! wait_for "${standby} streaming from ${active} on ${VERSION}" streaming "$standby"; then
        log "Rolling ${standby} back, since it does not stream from ${active}..."
        run_remote "$standby" --rollback || true
        die "${standby} did not stream from ${active} on ${VERSION}; rolled back. ${active} was not touched"
    fi

    # 2. controlled switchover: the upgraded node becomes active, the old primary follows it
    log "[2/3] Switchover ${active} -> ${standby}..."
    api "$active" POST "/api/v1/ha/force-failover?wait_secs=60" \
        || die "switchover refused by ${active}; ${active} is still active on the old version, ${standby} runs ${VERSION}"
    echo
    wait_for "${standby} active" is_active "$standby" \
        || die "${standby} did not become active; check GET /api/v1/ha/status on both nodes"

    # 3. the old primary, now the standby
    log "[3/3] Upgrading the old primary ${active}..."
    run_remote "$active" --archive "$ARCHIVE" --expect-version "$VERSION" \
        || die "${active} was not ready on ${VERSION} and rolled back to the previous version; ${standby} is active on ${VERSION}. The pair runs two versions: fix ${active} and run the deploy again"
    wait_for "${active} streaming from ${standby}" streaming "$active" \
        || die "${active} runs ${VERSION} but does not stream from ${standby}"
    log "Pair deployed: ${standby} active, ${active} standby, both on ${VERSION}."
}

# ---------------------------------------------------------------------------------------

case "$MODE" in
    single)
        download
        EXPECT_VERSION="$VERSION"
        install_local "${WORKDIR}/${ARCHIVE}"
        ;;
    archive)
        install_local "$ARCHIVE_FILE"
        ;;
    rollback)
        rollback_local
        ;;
    pair)
        download
        deploy_pair
        ;;
esac
