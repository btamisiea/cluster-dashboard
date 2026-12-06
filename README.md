# Open-source Proxmox VE cluster dashboard — no license fees

[![container](https://github.com/btamisiea/cluster-dashboard/actions/workflows/container.yml/badge.svg)](https://github.com/btamisiea/cluster-dashboard/actions/workflows/container.yml)

A self-hosted dashboard for **Proxmox VE clusters** that costs nothing and needs
no license key: one Rust binary, a WASM front-end, and a Docker image. Built for
homelabs and small shops that want real cluster visibility — VMs, storage,
tasks, HA, replication, pending changes and audit — without a subscription.

**Search terms this project covers:** open-source Proxmox dashboard, free
Proxmox VE UI, no-license Proxmox cluster manager, self-hosted Proxmox
monitoring, Proxmox cluster dashboard in Rust, Docker dashboard for Proxmox,
Proxmox VE 9 homelab UI, VM and storage management for Proxmox without paying
per-host fees.

## Quick start (container)

```bash
docker run -d --name dashboard \
  -p 8088:8088 \
  -v dashboard-data:/data \
  ghcr.io/btamisiea/cluster-dashboard:latest
```

Open `http://<host>:8088/setup`, enter the Proxmox endpoint, credentials and
datastores, and the wizard writes `/data/config.json` and restarts into the
dashboard. No site-specific values are compiled in — every deployment is
configured through that first-run screen (or the console wizard on the ISO and
VM appliance images).

Other install paths: a qcow2 appliance (`deploy/appliance/`) and a bootable live
ISO (`deploy/iso/`) with a console setup wizard. Build instructions are in
`deploy/README.md`.

## What it does

- **Cluster overview** — host cards with CPU, memory and network sparklines, and
  three separate 24 h Chart.js charts per host (cpu / memory / network, each on
  its own axis; vendored, no CDN needed on an isolated network), capacity and
  utilisation table, inventory tree.
- **GPU inventory** — shown only where a discrete PCI GPU exists (BMC video is
  filtered out). Proxmox VE exposes no host-level GPU usage counter, so this is
  an inventory module, not a usage graph.
- **VM and container management** — start, stop, reboot, migrate, clone, snapshot,
  backup, edit hardware, open a console, maintenance planning with memory-balanced
  evacuation and GPU-passthrough shutdown.
- **Storage** — datastore usage, ISO upload, volume listing.
- **HA and replication** — Proxmox VE 9 HA rules (add/edit/remove), replication
  state, pending changes.
- **Audit** — every write through the gateway is logged with the authenticated
  user; host SSH logins are collected into the same stream.
- **Optional panels** — NetApp ONTAP, Cisco ASA, Dell stack switches and Exchange
  2019 DAG health (including a patch/reboot plan), fed by read-only collectors.
- **Security posture** — read-only by default, allowlisted API paths, PVE API
  tokens, optional LDAP login gate, break-glass root login preserved.

Not affiliated with Proxmox Server Solutions GmbH. Proxmox is a registered
trademark of Proxmox Server Solutions GmbH.

---

## Technical details

### The gateway

Rust replacement for `collector/pve_proxy.py` + nginx static serving. One static
binary: serves the cluster UI, proxies allowlisted Proxmox API calls, aggregates
`/api/status`.

## Build

```bash
uv tool install soldr            # build wrapper required by this host's hooks
soldr cargo build --release      # -> target/release/pve-gateway
```

Linux: built and tested. Windows: the same source builds natively with
`soldr cargo build --release` on Windows (axum/tokio/reqwest are cross-platform);
no Windows cross-linker (mingw) is installed here, so no .exe is produced in CI
from this host.

## Run

```bash
PVE_USER=root@pam PVE_PASSWORD=... BIND=dashboard.example.local:8088 \
STATIC_DIR=./public ./pve-gateway
```

| Env | Default | Meaning |
|---|---|---|
| `BIND` | `127.0.0.1:8088` | listen address |
| `PVE_API_URL` | `https://10.0.0.10:8006` | cluster endpoint (no `/api2/json`) |
| `PVE_USER` | required | `root@pam`, `user@pve`, … |
| `PVE_PASSWORD` | required | ticket-auth password |
| `PVE_TOKEN` | — | optional API token (not yet used; ticket auth is implemented) |
| `STATIC_DIR` | `./public` | UI root |
| `PVE_ALLOW_WRITE` | `0` | `1` enables POST actions from the write allowlist |
| `PVE_VERIFY_TLS` | `0` | `1` verifies the PVE certificate |


## Features

### Dashboard (WASM, Leptos)
- Host overview with reserved layout slots (adds hosts without reflowing), sorted prox1..proxN
- Capacity/usage table by host plus a cluster row (CPU threads, memory, network, GPU)
- 24-hour trend charts per host (CPU, memory, network) drawn as inline SVG; GPU shown as
  `n/a` when no host-level GPU counters exist
- Inventory tree: hosts expand to their VMs; click a VM for live stats, right-click for actions
- VM details: vCPU allocated vs used, memory used/available/allocated, disk used/free,
  network in/out, guest-agent state

### VM actions
| Action | API |
|---|---|
| start / shutdown / reboot / hard stop | `POST …/status/{start,shutdown,reboot,stop}` |
| migrate (target list) | `POST …/migrate` with `target`, `online` |
| **clone** (full or linked) | `POST …/clone` with `newid`, `full`, `name`, `target`, `storage`, `snapname` |
| edit hardware (cores/sockets/memory) | `POST …/config` |
| console (noVNC) | `POST /api/console/session/...` then `WS /api/console/ws/{id}` |
| copy VMID | clipboard |

### Maintenance
- Plan: migrate every VM off a host, balancing **allocated** memory (maxmem) largest-first,
  shut down GPU-passthrough VMs (fail-closed when the config cannot be read)
- Execute: parallel migrations + shutdowns, then a drain check that refuses to call the host
  safe while anything is still running
- Patch/reboot and restore (migrate back + power on stopped VMs)

### Creation
- New VM (config only), new bridge, new storage (dir) from the datacenter right-click menu

## Clone semantics
`full=1` copies disks into independent volumes and can target another node/storage.
`full=0` creates a linked clone that shares the source snapshot — requires `snapname` and must
stay on the same storage. The UI defaults to a full clone and names the copy `<name>-clone`.

## Routes

| Route | Behaviour |
|---|---|
| `GET /api/pve/healthz` | liveness, reports impl/pve/write flag |
| `GET /api/pve/*path` | read allowlist → PVE `/api2/json/*path` |
| `POST /api/pve/*path` | write allowlist, only if `PVE_ALLOW_WRITE=1` |
| `GET /api/status` | aggregates `/version`, `/cluster/status`, `/cluster/resources` |
| `GET /api/pve-console/*` | **not ported** — returns 501 |
| everything else | static files from `STATIC_DIR` |

Allowlist mirrors the Python proxy (`READ_RE` / `WRITE_RE`): no generic URL
parameter, so the process cannot be pointed at another host.

Auth: `POST /api2/json/access/ticket`, cached 90 min, re-login on 401.

## Not implemented yet

- Console WebSocket tunnel (`/api/pve-console/...`) — needs `vncproxy` POST and a
  bidirectional WS pipe.
- API-token auth (ticket only).
- The richer `/api/pve/inventory` document from `cluster_collector.py`.

## Staging deployment (2026-12-04)

- Binary: `/home/btamisiea/staging/pve-gateway/pve-gateway`
- Start script (sources `gw.env`): `~/staging/pve-gateway/start.sh`
- URL: `http://dashboard.example.local:8088/`
- Runs read-only (`PVE_ALLOW_WRITE` unset), no auth/TLS in front — LAN only.
- Not persistent across reboot (nohup); add a systemd unit to keep it running.


## Tokens and audit

### Least-privilege tokens (recommended over root@pam)

```bash
# read-only identity for the dashboard view
pveum user add dashboard@pve --comment "rust-ui read"
pveum aclmod / --users dashboard@pve --roles PVEAuditor
pveum user token add dashboard@pve readonly --privsep 1
# operator identity for actions
pveum user add operator@pve --comment "rust-ui write"
pveum aclmod /vms --users operator@pve --roles PVEVMAdmin
pveum aclmod /storage --users operator@pve --roles PVEDatastoreAdmin
pveum user token add operator@pve write --privsep 1
```

**`--privsep 1` gives the token its own empty ACL** — the user's roles do not apply
to it. Grant the roles to the *token* as well, or create it with `--privsep 0`:

```bash
pveum aclmod /        --tokens 'operator@pve!write' --roles PVEAuditor
pveum aclmod /vms     --tokens 'operator@pve!write' --roles PVEVMAdmin
pveum aclmod /storage --tokens 'operator@pve!write' --roles PVEDatastoreAdmin
pveum aclmod /        --tokens 'dashboard@pve!readonly' --roles PVEAuditor
```

Symptom if you skip that step: reads such as `/cluster/status` return 403 while
`/nodes` appears to work — a misleading partial success. Actions performed with the
token show up in PVE's task log as `operator@pve!write`, which is how you confirm
the identity end to end.

Export the token instead of a password:

```bash
PVE_TOKEN='operator@pve!write=<secret>'
```

When `PVE_TOKEN` is set the gateway sends `Authorization: PVEAPIToken=…` and never
requests a ticket (no CSRF token either). Password/ticket auth remains the fallback.
A read-only deployment can run with `PVE_ALLOW_WRITE=0` and only the auditor token.

### Audit log

Every POST/DELETE the dashboard performs is appended as one JSON line:

```json
{"ts":1796524410,"actor":"10.0.0.20","method":"POST","path":"/nodes/prox1/qemu/134/snapshot","status":200,"detail":""}
```

Location: `AUDIT_LOG` (default `./audit.jsonl`; the packaged unit uses
`/var/lib/rust-ui/audit.jsonl` with `ReadWritePaths=`). Read it with
`GET /api/audit?limit=N` or the **audit** tab.

Known limitation: `actor` is the client address unless the reverse proxy passes
`X-Auth-User`; the bundled nginx drops that header, so all entries look like the
same proxy. Wiring the login service's username through is the next step.


## Authentication (rust-auth)

The login gate is a **Rust binary** (`src/bin/rust-auth.rs`), replacing the previous
Python service. It is wire-compatible with the nginx vhosts and with existing
sessions:

| Route | Behaviour |
|---|---|
| `GET /auth` | session check for `auth_request`; 200 + `X-Auth-User` or 401 |
| `GET /login` | sign-in page (honours `?next=`, safe-redirect only) |
| `POST /login` | LDAP/AD bind, sets `clusterui_session`, 302 to `next` (default `/`) |
| `GET /logout` | clears the cookie |

Cookie: `clusterui_session`, base64url(JSON `{u,exp}`) + HMAC-SHA256, `HttpOnly;
Secure; SameSite=Lax`, TTL from `COOKIE_TTL`. Same format and secret as before, so
upgrading does not log users out.

Config comes from the existing `/etc/cluster-ui/ldap-auth.env`
(`LDAP_URLS`, `LDAP_BASE_DN`, `LDAP_UPN_SUFFIX`, `LDAP_ADMIN_GROUP`,
`COOKIE_SECRET`, `COOKIE_TTL`, `LISTEN`, `PORT`).

**TLS caveat:** `LDAP_URLS` must use the domain controller's **DNS name**
(`ldaps://dc1.example.local:636`), not an IP — the DC certificate's SAN is a DNS
name, and native-tls verifies it. An IP literal fails with
`certificate verify failed: IP address mismatch`. The issuing CA must be in the
host trust store (`/usr/local/share/ca-certificates`).

`X-Auth-User` is forwarded by nginx to the gateway, which records it as the audit
`actor`, so the audit log names the person rather than a proxy address.


## Break-glass access (deliberately preserved)

The dashboard is **never** the only way into the estate. Root SSH to the Proxmox
nodes stays enabled and independent of the dashboard, the login gate and the API
token:

```bash
ssh root@<node>        # PermitRootLogin yes on prox1/prox2/prox3
```

Nothing in this project changes `sshd_config`, the node root password, or the
`root@pam` PVE account — those remain the out-of-band path if the dashboard, the
Rust auth gate, or nginx is down. Verified after the auth migration: root login
succeeds on all three nodes.

The dashboard's own privileged host operations (the maintenance patch script,
which runs `ssh root@node` from the gateway) are recorded in the audit log as
`EXECUTE /nodes/<host>/maintenance` with the acting user, so host-root actions
taken *through* the UI are attributable.

**Not covered:** direct root logins made outside the dashboard. Ingesting
`/var/log/auth.log` from each node would put those in the same audit trail — that
is an optional integration, deliberately not enabled by default.


## Provider: host SSH logins (auth.log / journald)

Dashboard actions are audited by the gateway itself; **host-level root/SSH logins**
are covered by an optional provider so break-glass access is attributable too.

**Gateway side** — `POST /api/audit/ingest`, guarded by `AUDIT_INGEST_TOKEN`
(header `X-Ingest-Token`). The nginx vhost exposes that one path with
`auth_request off` because the token is the authentication; every other path stays
behind the login gate.

**Collector** — `tools/authlog-collector.py`, deployed anywhere that can SSH to
the nodes (here: the control host, as a systemd user timer every 5 minutes):

```ini
AUTHLOG_NODES=prox1=10.0.0.10,prox2=10.0.0.11,prox3=10.0.0.12
AUTHLOG_SSH_USER=root
AUTHLOG_SSH_PASSWORD=…            # or use keys/agent
GATEWAY_URL=https://dashboard.example
INGEST_TOKEN=…                    # must equal AUDIT_INGEST_TOKEN
AUTHLOG_MAX_AGE=900
```

Entries land as `actor: "<account>@<node>"`, `method: "SSH"`, `status` 200 for
accepted / 401 for failed, detail `Accepted password from <ip>`.

**Two parser gotchas** (both cost debugging time):

1. Modern OpenSSH on PVE logs as **`sshd-session[pid]`**, not `sshd[pid]`.
2. `journalctl -o short-iso` timestamps carry a **`-06:00`** offset; a pattern
   expecting `-0600` never matches.

Limitations: reads only the `ssh` journal unit (not all of syslog), and a node
that is unreachable is skipped — the provider never blocks on a dead host.


## Alerts (Phase 2)

A background loop evaluates cluster state every `ALERT_INTERVAL_S` (default 60) and
keeps the current alert set; newly-firing keys are pushed to an optional webhook.

| Variable | Default | Meaning |
|---|---|---|
| `ALERT_MEM_PCT` | 90 | node memory used % |
| `ALERT_STORAGE_PCT` | 85 | datastore used % |
| `ALERT_CPU_PCT` | 95 | node CPU % |
| `ALERT_WEBHOOK_URL` | unset | POST `{text, alert}` JSON on a new alert |
| `ALERT_INTERVAL_S` | 60 | evaluation period |

Exposed at `GET /api/alerts` and the **alerts** tab. Alerts carry a stable `key`
(`mem:prox1`, `storage:norep_ds1`), so the webhook fires once per state change
rather than every cycle. Severity is `warning`, escalating to `critical` at 95%.

## Firewall view (Phase 2, read-only)

The **firewall** tab shows PVE rules for the cluster, a node, or a VM
(`/cluster/firewall/rules`, `/nodes/{n}/firewall/rules`,
`/nodes/{n}/{type}/{id}/firewall/rules`). It also reads
`/cluster/firewall/options` and states plainly when the PVE firewall is
**disabled at cluster level**, so an empty table is never mistaken for "no rules
needed". Editing is intentionally not implemented — this pass is visibility only.


## HA and replication view (Phase 2, read-only)

The **ha** tab renders three things, and says so plainly when they are empty:

| Section | Source |
|---|---|
| Cluster manager status (quorum, master, fencing, LRM per node) | `/cluster/ha/status/current` |
| HA-managed guests | `/cluster/ha/resources` |
| PVE replication jobs | `/cluster/replication` |

An empty guest/​job table is labelled as *"no HA-managed guests"* / *"no PVE
replication jobs"* rather than looking like a failed load

**HA management** (add / edit / remove) is available in the same tab: enter a
resource id (`vm:134`), optional group, `max_restart`, `max_relocate`, then
*add to HA*. Existing rows get **edit** (pre-fills the form, saves with PUT) and
**remove** (DELETE). All three are audited.

Permission note: HA management requires **`Sys.Console` on `/`**, which is stronger
than the VM/datastore roles. A `--privsep 1` token does *not* inherit its user's
roles, and PVE also refused a token that held the privilege only through a custom
role; the arrangement that works is `privsep 0` on the token plus a role containing
`Sys.Audit, Sys.Console, Sys.Modify` bound to the **user**. Symptom of getting it
wrong is indistinguishable from a gateway bug: a 403 with
`Permission check failed (/, Sys.Console)`.
 — a cluster can be
healthy with both empty, and an operator needs to tell those apart. Editing is not
implemented; this is visibility only.


## Pending changes (Phase 2)

Clicking a VM shows a **pending changes** section sourced from
`/nodes/{n}/{type}/{id}/pending`. PVE returns *every* config key with its current
value, so the panel filters to rows that actually carry a `pending` (or `delete`)
field — otherwise it would look like the whole config was staged. Empty state says
"no staged changes — the config on disk matches the running definition".

Applying is deliberately not offered here: staged hardware changes require the VM
to be stopped or restarted, and that decision belongs to the operator, not a
one-click in a monitoring view.


## Load balancing with affinity rules

A DRS-style **planner** scores each node and proposes migrations. It is
plan-then-apply — there is deliberately **no automatic migration loop**.

Score = `0.7 × memory allocation ratio + 0.2 × cpu usage + 0.1 × network rate`,
memory dominating because a live migration moves memory. Network uses the node's
measured **rate** from rrddata; the `netin/netout` fields in `cluster/resources`
are cumulative counters and are not used.

Hard constraints:
- **GPU-passthrough VMs are never moved** (they cannot live-migrate); an unreadable
  VM config fails closed and is also skipped
- affinity groups in `BALANCE_RULES_FILE`:

```json
{ "anti_affinity": [[134, 101]], "affinity": [[100, 101]], "pinned": [134] }
```

| Variable | Default | Meaning |
|---|---|---|
| `BALANCE_THRESHOLD` | 0.15 | minimum score spread before a move is proposed |
| `BALANCE_MAX_MOVES` | 3 | cap per plan |
| `BALANCE_RULES_FILE` | unset | affinity / anti-affinity / pinned lists |

`GET /api/balance/plan` (read-only) and `POST /api/balance/apply` (audited as
`BALANCE`, requires writes). The **balance** tab shows node scores, the proposed
moves, and an apply button that asks for confirmation first.

Not implemented: automatic execution. `BALANCE_AUTO` is reserved and currently
does nothing — the plan is always applied by a human.


## ISO upload (Phase 2)

The **storage** tab lists volumes, deletes them, and uploads ISOs from the browser:
`FormData` (file field `filename`, `content=iso`) POSTs to
`/api/pve/nodes/{node}/storage/{storage}/upload`; the gateway streams it to PVE.
The body limit is 8 GB and nginx is `client_max_body_size 0`.

No JavaScript glue: the form is built with `web-sys` and `fetch_with_request`, so
the browser sets the multipart boundary and streams the file — the page never
base64-encodes it into memory first.

**Verified** end to end through nginx with a session cookie: 4 MB test ISO → `imgcopy`
task → volume listed in `swap` → deleted. The gateway must forward the client's
`Content-Type` verbatim — rewriting it to `application/x-www-form-urlencoded`
destroys the multipart boundary and PVE rejects the upload.


### HA management (add / edit / remove)

In the **ha** tab: enter a resource id (`vm:134`), optional group, `max_restart`,
`max_relocate`, then **add to HA**. Existing rows get **edit** (pre-fills the form,
saves with PUT) and **remove** (DELETE). All three are audited (POST/PUT/DELETE).

**Permission note (cost real debugging time):** HA management requires
`Sys.Console` on `/`. A `--privsep 1` token does not inherit its user's roles, and
PVE still refused a token that held the privilege only through a custom role bound
to the token. What works: **`privsep 0`** on the token, plus a role containing
`Sys.Audit, Sys.Console, Sys.Modify` bound to the **user**. The failure looks like a
gateway bug — `403 Permission check failed (/, Sys.Console)` — while the same call
succeeds for `root@pam`.

Diagnostic rule used throughout: a gateway allowlist rejection says
`write path not allowlisted`; anything else (403, 500) is PVE answering, so read the
body before blaming the proxy.


## Integration framework (Phase 3)

Nothing about NetApp, the ASA, switches, Exchange or load balancers is compiled in.
A site declares what it wants watched:

```json
{
  "integrations": [
    {"name": "core-switch", "kind": "tcp",  "host": "10.0.0.2", "port": 22},
    {"name": "netapp",      "kind": "http", "url": "https://10.0.0.5/",
     "insecure": true, "expect": 303},
    {"name": "asa",         "kind": "http", "url": "https://10.0.0.1/",
     "auth_env": "ASA_AUTH", "header": "Authorization", "expect": 200}
  ]
}
```

| Variable | Default | Meaning |
|---|---|---|
| `INTEGRATIONS_FILE` | `/etc/rust-ui/integrations.json` | provider list |
| `INTEGRATIONS_TTL` | 30 | result cache seconds |

Two generic probe kinds: **`tcp`** (connection opens) and **`http`** (status
matches `expect`). `auth_env` names an **environment variable** holding the header
value, so credentials never live in the config. `insecure: true` skips TLS
verification for appliances with self-signed certificates.

Probes do **not** follow redirects: for appliances like OWA or ONTAP the 302/303
*is* the healthy answer. Getting that wrong reported NetApp as down while it was
answering 303 to its login page.

Results appear in the **integrations** tab (name, kind, status, latency, detail),
cached for `INTEGRATIONS_TTL` so the page does not hammer the estate.

### HA groups vs HA rules (PVE 9)

PVE 9 **migrated HA groups to HA rules** — `/cluster/ha/groups` returns
"ha groups have been migrated to rules" and cannot be created. Placement is
expressed as `node-affinity` rules instead:

| Older concept | PVE 9 equivalent |
|---|---|
| group = node list | rule `type=node-affinity`, `nodes=…` |
| VM membership | rule `resources=vm:134,vm:101` |
| keep apart | `affinity=negative` |
| keep together | `affinity=positive` |

Rules only accept **HA-managed** resources, so a VM must be added to HA before a
rule may reference it. The rule update endpoint accepts `type` only — the UI
implements *edit* as delete-and-recreate.


### NetApp panel
#### Per-volume mirror status (and the lag caveat)

The volumes table carries a **snapmirror** column. Two sources feed it:

1. REST relationships (both directions merged — the unfiltered call can return
   zero even when they exist; `source_only=true` / `destination_only=true` work).
2. A CLI collector (`tools/netapp-lag-collector.py`, 5-minute timer) running
   `snapmirror list-destinations -instance` and POSTing to `/api/netapp/lag`,
   token-protected the same way as the audit ingest.

**Lag time is not exposed by this cluster for these relationships** — not by REST
(no `lag_time` field, transfers empty), not by the CLI (`snapmirror show` reports
"no entries"; `list-destinations -instance` has Source/Destination Path and
Relationship Status only). Real lag lives on the source peer, which this
deployment cannot authenticate to. The column therefore shows the authoritative
**relationship status** (e.g. `Idle`); the collector still carries `lag_time` so
it will display automatically if a relationship ever reports it.

ONTAP CLI quirks met on the way: the pager must be disabled (`rows 0`) or output
stops at "Press <space> to page down"; `list-destinations -fields` rejects
`state`; `-instance` is the view that has the data.


An integration with `kind: "netapp"` gets a full panel rather than a bare probe:

```json
{"name": "netapp", "kind": "netapp", "url": "https://10.0.0.5",
 "insecure": true, "auth_env": "NETAPP_AUTH"}
```

`NETAPP_AUTH` holds `user:password`; the gateway converts it to Basic auth.
`GET /api/netapp` returns the cluster identity, every volume (SVM, state, used,
size, percent) and the SnapMirror relationships with lag and health, cached 30 s.

Two things learned against real ONTAP:

- `fields=used` is rejected — space lives at `space.used`, and asking for a field
  that does not exist fails the whole request with code 262197.
- A cluster can legitimately return **zero** relationships: if replication is
  defined destination-side on the peer, the source cluster has none to list. The
  panel says so rather than implying breakage.


### ASA panel

The firewall has no usable API, so a collector (`tools/asa-collector.py`,
5-minute timer) runs **read-only `show` commands** over SSH and POSTs a snapshot to
`/api/asa/ingest` (X-Ingest-Token; nginx exposes that one path with
`auth_request off`). The **asa** tab shows:

- ASA version, sessions in use / most used, default route (gateway + interface)
- failover state, with the peer when one exists
- every interface with address, link status and protocol

Current estate: ASA **9.8(1)**, 9 interfaces, ~180 sessions, **failover off —
single unit**, which the panel states rather than leaving blank.

Collector credential is `ASA_PASSWORD` (or `PVE_SSH_PASSWORD`) in its own
`~/.config/asa-collector/env` (600); the gateway never holds firewall credentials.


### Switch panel (Dell PowerConnect 8024F)

Collector `tools/switch-collector.py` (5-minute timer) runs read-only `show`
commands over SSH and posts to `/api/switch/ingest`. The **switch** tab shows:

- stack members and their roles (Mgmt Sw / Stack Mbr) with status
- stack links (`Te1/0/23-24`, `Te2/0/23-24`) with state and speed
- port-channels with active and inactive members per channel
- VLAN list, and a ports up/down summary

Legacy SSH options are required by this firmware (`diffie-hellman-group1-sha1` /
`ssh-rsa`). Version comes from the per-unit image table
(`unit image1 image2 current-active next-active`) — there is no
"Software Version" line, so the active image is resolved from `current-active`.

Live snapshot: fw **5.1.17.1**, 2 members OK, 4 stack links Up @10G, Po1–Po5
each with one leg per unit plus Po7 (ASA transit), 16 VLANs, 22 ports up / 22 down.

### Exchange panel and patch/reboot plan (Phase 3)

Collector `tools/exchange-collector.py` (5-minute timer) talks **WinRM** to both
DAG members and posts to `/api/exchange/ingest`. The **exchange** tab shows:

- per server: build, failing services, transport queues, OWA status, DuoOwa
  presence, uptime, pending-reboot flag, EDB copies, top application errors
- **database copy table** — status, active/passive, copy queue, replay queue,
  content index (from `Get-MailboxDatabaseCopyStatus`)
- **patch/reboot plan** with health gates and a safe reboot order

**Why a scheduled task:** the Exchange Management Shell snap-in loads over
WinRM, but every AD-backed cmdlet fails with *"Active Directory operation
failed … supplied credential is invalid"* — WinRM cannot delegate credentials
(the classic double-hop). The collector therefore writes a short PS1, registers
a one-shot task as **SYSTEM** (the computer account is an Exchange Server, so
local AD reads work), starts it, polls for the JSON, then unregisters the task.
This runs on **one** node only: `Get-MailboxDatabase | Get-MailboxDatabaseCopyStatus`
returns every copy in the DAG.

**Plan semantics** — the plan is advisory (no execution endpoint):

| gate | passes when |
| --- | --- |
| both servers reporting / fresh | 2 servers, snapshot < 15 min old |
| every copy Mounted or Healthy | no Failed/Suspended/Seeding copy |
| replication queues drained | worst copy/replay queue ≤ 10 logs |
| content index healthy | `Healthy`/`NotApplicable`/`Crawling` only |
| every database has an active copy | at least one `ActiveCopy=true` per DB |
| per server | IS, Transport, FrontEndTransport, RPC running; queues 0; OWA 200/302; fixed volumes above 10 GB/15 % free; no pending reboot |

Reboot order puts nodes that hold **only passive copies** first, so patching the
first node interrupts no mailboxes; the node holding the active copy goes last.
A Windows restart is the supported path for Exchange CU/SU patches — do not stop
services by hand. Between nodes: wait ≥ 15 min, confirm the patched node's copy
is `Healthy` with replay queue 0, and send a test message in both directions.

WinRM command-line limit: pywinrm sends one `-EncodedCommand`, and this script is
past Windows' 8191-character limit ("The command line is too long"), so the
collector uploads it in base64 chunks and runs it with `-File`.

## Optional integrations (design for GitHub)

The core dashboard needs **only a Proxmox endpoint**. Everything specific to one
site is declared in an optional config file and the corresponding panel is hidden
when the block is absent:

```toml
# /etc/rust-ui/integrations.toml  (all blocks optional)
[pve]
url = "https://pve.example:8006"
user = "dashboard@pve"          # API token preferred over a password

[netapp]                        # storage / SnapMirror panel
host = "cluster-mgmt.example"
user = "readonly"

[asa]                           # firewall panel
host = "fw.example"
user = "readonly"

[switch]                        # stack / LACP / VLAN panel
host = "core-switch.example"
kind = "powerconnect"           # or "arista", "cisco"

[exchange]                      # queues / DB copies panel
hosts = ["exch1.example", "exch2.example"]

[loadbalancer]                  # farm / backend panel
kind = "relianoid"
hosts = ["lb1.example", "lb2.example"]
```

Implemented so far: **Phase 1** — snapshots, storage browser (list/delete), backup
trigger, task log viewer, task cancel. Phase 2 adds alerts, PVE firewall view,
replication/HA state, pending-changes view and token/audit support. Phase 3 adds
the integration blocks above, each self-contained so a user can adopt only what
they run.
