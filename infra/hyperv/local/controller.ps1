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
$env:LUDIUS_ROUTINE = '1'
. "$PSScriptRoot/windows-common.ps1"
$root = (Resolve-Path "$PSScriptRoot/../../..").Path
$env:LUDIUS_DATA = "$root/data"
# The company whose personas hold the logins (roster.ps1), else the base one: its personas, world and runs.
$roster = Get-LocalRoster
$env:LUDIUS_RUNS = Get-LocalRunsDir
if ($roster) {
    $env:LUDIUS_PERSONAS = "$($roster.Dir)/world/personas"
    $narrative = "$($roster.Dir)/world/runs/world/narrative.yaml"
    $env:LUDIUS_CHAT_CHANNELS_FILE = "$($roster.Dir)/chat.yaml"
} else {
    $env:LUDIUS_PERSONAS = "$build/personas"
    $narrative = "$root/runs/world/narrative.yaml"
    Remove-Item Env:LUDIUS_CHAT_CHANNELS_FILE -ErrorAction Ignore
}
New-Item -ItemType Directory -Force "$env:LUDIUS_RUNS/world",$env:LUDIUS_PERSONAS | Out-Null
if (!(Test-Path "$env:LUDIUS_RUNS/world/narrative.yaml")) {
    Copy-Item $narrative "$env:LUDIUS_RUNS/world/"
}
Get-ChildItem Env: | Where-Object Name -like 'LUDIUS_VM_*' | Remove-Item
foreach ($desktop in $LocalDesktops) {
    $login = Get-LocalDesktopUser $desktop
    if ($roster -and $login -notin $roster.Plan.personas) { throw "$($desktop.VM) still logs on as $login; run roster.ps1 -WorldDir ... -SkipServer to switch it" }
    if (!$roster -and $login -ne $desktop.VM.Replace('ludius-local-','')) { throw "$($desktop.VM) logs on as $login; run roster.ps1 -Base -SkipServer to switch it back" }
    Set-Item "Env:LUDIUS_VM_$($login.ToUpperInvariant())" $desktop.VM
    if (!$roster) { Copy-Item "$root/data/personas/$login.yaml" $env:LUDIUS_PERSONAS -Force }
}
# Model-driven runs: the key file when the shell has no key (it then wins over a stale .env value).
if (!$env:OPENROUTER_API_KEY -and (Test-Path "$root/secrets/openrouter")) {
    $env:OPENROUTER_API_KEY = (Get-Content -Raw "$root/secrets/openrouter").Trim()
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
