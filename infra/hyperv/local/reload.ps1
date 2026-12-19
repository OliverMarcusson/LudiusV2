param([int]$JobPid)
$ErrorActionPreference = 'Stop'
$build = (Resolve-Path "$PSScriptRoot/../build/local").Path
$job = Get-Process -Id $JobPid -ErrorAction Ignore
if ($JobPid -gt 0 -and $job) { $job.WaitForExit() }
$pending = "$build/deployment-pending.json"
if ((Test-Path $pending) -and !(Get-Content $pending -Raw | ConvertFrom-Json).ready) {
    throw 'Deployment has not finished. Retry provisioning first.'
}
$base = 'http://127.0.0.1:7453/api'
foreach ($attempt in 1..30) {
    Start-Sleep 1
    if (!(Invoke-RestMethod "$base/runs/control").active -and !(Invoke-RestMethod "$base/infra/job").active -and !(Invoke-RestMethod "$base/companies/job").active) {
        $owner = (Get-NetTCPConnection -LocalAddress 127.0.0.1 -LocalPort 7453 -State Listen).OwningProcess
        $console = Get-Process -Id $owner
        if ($console.Path -ne (Resolve-Path "$build/ludius-console.exe").Path) { throw 'Unexpected console' }
        $agentPath = (Resolve-Path "$build/host/agent/bin/Debug/net10.0-windows/ludius-host-agent.exe").Path
        $listener = Get-NetTCPConnection -LocalPort 7451 -State Listen -ErrorAction Ignore | Select-Object -First 1
        if ($listener) {
            $agent = Get-Process -Id $listener.OwningProcess
            if ($agent.Path -ne $agentPath) { throw 'Unexpected Hyper-V adapter' }
            $agent.Kill()
            $agent.WaitForExit()
        }
        & "$PSScriptRoot/agent.ps1" -UseExisting
        foreach ($i in 1..30) {
            Start-Sleep 1
            if (Get-NetTCPConnection -LocalPort 7451 -State Listen -ErrorAction Ignore) { break }
        }
        if (!(Get-NetTCPConnection -LocalPort 7451 -State Listen -ErrorAction Ignore)) { throw 'Adapter did not restart' }
        $console.Kill()
        $console.WaitForExit()
        & "$PSScriptRoot/console.ps1"
        foreach ($i in 1..30) {
            Start-Sleep 1
            try { if ((Invoke-RestMethod "$base/runs/control").enabled) { break } } catch { continue }
        }
        if (!(Invoke-RestMethod "$base/runs/control").enabled) { throw 'Console did not restart' }
        if (Test-Path "$build/deployment-pending.json") { Remove-Item -LiteralPath "$build/deployment-pending.json" }
        return
    }
}
throw 'Console busy. Restart it after the job finishes.'
