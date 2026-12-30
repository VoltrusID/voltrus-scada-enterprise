#!/usr/bin/env bash
# Deploy the WTP showcase to demo.voltrus.id (shared voltrus VPS, SSH host "voltrus-vps").
#
#   scenarios/wtp-hmi/deploy/deploy-demo.sh            build + deploy
#   scenarios/wtp-hmi/deploy/deploy-demo.sh --no-build deploy the last build
#   scenarios/wtp-hmi/deploy/deploy-demo.sh --release v0.79.2
#                                          deploy that GitHub release's linux-x86_64 binary
#                                          (what dl serves), not a local build
#
# Local builds need zig 0.15.x: newer zig links a malloc into musl binaries that never
# returns memory (see docs/official-build.md).
#
# The plant simulator is the static voltrus-plant-sim binary from the core repo's plant-sim-v$PLANT_SIM_VERSION
# GitHub release (checksum verified); it also holds the tag tables seed.py reads (`voltrus-plant-sim tags`).
# The previous binary stays on the VPS as voltrus-plant-sim.prev.
#
# Installs to /opt/voltrus-scada as user voltrus-scada: the server on 127.0.0.1:3310 and the
# plant simulator on 127.0.0.1:5030. Public access is the host's Cloudflare tunnel
# (/etc/cloudflared/config.yml ingress demo.voltrus.id -> http://127.0.0.1:3310), set up once.
# config.yaml and data/ on the VPS are never overwritten. The web UI is embedded in the binary
# (core/client is built first, then the release build embeds core/static), so no static/ is deployed.
set -euo pipefail

HOST="${VPS_HOST:-voltrus-vps}"
REPO="$(cd "$(dirname "$0")/../../.." && pwd)"
DEPLOY="$REPO/scenarios/wtp-hmi/deploy"
SIM="$REPO/core/scenarios/wtp-hmi"
TARGET="x86_64-unknown-linux-musl"
BIN="${CARGO_TARGET_DIR:-$REPO/enterprise/target}/$TARGET/release/voltrus"
PLANT_SIM_VERSION="${PLANT_SIM_VERSION:-0.2.0}"
PLANT_SIM_ASSET=voltrus-plant-sim-x86_64-linux-musl

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

if [ "${1:-}" = "--release" ]; then
  tag="${2:?usage: deploy-demo.sh --release vX.Y.Z}"
  archive="voltrus-$tag-linux-x86_64.tar.gz"
  mkdir "$STAGE/release"
  gh release download "$tag" -R VoltrusID/voltrus-scada-enterprise --pattern "$archive" --pattern SHA256SUMS --dir "$STAGE/release"
  (cd "$STAGE/release" && grep " $archive\$" SHA256SUMS | shasum -a 256 -c - >/dev/null && tar -xzf "$archive")
  BIN="$STAGE/release/voltrus"
elif [ "${1:-}" != "--no-build" ]; then
  case "$(zig version)" in
    0.15.*) ;;
    *) echo "zig $(zig version): build the demo with zig 0.15.x (newer zig's musl malloc never frees memory)"; exit 1 ;;
  esac
  (cd "$REPO/core/client" && npm ci && VOLTRUS_ENTERPRISE_CLIENT="$REPO/enterprise/client/src/index.ts" npm run build)
  (cd "$REPO/enterprise" && ulimit -n 65536 && cargo zigbuild --release --locked --target "$TARGET" --bin voltrus)
fi
[ -x "$BIN" ] || { echo "missing $BIN (build first)"; exit 1; }
u="https://github.com/VoltrusID/voltrus-scada/releases/download/plant-sim-v$PLANT_SIM_VERSION/$PLANT_SIM_ASSET"
(cd "$STAGE" && curl -fsSLO "$u" && curl -fsSLO "$u.sha256" && shasum -a 256 -c "$PLANT_SIM_ASSET.sha256" >/dev/null \
   && mv "$PLANT_SIM_ASSET" voltrus-plant-sim && rm "$PLANT_SIM_ASSET.sha256")
cp "$BIN" "$SIM/seed.py" "$DEPLOY/config.yaml" "$DEPLOY/voltrus-scada.service" "$DEPLOY/voltrus-scada-plant.service" "$STAGE/"
# Core pins before plant-sim 0.2.0 still have a seed.py that imports the Python tag tables.
for f in line.py verticals.py; do [ -f "$SIM/$f" ] && cp "$SIM/$f" "$STAGE/"; done
tar -czf "$STAGE.tgz" -C "$STAGE" --exclude ./release --exclude "./release/*" .
scp -q "$STAGE.tgz" "$HOST:/tmp/voltrus-scada.tgz"
rm -f "$STAGE.tgz"

ssh "$HOST" 'bash -s' <<'REMOTE'
set -euo pipefail
D=/opt/voltrus-scada
id voltrus-scada >/dev/null 2>&1 || sudo /usr/sbin/useradd --system --home-dir "$D" --shell /usr/sbin/nologin voltrus-scada
sudo mkdir -p "$D/data"
rm -rf /tmp/voltrus-scada && mkdir /tmp/voltrus-scada && tar -xzf /tmp/voltrus-scada.tgz -C /tmp/voltrus-scada
cd /tmp/voltrus-scada
sudo install -m 755 voltrus "$D/voltrus.new"
if [ -f "$D/voltrus-plant-sim" ] && ! cmp -s voltrus-plant-sim "$D/voltrus-plant-sim"; then
  sudo cp -p "$D/voltrus-plant-sim" "$D/voltrus-plant-sim.prev"
fi
sudo install -m 755 voltrus-plant-sim "$D/voltrus-plant-sim.new"
sudo mv "$D/voltrus-plant-sim.new" "$D/voltrus-plant-sim"
sudo install -m 644 seed.py "$D/"
for f in line.py verticals.py; do [ -f "$f" ] && sudo install -m 644 "$f" "$D/"; done
[ -f "$D/config.yaml" ] || sudo install -m 640 config.yaml "$D/config.yaml"
sudo install -m 644 voltrus-scada.service voltrus-scada-plant.service /etc/systemd/system/
sudo chown -R voltrus-scada:voltrus-scada "$D"
sudo systemctl daemon-reload
sudo systemctl stop voltrus-scada 2>/dev/null || true
sudo mv "$D/voltrus.new" "$D/voltrus"
# The web UI is inside the binary; a static/ folder from an earlier deploy would override it.
sudo rm -rf "$D/static"
sudo systemctl enable --now voltrus-scada-plant >/dev/null
sudo systemctl restart voltrus-scada-plant
sudo systemctl enable --now voltrus-scada >/dev/null
sudo systemctl restart voltrus-scada
for i in $(seq 1 30); do
  curl -sf http://127.0.0.1:3310/api/v1/health >/dev/null && { echo "voltrus-scada healthy"; break; }
  sleep 1
  [ "$i" = 30 ] && { sudo journalctl -u voltrus-scada -n 30 --no-pager; exit 1; }
done
rm -rf /tmp/voltrus-scada /tmp/voltrus-scada.tgz
REMOTE
