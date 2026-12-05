#!/bin/sh
# Cluster guidance helper for the ISO/appliance images.
#
# The dashboard appliance is not itself a Proxmox node, so it must never run
# pvecm against the hypervisors. When the setup wizard recorded
# cluster.create=true this prints the exact commands for the administrator,
# using the cluster name and endpoints from the config.
set -eu
CFG="${DASHBOARD_CONFIG:-/data/config.json}"
NAME="${1:-}"
[ -r "$CFG" ] || { echo "no config at $CFG"; exit 1; }
command -v jq >/dev/null 2>&1 || { echo "jq is required"; exit 1; }

CREATE=$(jq -r '.cluster.create // false' "$CFG")
[ "$CREATE" = "true" ] || exit 0
[ -n "$NAME" ] || NAME=$(jq -r '.cluster.name // empty' "$CFG")
[ -n "$NAME" ] || NAME="cluster"
FIRST=$(jq -r '.pve.endpoints[0] // empty' "$CFG" | sed 's#https\?://##; s#:8006.*##')

cat <<EOF

A cluster was requested. Run these on the Proxmox hosts, not on this appliance:

  # 1) on ${FIRST:-<first-host>} — creates the cluster and its certificate:
  pvecm create $NAME

  # 2) on every other standalone host:
  pvecm add ${FIRST:-<first-host-ip>}

  # 3) verify:
  pvecm status
  pvecm nodes

Notes:
  - Creating a cluster while a host holds running VMs is allowed but it
    restarts pve-cluster and briefly interrupts the API.
  - Hosts must resolve each other by name and have the same time source.
  - Do this in a maintenance window; see the Proxmox cluster documentation.

EOF
