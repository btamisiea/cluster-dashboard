#!/bin/sh
# Container entrypoint: supervise the gateway and restart it when the setup
# wizard writes a new config, so a first-run save takes effect immediately.
set -eu

CFG="${DASHBOARD_CONFIG:-/data/config.json}"
mkdir -p "$(dirname "$CFG")"

stamp() {
  [ -f "$CFG" ] && stat -c %Y "$CFG" 2>/dev/null || echo 0
}

# Unconfigured boots serve /setup (SETUP_MODE is set in the image).
[ -s "$CFG" ] || export SETUP_MODE=1

last="$(stamp)"
while :; do
  pve-gateway &
  pid=$!
  # Watch for the wizard writing a config; restart once per change.
  while kill -0 "$pid" 2>/dev/null; do
    sleep 2
    now="$(stamp)"
    if [ "$now" != "$last" ]; then
      last="$now"
      unset SETUP_MODE
      kill "$pid" 2>/dev/null || true
      break
    fi
  done
  wait "$pid" 2>/dev/null || true
done
