#!/usr/bin/env python3
"""auth.log / journald shipper for the Rust dashboard audit trail.

Runs anywhere that can SSH to the Proxmox nodes. It reads root SSH logins
(successful and failed) since the last run and POSTs them to the gateway's
/api/audit/ingest endpoint, so host-level access lands in the same audit log as
dashboard actions.

Configuration (environment):
    AUTHLOG_NODES        "node1=10.0.0.11,node2=10.0.0.12"   (required)
    AUTHLOG_SSH_USER     default "root"
    AUTHLOG_SSH_PASSWORD password for SSH (or use an SSH agent/key)
    GATEWAY_URL          default "http://127.0.0.1:8089"
    INGEST_TOKEN         must match AUDIT_INGEST_TOKEN on the gateway
    AUTHLOG_STATE        default "~/.cache/authlog-collector/state.json"
    AUTHLOG_MAX_AGE      seconds of history on first run (default 3600)

Exit codes: 0 ok, 1 configuration/transport error.
"""

import json
import os
import re
import sys
import time

import pexpect

STATE_DEFAULT = os.path.expanduser("~/.cache/authlog-collector/state.json")
LINE_RE = re.compile(
    r"^(?P<ts>\d{4}-\d\d-\d\dT[\d:.]+(?:[+-]\d{2}:?\d{2})?)\s+\S+\s+sshd(?:-session)?\[\d+\]:\s+"
    r"(?P<result>Accepted|Failed)\s+(?P<method>\S+)\s+for\s+(?:invalid user\s+)?"
    r"(?P<account>[^\s]+)\s+from\s+(?P<source>\S+)"
)


def env(k, d=""):
    return os.environ.get(k, d)


def load_state(path):
    try:
        with open(path) as f:
            return json.load(f)
    except Exception:
        return {}


def save_state(path, state):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    tmp = path + ".tmp"
    with open(tmp, "w") as f:
        json.dump(state, f)
    os.replace(tmp, path)


def ssh_run(host, user, password, command, timeout=25):
    opts = ("-o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null "
            "-o PubkeyAuthentication=no -o PreferredAuthentications=password "
            "-o ConnectTimeout=8 -o KexAlgorithms=curve25519-sha256")
    child = pexpect.spawn(f"ssh {opts} {user}@{host}", encoding="utf-8",
                          timeout=timeout, maxread=200000)
    try:
        if child.expect([r"[Pp]assword:", r"[#$] *$", pexpect.TIMEOUT], timeout=10) == 0:
            child.sendline(password)
            child.expect([r"[#$] *$"], timeout=15)
        # Wait for the shell prompt rather than a marker string: the marker would
        # match its own echo in the command line and return no output.
        child.sendline(command)
        child.expect([r"[#$] *$"], timeout=timeout)
        return child.before
    finally:
        child.close(force=True)


def parse(lines, node):
    out = []
    for line in lines.splitlines():
        m = LINE_RE.match(line.strip())
        if not m:
            continue
        out.append({
            "node": node,
            "ts": int(time.time()),
            "account": m.group("account"),
            "result": m.group("result"),
            "method": m.group("method"),
            "source": m.group("source"),
        })
    return out


def main():
    nodes_env = env("AUTHLOG_NODES")
    if not nodes_env:
        print("AUTHLOG_NODES is required (node=address pairs)", file=sys.stderr)
        return 1
    nodes = {}
    for pair in nodes_env.split(","):
        if "=" in pair:
            name, addr = pair.split("=", 1)
            nodes[name.strip()] = addr.strip()

    user = env("AUTHLOG_SSH_USER", "root")
    password = env("AUTHLOG_SSH_PASSWORD")
    gateway = env("GATEWAY_URL", "http://127.0.0.1:8089").rstrip("/")
    token = env("INGEST_TOKEN")
    state_path = os.path.expanduser(env("AUTHLOG_STATE", STATE_DEFAULT))
    max_age = int(env("AUTHLOG_MAX_AGE", "3600"))
    state = load_state(state_path)
    now = int(time.time())

    collected = []
    for name, addr in nodes.items():
        since = int(state.get(name, now - max_age))
        cmd = (f"journalctl -u ssh -o short-iso --since '@{since}' 2>/dev/null "
               "| grep -E 'Accepted |Failed ' | tail -200")
        try:
            raw = ssh_run(addr, user, password, cmd)
        except Exception as exc:  # noqa: BLE001 - a node being unreachable must not stop the rest
            print(f"{name}: ssh failed: {exc}", file=sys.stderr)
            continue
        entries = parse(raw, name)
        # journald repeats the last second; drop anything already sent
        entries = [e for e in entries if e["ts"] >= since]
        collected.extend(entries)
        state[name] = now

    if not collected:
        save_state(state_path, state)
        print("no new logins")
        return 0

    import urllib.request
    body = json.dumps(collected).encode()
    req = urllib.request.Request(f"{gateway}/api/audit/ingest", data=body,
                                 headers={"Content-Type": "application/json",
                                          "X-Ingest-Token": token or ""})
    try:
        with urllib.request.urlopen(req, timeout=15) as r:
            resp = json.loads(r.read())
    except Exception as exc:  # noqa: BLE001
        print(f"ingest failed: {exc}", file=sys.stderr)
        return 1

    save_state(state_path, state)
    print(f"shipped {resp.get('ingested', 0)} login event(s)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
