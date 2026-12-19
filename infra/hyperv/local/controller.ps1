# Dot-source in the controller shell. Only the local SSH tunnel can reach EWS.
$ErrorActionPreference = 'Stop'
$build = (Resolve-Path "$PSScriptRoot/../build/local").Path
$server = "$build/server"
$env:LUDIUS_CHAT_HOST = (Get-VMNetworkAdapter -VMName ludius-local-srv01 | Where-Object SwitchName -eq 'Default Switch').IPAddresses | Where-Object { $_ -match '^\d+\.' } | Select-Object -First 1
if (!$env:LUDIUS_CHAT_HOST) { throw 'No local management address' }
$env:LUDIUS_CHAT_KEY = "$server/id_ed25519"
$env:LUDIUS_CHAT_KNOWN_HOSTS = "$server/known_hosts"
$env:LUDIUS_CHAT_URL = 'chat.corp.ludius.test'
$env:LUDIUS_CHAT_CA = "$server/chat/ca.crt"
$env:LUDIUS_MAIL_DOMAIN = 'corp.ludius.test'
$env:LUDIUS_RANGE_DOMAIN = $env:LUDIUS_MAIL_DOMAIN
$env:LUDIUS_MAIL_BACKEND = 'exchange'
$env:LUDIUS_EWS_AUTH = 'persona'
$env:LUDIUS_EWS_URL = "https://mail.$($env:LUDIUS_MAIL_DOMAIN):17443/EWS/Exchange.asmx"
$env:LUDIUS_EWS_ADDR = '127.0.0.1'
$env:LUDIUS_EWS_CA = "$server/range-ca.crt"
$env:LUDIUS_PERSONA_PASSWORD_SUFFIX_FILE = "$server/suffix"
$env:LUDIUS_RUNS = "$build/runs"
$env:LUDIUS_ROUTINE = '1'
. "$PSScriptRoot/windows-common.ps1"
$root = (Resolve-Path "$PSScriptRoot/../../..").Path
$env:LUDIUS_DATA = "$root/data"
$env:LUDIUS_PERSONAS = "$build/personas"
New-Item -ItemType Directory -Force "$build/runs/world",$env:LUDIUS_PERSONAS | Out-Null
if (!(Test-Path "$build/runs/world/narrative.yaml")) {
    Copy-Item "$root/runs/world/narrative.yaml" "$build/runs/world/"
}
foreach ($desktop in $LocalDesktops) {
    $login = $desktop.VM.Replace('ludius-local-','')
    Set-Item "Env:LUDIUS_VM_$($login.ToUpperInvariant())" $desktop.VM
    Copy-Item "$root/data/personas/$login.yaml" $env:LUDIUS_PERSONAS -Force
}
$env:LUDIUS_VM = $LocalDesktops[0].VM
$env:LUDIUS_AGENT = 'http://127.0.0.1:7451'
$line = Get-Content "$build/secrets.yml" | Where-Object { $_ -match '^vault_user_password_suffix:' }
($line.Split(':',2)[1].Trim().Trim("'")) | Set-Content -NoNewline -Encoding ascii $env:LUDIUS_PERSONA_PASSWORD_SUFFIX_FILE
if (!(Get-NetTCPConnection -LocalAddress 127.0.0.1 -LocalPort 17443 -State Listen -ErrorAction Ignore)) {
    $p = Start-Process ssh -ArgumentList "-N -o BatchMode=yes -o ExitOnForwardFailure=yes -o ServerAliveInterval=30 -o StrictHostKeyChecking=yes -o UserKnownHostsFile=`"$server/known_hosts`" -i `"$server/id_ed25519`" -L 127.0.0.1:17443:10.77.0.11:443 ludius@$env:LUDIUS_CHAT_HOST" -WindowStyle Hidden -PassThru -RedirectStandardError "$server/tunnel.err"
    Start-Sleep 2
    if ($p.HasExited) { throw "EWS tunnel failed. See $server/tunnel.err" }
}
$env:LUDIUS_SCENARIO = "none"
$env:LUDIUS_SHARE_HOST = 'srv01'
$env:LUDIUS_SRV_HOST = '10.77.0.11'
$env:LUDIUS_SHARE_SSH = '1'
$env:LUDIUS_EWS_USER = 'ludiussvc@corp.ludius.test'
$env:LUDIUS_EWS_PASSWORD_FILE = "$server/reader"
$reader = Get-Content "$build/secrets.yml" | Where-Object { $_ -match '^vault_ews_password:' }
($reader.Split(':',2)[1].Trim().Trim("'")) | Set-Content -NoNewline -Encoding ascii $env:LUDIUS_EWS_PASSWORD_FILE
