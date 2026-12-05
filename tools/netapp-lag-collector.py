#!/usr/bin/env python3
"""SnapMirror lag shipper.

ONTAP's REST API does not expose lag_time for these XDP relationships, so the
CLI is the source of truth. This runs `snapmirror show -fields ...` over SSH and
POSTs the rows to the gateway (`/api/netapp/lag`), which merges them into the
NetApp panel.

Environment:
    NETAPP_HOST / NETAPP_USER / NETAPP_PASS   (or NETAPP_SSH_KEY)
    GATEWAY_URL        default http://127.0.0.1:8089
    INGEST_TOKEN       must match AUDIT_INGEST_TOKEN on the gateway
"""

import json
import os
import re
import sys
import urllib.request

import pexpect

FIELDS = "source-path,destination-path,lag-time,healthy,state"


def env(k, d=""):
    return os.environ.get(k, d)


def run_cli(host, user, password, command):
    opts = ("-o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null "
            "-o PubkeyAuthentication=no -o PreferredAuthentications=password "
            "-o ConnectTimeout=10")
    child = pexpect.spawn(f"ssh {opts} {user}@{host}", encoding="utf-8",
                          timeout=45, maxread=200000)
    try:
        if child.expect([r"[Pp]assword:", r"[>#] *$", pexpect.TIMEOUT], timeout=15) == 0:
            child.sendline(password)
            child.expect([r"[>#] *$"], timeout=25)
        child.sendline("rows 0")
        child.expect([r"[>#] *$"], timeout=15)
        child.sendline(command)
        child.expect([r"[>#] *$"], timeout=40)
        return child.before
    finally:
        child.close(force=True)


def parse(raw):
    """Parse `snapmirror list-destinations -instance` blocks.

    ONTAP exposes no lag-time for these idle XDP destinations (neither CLI nor
    REST); the authoritative facts available here are the source/destination
    paths and the relationship status.
    """
    rows, cur = [], {}
    for line in raw.splitlines():
        line = line.replace("\r", "")
        if ":" not in line:
            continue
        key, _, val = line.partition(":")
        key, val = key.strip(), val.strip()
        if key == "Source Path":
            if cur.get("source"):
                rows.append(cur)
            cur = {"source": val, "destination": "", "lag_time": "", "healthy": "", "state": ""}
        elif key == "Destination Path" and cur:
            cur["destination"] = val
        elif key == "Relationship Status" and cur:
            cur["state"] = val
    if cur.get("source"):
        rows.append(cur)
    return [r for r in rows if r["destination"]]


def main():
    host, user, password = env("NETAPP_HOST"), env("NETAPP_USER"), env("NETAPP_PASS")
    if not host or not user or not password:
        print("NETAPP_HOST/NETAPP_USER/NETAPP_PASS are required", file=sys.stderr)
        return 1
    gateway = env("GATEWAY_URL", "http://127.0.0.1:8089").rstrip("/")
    token = env("INGEST_TOKEN")

    raw = run_cli(host, user, password, "snapmirror list-destinations -instance")
    rows = parse(raw)
    if not rows:
        print("no snapmirror rows parsed", file=sys.stderr)
        return 1

    body = json.dumps(rows).encode()
    req = urllib.request.Request(f"{gateway}/api/netapp/lag", data=body,
                                 headers={"Content-Type": "application/json",
                                          "X-Ingest-Token": token or ""})
    with urllib.request.urlopen(req, timeout=15) as r:
        resp = json.loads(r.read())
    print(f"shipped {resp.get('ingested', 0)} relationship(s)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
