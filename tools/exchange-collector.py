#!/usr/bin/env python3
"""Exchange 2019 / DAG snapshot collector.

Read-only WinRM collection from both DAG members. Exchange Management Shell
cannot be used from here: the snap-in loads but every AD-backed cmdlet fails
with "Active Directory operation failed ... supplied credential is invalid"
because WinRM cannot delegate credentials (double-hop). So this collects what
does not need EMS:

  - service states, uptime, pending-reboot flag
  - Exchange build (Setup registry values) and installed SU
  - transport queue counters (Get-Counter, local perf counters)
  - volume free space and mailbox-database EDB files (size + last write)
  - OWA response code (curl.exe, so no .NET TLS trust issues)
  - DuoOwa presence
  - top application error providers (24 h)
  - cluster/DAG node state and cluster group ownership

Environment:
    EXCH_HOSTS        comma-separated Exchange server addresses (required)
    AD_USER / AD_PASS or from secrets.env
    GATEWAY_URL       default http://127.0.0.1:8089
    INGEST_TOKEN      must match AUDIT_INGEST_TOKEN
"""

import base64
import json
import os
import sys
import time
import urllib.request

import winrm

SECRETS = os.path.expanduser(os.environ.get("SECRETS_FILE", "~/.config/cluster-dashboard/secrets.env"))

PS = r'''
$ErrorActionPreference = 'SilentlyContinue'
$svcNames = @('MSExchangeIS','MSExchangeTransport','MSExchangeFrontEndTransport',
              'MSExchangeRPC','MSExchangeServiceHost','MSExchangeMailboxAssistants',
              'MSExchangeHM','MSExchangeRepl','MSExchangeFastSearch','W3SVC')
$svc = @{}
foreach ($n in $svcNames) {
  $s = Get-Service $n
  if ($s) { $svc[$n] = [string]$s.Status } else { $svc[$n] = 'Absent' }
}

$setup = Get-Item 'HKLM:\SOFTWARE\Microsoft\ExchangeServer\v15\Setup'
$build = ''
if ($setup) {
  $build = '{0}.{1}.{2}.{3}' -f $setup.GetValue('MsiProductMajor'), $setup.GetValue('MsiProductMinor'),
                                  $setup.GetValue('MsiBuildMajor'), $setup.GetValue('MsiBuildMinor')
}
$owaVersion = ''
if ($setup) { $owaVersion = [string]$setup.GetValue('OwaVersion') }

$q = @{ active_mailbox = 0; submission = 0; poison = 0 }
try {
  $c = Get-Counter '\MSExchangeTransport Queues(_total)\Active Mailbox Delivery Queue Length',
                   '\MSExchangeTransport Queues(_total)\Submission Queue Length',
                   '\MSExchangeTransport Queues(_total)\Poison Queue Length' -ErrorAction Stop
  $samples = $c.CounterSamples
  if ($samples.Count -ge 3) {
    $q.active_mailbox = [int]$samples[0].CookedValue
    $q.submission     = [int]$samples[1].CookedValue
    $q.poison         = [int]$samples[2].CookedValue
  }
} catch { $q = $null }

$disks = @()
Get-Volume | Where-Object { $_.DriveLetter -and $_.Size -gt 0 -and $_.DriveType -eq 'Fixed' } | ForEach-Object {
  $disks += @{ name = [string]$_.DriveLetter; label = [string]$_.FileSystemLabel;
               free_gb = [math]::Round($_.SizeRemaining/1GB,1); used_gb = [math]::Round(($_.Size-$_.SizeRemaining)/1GB,1) }
}

$dbs = @()
Get-ChildItem 'F:\ExchangeDB' -Filter *.edb -Recurse -Depth 2 | ForEach-Object {
  $dbs += @{ name = $_.BaseName; path = $_.FullName;
             size_gb = [math]::Round($_.Length/1GB,2);
             last_write = $_.LastWriteTime.ToString('yyyy-MM-ddTHH:mm:ss') }
}

$owa = 0
$code = (& curl.exe -k -s -o NUL -w "%{http_code}" --max-time 10 https://localhost/owa/)
if ($code) { $owa = [int]$code }

$duo = (Get-ChildItem 'C:\Program Files\Duo Security\DuoOwa\*.dll' | Measure-Object).Count

$errors = @()
Get-WinEvent -FilterHashtable @{LogName='Application'; Level=1,2; StartTime=(Get-Date).AddHours(-24)} |
  Group-Object ProviderName | Sort-Object Count -Descending | Select-Object -First 6 | ForEach-Object {
    $errors += @{ provider = [string]$_.Name; count = [int]$_.Count }
  }

$pending = (Test-Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending') -or
           (Test-Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired')
$uptime = [math]::Round(((Get-Date) - (Get-CimInstance Win32_OperatingSystem).LastBootUpTime).TotalHours,1)

$clusSvc = (Get-Service ClusSvc).Status
$clusters = @()
$nodes = @()
$groups = @()
$clusterName = ''
try { $clusSvc = [string]$clusSvc } catch { $clusSvc = 'Absent' }
try { $clusterName = [string](Get-Cluster -ErrorAction Stop).Name } catch {}
try { Get-ClusterNode -ErrorAction Stop | ForEach-Object { $nodes += @{ name = $_.Name; state = [string]$_.State } } } catch {}
try { Get-ClusterGroup -ErrorAction Stop | ForEach-Object { $groups += @{ name = $_.Name; state = [string]$_.State; owner = [string]$_.OwnerNode } } } catch {}

@{
  name = $env:COMPUTERNAME
  build = $build
  owa_version = $owaVersion
  services = $svc
  queues = $q
  disks = $disks
  databases = $dbs
  owa = @{ status = $owa }
  duoowa = [bool]($duo -gt 0)
  errors = $errors
  pending_reboot = [bool]$pending
  uptime_h = $uptime
  cluster = @{ service = $clusSvc; name = $clusterName; nodes = $nodes; groups = $groups }
} | ConvertTo-Json -Depth 6 -Compress
'''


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


