#!/usr/bin/env python3
"""Cisco ASA snapshot collector.

Reads the firewall over SSH (read-only commands only) and POSTs a JSON snapshot
to the gateway's /api/asa/ingest, which the ASA panel renders.

Environment:
    ASA_HOST / ASA_USER / ASA_PASSWORD, or reuse PVE_SSH_PASSWORD with ASA_USER
    GATEWAY_URL      default http://127.0.0.1:8089
    INGEST_TOKEN     must match AUDIT_INGEST_TOKEN
"""

import json
import os
import re
import sys
import urllib.request

import pexpect

COMMANDS = [
    ("interfaces", "show interface ip brief"),
    ("failover", "show failover | include host|State|Status|Failover"),
    ("conn", "show conn count"),
    ("route", "show route 0.0.0.0"),
    ("version", "show version | include Version"),
]


def env(k, d=""):
    return os.environ.get(k, d)


def run(host, user, password):
    opts = ("-o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null "
            "-o KexAlgorithms=+diffie-hellman-group14-sha1 -o HostKeyAlgorithms=+ssh-rsa "
            "-o PubkeyAuthentication=no -o PreferredAuthentications=password "
            "-o NumberOfPasswordPrompts=1 -o ConnectTimeout=10")
    child = pexpect.spawn(f"ssh {opts} {user}@{host}", encoding="utf-8",
                          timeout=60, maxread=300000)
    out = {}
    try:
        child.expect([r"[Pp]assword:"], timeout=15)
        child.sendline(password)
        child.expect([r"[>#] *$"], timeout=25)
        if not child.after.strip().endswith("#"):
            child.sendline("enable")
            if child.expect([r"[Pp]assword:", r"# *$"], timeout=15) == 0:
                child.sendline(password)
                child.expect([r"# *$"], timeout=15)
        child.sendline("terminal pager 0")
        child.expect([r"# *$"], timeout=15)
        for key, cmd in COMMANDS:
            child.sendline(cmd)
            child.expect([r"# *$", pexpect.TIMEOUT], timeout=40)
            out[key] = child.before
        return out
    finally:
        child.sendline("exit")
        child.close(force=True)


def parse(raw):
    snap = {"interfaces": [], "failover": {}, "conn": {}, "route": {}, "version": ""}

    for line in raw.get("interfaces", "").splitlines():
        m = re.match(
            r"^(GigabitEthernet[\d/.]+)\s+(\S+)\s+\S+\s+\S+\s+(up|down|administratively down)\s+(up|down)",
            line.strip(),
        )
        if m:
            snap["interfaces"].append({
                "name": m.group(1), "ip": m.group(2),
                "status": m.group(3), "protocol": m.group(4),
            })

    fo = raw.get("failover", "")
    snap["failover"]["enabled"] = "Failover On" in fo
    if not snap["failover"]["enabled"]:
        snap["failover"]["state"] = "single unit (failover off)"
    m = re.search(r"This host:\s*(\w+)\s*-\s*([A-Za-z ]+)", fo)
    if m:
        snap["failover"]["unit"] = m.group(1)
        snap["failover"]["state"] = m.group(2).strip()
    m = re.search(r"Other host:\s*(\w+)\s*-\s*([A-Za-z ]+)", fo)
    if m:
        snap["failover"]["peer"] = f"{m.group(1)} - {m.group(2).strip()}"

    m = re.search(r"(\d+)\s+in use,\s*(\d+)\s+most used", raw.get("conn", ""))
    if m:
        snap["conn"] = {"in_use": int(m.group(1)), "most_used": int(m.group(2))}

    for line in raw.get("route", "").splitlines():
        m = re.search(r"\*\s+([\d.]+),\s+via\s+(\S+)", line)
        if m:
            snap["route"] = {"gateway": m.group(1), "interface": m.group(2)}
            break

    m = re.search(r"(\d+\.\d+\(\d+\)\S*)", raw.get("version", ""))
    snap["version"] = m.group(1) if m else raw.get("version", "").strip().splitlines()[0][:60]

    return snap


def main():
    host = env("ASA_HOST")
    user = env("ASA_USER")
    if not host or not user:
        print("ASA_HOST and ASA_USER are required", file=sys.stderr)
        return 1
    password = env("ASA_PASSWORD") or env("PVE_SSH_PASSWORD")
    if not password:
        print("ASA_PASSWORD (or PVE_SSH_PASSWORD) is required", file=sys.stderr)
        return 1
    gateway = env("GATEWAY_URL", "http://127.0.0.1:8089").rstrip("/")
    token = env("INGEST_TOKEN")

    snap = parse(run(host, user, password))
    body = json.dumps(snap).encode()
    req = urllib.request.Request(f"{gateway}/api/asa/ingest", data=body,
                                 headers={"Content-Type": "application/json",
                                          "X-Ingest-Token": token or ""})
    with urllib.request.urlopen(req, timeout=15) as r:
        json.loads(r.read())
    print(f"shipped: {len(snap['interfaces'])} interface(s), "
          f"failover={snap['failover'].get('state', '?')}, conns={snap['conn'].get('in_use', '?')}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
