#!/bin/sh
# Console setup wizard for the ISO and appliance images.
#
# Collects the same values as the browser wizard (/setup) and writes
# $DASHBOARD_CONFIG. Runs on tty1 before the dashboard starts; the browser
# wizard remains available afterwards at http://<appliance>:8088/setup.
set -eu

CFG="${DASHBOARD_CONFIG:-/data/config.json}"
mkdir -p "$(dirname "$CFG")"

ask() { printf '%s' "$1" >&2; read -r ans || true; printf '%s' "${ans:-$2}"; }
asksecret() { printf '%s' "$1" >&2; stty -echo 2>/dev/null || true; read -r ans || true; stty echo 2>/dev/null || true; echo >&2; printf '%s' "$ans"; }
json_escape() { printf '%s' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g'; }

clear
cat <<'BANNER'
==========================================================
 Cluster dashboard — first-boot setup
==========================================================
This wizard configures the Proxmox endpoint, storage names and
the appliance network. It can be re-run later with:
    sudo cluster-dashboard-setup
BANNER

echo
SITE=$(ask "Site name [Cluster dashboard]: " "Cluster dashboard")
EP=$(ask "Proxmox host, e.g. https://10.0.0.10:8006: " "")
[ -n "$EP" ] || { echo "A Proxmox endpoint is required."; exit 1; }
EP=$(printf '%s' "$EP" | sed 's:/*$::')

echo
echo "Authentication: 1) API token  2) username + password"
AUTH_CHOICE=$(ask "Choice [1]: " "1")
TOKEN=""; PVUSER=""; PVPASS=""
if [ "$AUTH_CHOICE" = "2" ]; then
  PVUSER=$(ask "User (user@realm): " "")
  PVPASS=$(asksecret "Password: ")
  [ -n "$PVUSER" ] && [ -n "$PVPASS" ] || { echo "User and password are required."; exit 1; }
else
  TOKEN=$(asksecret "Token (user@realm!tokenid=secret): ")
  [ -n "$TOKEN" ] || { echo "A token is required."; exit 1; }
fi

echo
ISO_STORE=$(ask "ISO datastore [local]: " "local")
VM_STORE=$(ask "VM disk datastore [local-lvm]: " "local-lvm")

echo
echo "Cluster: if several standalone hosts are found, a cluster can be"
echo "created in a later step (the helper prints the exact pvecm commands)."
CREATE_CLUSTER="false"
CNAME=""
ANS=$(ask "Several standalone hosts? create a cluster after setup? (y/N): " "n")
case "$ANS" in y|Y|yes|YES) CREATE_CLUSTER="true"; CNAME=$(ask "Cluster name: " "") ;; esac

echo
echo "Appliance network — leave blank to keep DHCP"
HOSTNAME=$(ask "Hostname [cluster-dashboard]: " "cluster-dashboard")
CIDR=$(ask "Address/prefix (e.g. 10.0.0.20/24): " "")
GW=""; DNS=""
if [ -n "$CIDR" ]; then
  GW=$(ask "Gateway: " "")
  DNS=$(ask "DNS servers (comma separated): " "")
fi

if [ -n "$CIDR" ]; then
  cat > /etc/cluster-dashboard-network.conf <<EOF
HOSTNAME=$HOSTNAME
CIDR=$CIDR
GATEWAY=$GW
DNS=$DNS
EOF
  cluster-dashboard-network apply || true
fi

cat > "$CFG" <<EOF
{
  "site_name": "$(json_escape "$SITE")",
  "pve": {
    "endpoints": ["$(json_escape "$EP")"],
    "auth": "$(if [ "$AUTH_CHOICE" = "2" ]; then echo password; else echo token; fi)",
    "token": "$(json_escape "$TOKEN")",
    "user": "$(json_escape "$PVUSER")",
    "password": "$(json_escape "$PVPASS")"
  },
  "verify_tls": false,
  "storages": { "iso": "$(json_escape "$ISO_STORE")", "vm": "$(json_escape "$VM_STORE")" },
  "cluster": { "create": $CREATE_CLUSTER, "name": "$(json_escape "$CNAME")" },
  "network": { "hostname": "$(json_escape "$HOSTNAME")", "cidr": "$(json_escape "$CIDR")",
               "gateway": "$(json_escape "$GW")", "dns": "$(json_escape "$DNS")" },
  "ui": { "gpu_note": "no host-level GPU counters" }
}
EOF
chmod 600 "$CFG"

if [ "$CREATE_CLUSTER" = "true" ] && [ -x /usr/local/sbin/cluster-dashboard-cluster ]; then
  cluster-dashboard-cluster "$CNAME" || true
fi

echo
echo "Saved $CFG. The dashboard will start on port 8088."
echo "Re-run this wizard any time with: sudo cluster-dashboard-setup"
sleep 3
exit 0