def _upload_script(session, host, text=None, tag="xc"):
    text = PS if text is None else text
    """Write the PS script to the remote host in chunks.

    pywinrm's run_ps sends one -EncodedCommand, and this script is well past
    the Windows 8191-character command-line limit ("The command line is too
    long"). Base64 chunks appended with cmd echo are safe: the alphabet is
    [A-Za-z0-9+/=].
    """
    b64 = base64.b64encode(text.encode("utf-8")).decode()
    tmp_b64 = rf"C:\Windows\Temp\cdb-{tag}.b64"
    tmp_ps1 = rf"C:\Windows\Temp\cdb-{tag}.ps1"
    session.run_cmd("cmd.exe", ["/c", f"del /q {tmp_b64} {tmp_ps1}"])
    for i in range(0, len(b64), 2500):
        r = session.run_cmd("cmd.exe", ["/c", f"echo {b64[i:i + 2500]}>>{tmp_b64}"])
        if r.status_code != 0:
            raise RuntimeError(f"{host}: chunk upload failed rc={r.status_code}")
    r = session.run_ps(
        f"$t=[IO.File]::ReadAllText('{tmp_b64}'); "
        f"[IO.File]::WriteAllText('{tmp_ps1}', "
        f"[Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($t)))"
    )
    if r.status_code != 0:
        raise RuntimeError(f"{host}: script decode failed rc={r.status_code}")
    return tmp_ps1, (tmp_b64, tmp_ps1)


PS_DBSTAT = r'''$ErrorActionPreference='Stop'
Add-PSSnapin Microsoft.Exchange.Management.PowerShell.SnapIn
Get-MailboxDatabase | Get-MailboxDatabaseCopyStatus | ForEach-Object {
  [pscustomobject]@{ name=$_.Name; status=$_.Status.ToString();
    content_index=$_.ContentIndexState.ToString(); active=$_.ActiveCopy;
    copy_queue=$_.CopyQueueLength; replay_queue=$_.ReplayQueueLength;
    activation_pref=$_.ActivationPreference }
} | ConvertTo-Json -Depth 4 | Out-File -Encoding utf8 C:\Windows\Temp\cdb-dbstat.json
'''


