# Packaging

Three distributable forms of the same application. Every one starts with **no
site-specific values**: on first boot/run it serves the setup wizard, and once
a config exists the wizard closes (`SETUP_FORCE=1` re-opens it).

| Target | Artifact | Build requirements |
| --- | --- | --- |
| Container | OCI image | Docker or Podman |
| Appliance | `qcow2` disk image | root + `debootstrap`, `qemu-utils`, `parted` |
| ISO | live `iso` | root + `live-build`, `xorriso` |

Build the front-end and binary first (or let the container stage do it):

```sh
make gateway dist
```

## First-run wizard

- Browser: `http://<host>:8088/setup` (all targets).
- Console: tty1 on the appliance and ISO (`cluster-dashboard-setup`).

It collects:

1. Site name (dashboard title).
2. One or more Proxmox endpoints (`https://host:8006`), with an API token or
   username/password. TLS verification can be required or relaxed.
3. ISO and VM datastores.
4. Whether to create a cluster when the probe finds several standalone hosts.
5. Appliance network (ISO/appliance only): hostname, address/prefix, gateway,
   DNS. Skipped by the container, which uses the host network.

Config is written to `DASHBOARD_CONFIG` (default `/data/config.json`, mode
`0600`). The gateway maps it onto its environment at startup; explicit env vars
always win.

### Cluster detection

The probe logs in to each endpoint, reads `/cluster/status` and `/nodes`, and
reports `{clustered, node_count, suggest_cluster}`. With more than one
standalone host the wizard suggests a cluster and records the choice. The
dashboard appliance is **not** a Proxmox node, so it never runs `pvecm`; it
prints the exact commands:

```
pvecm create <cluster-name>       # on the first host
pvecm add <first-host-ip>         # on each additional host
pvecm status && pvecm nodes       # verify
```

## Container

```sh
docker build -f deploy/container/Dockerfile -t cluster-dashboard .
docker run -d --name dashboard -p 8088:8088 -v dashboard-data:/data cluster-dashboard
```

Or `docker compose -f deploy/container/docker-compose.yml up -d --build`.
The entrypoint restarts the gateway when the wizard writes a config, so the
first save takes effect without a manual restart.

## Appliance

```sh
sudo BINARY=target/release/pve-gateway DIST=ui/dist \
     deploy/appliance/build-appliance.sh cluster-dashboard.qcow2
```

Debian bookworm, 8 GB disk, DHCP on the first NIC, serial console enabled,
`cluster-dashboard` and `cluster-dashboard-firstboot` units enabled. Import the
qcow2 into Proxmox (`qm importdisk`), VMware, or boot it with libvirt.

## ISO

```sh
sudo BINARY=target/release/pve-gateway DIST=ui/dist deploy/iso/build-iso.sh
```

Live Debian image; autologin on tty1 lands in the console wizard, the
dashboard starts on :8088, and the browser wizard stays available.

## Sanitizing a private checkout

The packaged artifacts contain only `src/`, `ui/`, `deploy/` and the built
binary/dist. `.dockerignore` excludes `README.md`, `.git`, build outputs and
local env files. Before publishing, confirm no site values survive:

```sh
grep -rInE 'https?://[0-9]+\.[0-9]+|@[a-z0-9.-]+\.(local|lan)|[A-Z]{2,}-[A-Z]' \
  src ui/src deploy || true
```
