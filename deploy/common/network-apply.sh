#!/bin/sh
# Apply the appliance network described in /etc/cluster-dashboard-network.conf
# (written by the console setup wizard). Works live via iproute2 and persists
# through systemd-networkd on the appliance/ISO images.
set -eu
CONF=/etc/cluster-dashboard-network.conf

[ -r "$CONF" ] || { echo "no $CONF"; exit 1; }
. "$CONF"

apply() {
  [ -n "${CIDR:-}" ] || { echo "nothing to apply (DHCP)"; exit 0; }
  IFACE=$(ip -o -4 route show to default | awk '{print $5; exit}')
  [ -n "$IFACE" ] || IFACE=$(ip -o link show up | awk -F': ' '$2 != "lo" {print $2; exit}')
  [ -n "$IFACE" ] || { echo "no network interface"; exit 1; }

  ip addr flush dev "$IFACE" scope global || true
  ip addr add "$CIDR" dev "$IFACE"
  ip link set "$IFACE" up
  [ -n "${GATEWAY:-}" ] && ip route replace default via "$GATEWAY" dev "$IFACE"

  if [ -n "${DNS:-}" ]; then
    : > /etc/resolv.conf
    echo "$DNS" | tr ',' '\n' | while read -r ns; do
      [ -n "$ns" ] && echo "nameserver $ns" >> /etc/resolv.conf
    done
  fi

  if [ -n "${HOSTNAME:-}" ]; then
    echo "$HOSTNAME" > /etc/hostname
    hostname "$HOSTNAME" 2>/dev/null || true
    grep -q "127.0.1.1" /etc/hosts || echo "127.0.1.1 $HOSTNAME" >> /etc/hosts
  fi

  mkdir -p /etc/systemd/network
  cat > /etc/systemd/network/20-cluster-dashboard.network <<NET
[Match]
Name=$IFACE

[Network]
Address=$CIDR
$( [ -n "${GATEWAY:-}" ] && echo "Gateway=$GATEWAY" )
$( [ -n "${DNS:-}" ] && echo "$DNS" | tr ',' '\n' | sed '/^$/d; s/^/DNS=/' )
NET
  systemctl enable --now systemd-networkd 2>/dev/null || true
  echo "network applied on $IFACE: $CIDR"
}

case "${1:-apply}" in
  apply) apply ;;
  *) echo "usage: $0 [apply]"; exit 2 ;;
esac