def collect_db_status(session, host, timeout=75):
    """Run EMS as SYSTEM via a one-shot scheduled task.

    The WinRM logon cannot delegate to AD, so the Exchange snap-in fails with
    "supplied credential is invalid" in the interactive session. A task running
    as SYSTEM uses the computer account, which is an Exchange Server, so
    Get-MailboxDatabaseCopyStatus works with no double-hop.
    """
    ps1, files = _upload_script(session, host, PS_DBSTAT, "dbstat")
    json_path = r"C:\Windows\Temp\cdb-dbstat.json"
    log_path = r"C:\Windows\Temp\cdb-dbstat.log"
    task = "CDBDbStat"
    try:
        session.run_cmd("cmd.exe", ["/c", f"del /q {json_path} {log_path}"])
        # -Command with a redirect (not -File): the -File form intermittently
        # produces no output, and the log makes failures diagnosable.
        session.run_ps(
            "$act = New-ScheduledTaskAction -Execute 'powershell.exe' "
            f"-Argument '-NoProfile -ExecutionPolicy Bypass -Command \"& {ps1} *> {log_path}\"'; "
            f"Register-ScheduledTask -TaskName '{task}' -Action $act -User 'SYSTEM' "
            "-RunLevel Highest -Force | Out-Null; "
            f"Start-ScheduledTask -TaskName '{task}'"
        )
        deadline = time.time() + timeout
        while time.time() < deadline:
            r = session.run_ps(
                f"if ((Test-Path '{json_path}') -and ((Get-Item '{json_path}').Length -gt 2)) "
                f"{{ Get-Content -Raw '{json_path}' }}")
            out = r.std_out.decode(errors="replace").strip()
            if out.startswith("[") or out.startswith("{"):
                data = json.loads(out)
                return data if isinstance(data, list) else [data]
            time.sleep(5)
        r = session.run_ps(
            f"if (Test-Path '{log_path}') {{ Get-Content -Raw '{log_path}' }} else {{ 'no log' }}")
        print(f"{host}: db-status task produced nothing: "
              f"{r.std_out.decode(errors='replace').strip()[:300]}", file=sys.stderr)
        return None
    finally:
        session.run_ps(f"Unregister-ScheduledTask -TaskName '{task}' -Confirm:$false -ErrorAction SilentlyContinue")
        session.run_cmd("cmd.exe", ["/c", f"del /q {files[0]} {files[1]}"])
        session.run_cmd("cmd.exe", ["/c", f"del /q {json_path}"])


def collect(host, user, password):
    s = winrm.Session(f"http://{host}:5985/wsman", auth=(user, password),
                      transport="ntlm", read_timeout_sec=90, operation_timeout_sec=85)
    ps1, temp = _upload_script(s, host)
    try:
        r = s.run_cmd("powershell.exe",
                      ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", ps1])
    finally:
        s.run_cmd("cmd.exe", ["/c", f"del /q {temp[0]} {temp[1]}"])
    out = r.std_out.decode(errors="replace").strip()
    if not out:
        err = r.std_err.decode(errors="replace").strip()
        raise RuntimeError(f"{host}: empty output (rc={r.status_code}) {err[:300]}")
    snap = json.loads(out)
    snap["ip"] = host
    return snap


def main():
    sec = load_secrets()
    user = env("AD_USER") or sec.get("AD_USER", "")
    password = env("AD_PASS") or sec.get("AD_PASS", "")
    if not user or not password:
        print("AD_USER/AD_PASS unavailable", file=sys.stderr)
        return 1
    hosts = [h.strip() for h in env("EXCH_HOSTS", "").split(",") if h.strip()]
    if not hosts:
        print("EXCH_HOSTS is required", file=sys.stderr)
        return 1
    gateway = env("GATEWAY_URL", "http://127.0.0.1:8089").rstrip("/")

    servers, failures = [], []
    for host in hosts:
        try:
            servers.append(collect(host, user, password))
        except Exception as e:  # noqa: BLE001
            failures.append({"host": host, "error": str(e)})

    if not servers:
        print(f"no Exchange server answered: {failures}", file=sys.stderr)
        return 1

    copies, copies_from = None, ""
    for srv in servers:
        try:
            sess = winrm.Session(f"http://{srv['ip']}:5985/wsman", auth=(user, password),
                                 transport="ntlm", read_timeout_sec=90, operation_timeout_sec=85)
            copies = collect_db_status(sess, srv["ip"])
            if copies:
                copies_from = srv["name"]
                break
        except Exception:  # noqa: BLE001
            copies = None

    dag = {}
    first = servers[0].get("cluster") or {}
    if first.get("nodes"):
        dag = {"name": first.get("name", ""), "service": first.get("service", ""),
               "nodes": first.get("nodes", []), "groups": first.get("groups", [])}
    body = json.dumps({"servers": servers, "dag": dag, "copies": copies or [],
                       "copies_from": copies_from, "failures": failures}).encode()
    req = urllib.request.Request(f"{gateway}/api/exchange/ingest", data=body,
                                 headers={"Content-Type": "application/json",
                                          "X-Ingest-Token": env("INGEST_TOKEN", "")})
    with urllib.request.urlopen(req, timeout=15) as r:
        json.loads(r.read())
    print(f"shipped {len(servers)} server(s), {len(copies or [])} database copy(ies) from {copies_from or 'n/a'}; " +
          ", ".join(f"{s['name']} svc-ok={sum(1 for v in s['services'].values() if v == 'Running')}"
                    for s in servers) +
          (f"; failures={failures}" if failures else ""))
    return 0


if __name__ == "__main__":
    sys.exit(main())
