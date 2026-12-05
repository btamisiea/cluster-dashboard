#!/usr/bin/env python3
"""Dell PowerConnect 8024F stack snapshot collector.

Read-only `show` commands over SSH, POSTed to /api/switch/ingest for the switch
panel. Legacy SSH options are required by this firmware.

Environment:
    SWITCH_HOST (required) — management address of the switch
    SWITCH_USER / SWITCH_PASSWORD   (or SWITCH_* from secrets.env)
    GATEWAY_URL  default http://127.0.0.1:8089
    INGEST_TOKEN must match AUDIT_INGEST_TOKEN
"""

import json
import os
import re
import sys
import urllib.request

import pexpect

SECRETS = os.path.expanduser(os.environ.get("SECRETS_FILE", "~/.config/cluster-dashboard/secrets.env"))


def env(k, d=""):
    return os.environ.get(k, d)


def load_secrets():
    v = {}
    try:
        for line in open(SECRETS):
            line = line.strip()
            if line and not line.startswith("#") and "=" in line:
                k, z = line.split("=", 1)
                v[k.strip()] = z.strip().strip('"').strip("'")
    except OSError:
        pass
    return v


def run(host, user, password):
    opts = ("-o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null "
            "-o KexAlgorithms=+diffie-hellman-group1-sha1,diffie-hellman-group14-sha1 "
            "-o HostKeyAlgorithms=+ssh-rsa -o PubkeyAuthentication=no "
            "-o PreferredAuthentications=password -o ConnectTimeout=10")
    child = pexpect.spawn(f"ssh {opts} {user}@{host}", encoding="utf-8",
                          timeout=60, maxread=300000)
    out = {}
    try:
        j = child.expect([r"[Uu]ser [Nn]ame:", r"[Pp]assword:"], timeout=15)
        if j == 0:
            child.sendline(user)
            child.expect([r"[Pp]assword:"], timeout=15)
        child.sendline(password)
        child.expect([r"[>#] *$"], timeout=25)
        if not child.after.strip().endswith("#"):
            child.sendline("enable")
            if child.expect([r"[Pp]assword:", r"# *$"], timeout=15) == 0:
                child.sendline(password)
                child.expect([r"# *$"], timeout=15)
        child.sendline("terminal length 0")
        child.expect([r"# *$"], timeout=10)
        cmd = None
        for cmd in ["show switch", "show switch stack-ports", "show vlan",
                    "show version", "show interfaces status"] + [
                        f"show interfaces port-channel {i}" for i in range(1, 9)]:
            child.sendline(cmd)
            child.expect([r"# *$", pexpect.TIMEOUT], timeout=40)
            out[cmd] = child.before
        return out
    finally:
        child.sendline("exit")
        child.close(force=True)


def parse(raw):
    snap = {"members": [], "stack_ports": [], "port_channels": [], "vlans": [],
            "ports": {}, "version": ""}

    for line in raw.get("show switch", "").splitlines():
        m = re.match(r"^(\d)\s+(Mgmt Sw|Stack Mbr)\s+(Oper Stby|Oper Master|Standby)?\s*.*\b(OK)\b", line.strip())
        if m:
            snap["members"].append({"unit": int(m.group(1)),
                                    "role": m.group(2),
                                    "status": "OK"})

    for line in raw.get("show switch stack-ports", "").splitlines():
        m = re.match(r"^(Te\d/\d/\d+)\s+(Stack)\s+(Stack)\s+(Link Up|Link Down)\s*(\d+)?", line.strip())
        if m:
            snap["stack_ports"].append({"port": m.group(1), "state": m.group(4),
                                        "speed": m.group(5) or ""})

    for key, text in raw.items():
        if not key.startswith("show interfaces port-channel"):
            continue
        m = re.search(r"^Po(\d+)\s+Active:\s*([^,]+(?:,\s*[^ ]+)*)?\s*(?:Inactive:\s*(\S+))?", text, re.M)
        if m:
            active = [p.strip() for p in (m.group(2) or "").split(",") if p.strip()]
            snap["port_channels"].append({"id": int(m.group(1)), "active": active,
                                          "inactive": [m.group(3)] if m.group(3) else []})

    for line in raw.get("show vlan", "").splitlines():
        m = re.match(r"^(\d+)\s+(\S.*?)\s+(Default|Active|Inactive)?\s+(.*)$", line.strip())
        if m and m.group(1).isdigit():
            snap["vlans"].append({"id": int(m.group(1)), "name": m.group(2).strip()[:24],
                                  "state": (m.group(3) or "").strip()})

    up = down = 0
    for line in raw.get("show interfaces status", "").splitlines():
        if re.match(r"^(Te|Gi)\d/\d/\d+\s+", line):
            if re.search(r"\bUp\b", line):
                up += 1
            elif re.search(r"\bDown\b", line):
                down += 1
    snap["ports"] = {"up": up, "down": down}

    # Version appears as a per-unit image table:
    #   unit image1  image2  current-active next-active
    #   1    5.0.1.3 5.1.17.1 image2        image2
    images = []
    for line in raw.get("show version", "").splitlines():
        m = re.match(r"^(\d)\s+([\d.]+)\s+([\d.]+)\s+(image\d)\s+(image\d)", line.strip())
        if m:
            unit, i1, i2, cur, nxt = m.groups()
            active = i1 if cur == "image1" else i2
            images.append({"unit": int(unit), "image1": i1, "image2": i2,
                           "active": active, "next": nxt})
    snap["images"] = images
    if images:
        snap["version"] = images[0]["active"]
    return snap


def main():
    sec = load_secrets()
    host = env("SWITCH_HOST")
    if not host:
        print("SWITCH_HOST is required", file=sys.stderr)
        return 1
    user = env("SWITCH_USER") or sec.get("SWITCH_USER", "")
    password = env("SWITCH_PASSWORD") or sec.get("SWITCH_PASSWORD", "")
    if not user or not password:
        print("SWITCH_USER/SWITCH_PASSWORD unavailable", file=sys.stderr)
        return 1
    gateway = env("GATEWAY_URL", "http://127.0.0.1:8089").rstrip("/")

    snap = parse(run(host, user, password))
    body = json.dumps(snap).encode()
    req = urllib.request.Request(f"{gateway}/api/switch/ingest", data=body,
                                 headers={"Content-Type": "application/json",
                                          "X-Ingest-Token": env("INGEST_TOKEN")})
    with urllib.request.urlopen(req, timeout=15) as r:
        json.loads(r.read())
    print(f"shipped: {len(snap['members'])} member(s), {len(snap['stack_ports'])} stack link(s), "
          f"{len(snap['port_channels'])} LAG(s), {len(snap['vlans'])} vlan(s), "
          f"ports up={snap['ports'].get('up')} down={snap['ports'].get('down')}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
