# Run in a shell configured by the local controller, with a dedicated loopback Temporal server.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Date,
    [string]$Exe = 'target/debug/ludius.exe',
    [int]$TemporalPort = 17233,
    [switch]$ReportOnly
)
$ErrorActionPreference = 'Stop'
$Exe = (Resolve-Path $Exe).Path
$null = [datetime]::ParseExact($Date, 'yyyy-MM-dd', [cultureinfo]::InvariantCulture)
$runsDir = (Resolve-Path $env:LUDIUS_RUNS).Path
$users = @(Get-ChildItem $env:LUDIUS_PERSONAS -Filter '*.yaml' -File | Sort-Object Name | ForEach-Object BaseName)
if ($users.Count -ne 3 -or ($users | Where-Object { $_ -cnotmatch '^[a-z][a-z0-9]{1,9}$' })) { throw 'Expected three local persona profiles' }
$outDir = "$runsDir/benchmark/$Date"
$temporal = "127.0.0.1:$TemporalPort"
$logs = @($users | ForEach-Object { "$runsDir/days/$Date-$_.jsonl" })
$env:LUDIUS_USAGE_LOG = "$outDir/usage.jsonl"
$env:LUDIUS_NO_ESCALATE = '1'
$env:LUDIUS_CAP_PERSONA_DECISION = '180'
$env:LUDIUS_CAP_PERSONA_LLM = '18'
$env:LUDIUS_CAP_DECISION = '1200'
$env:LUDIUS_CAP_LLM = '120'

function Get-LocalCounts {
    $counter = "$runsDir/openrouter-calls.json"
    if (Test-Path $counter) { return Get-Content $counter -Raw | ConvertFrom-Json }
    return @{ decision=0; llm=0 }
}

if (!$ReportOnly) {
    $lease = [IO.File]::Open("$PSScriptRoot/build/local/controller.lock", 'OpenOrCreate', 'Write', 'None')
    try {
    if (Test-Path "$PSScriptRoot/build/local/deployment-pending.json") { throw 'Finish local provisioning before benchmarking' }
    if (!$env:OPENROUTER_API_KEY) { throw 'Set OPENROUTER_API_KEY in this process' }
    if ($env:LUDIUS_AGENT -ne 'http://127.0.0.1:7451') { throw 'Local adapter required' }
    if (Test-Path $outDir) { throw 'This date already has a benchmark. Use -ReportOnly or choose another date.' }
    if ($logs | Where-Object { Test-Path $_ }) { throw 'Refusing to append to previous evidence' }
    $machines = @{}
    . "$PSScriptRoot/local/windows-common.ps1"
    foreach ($u in $users) {
        $vm = [Environment]::GetEnvironmentVariable("LUDIUS_VM_$($u.ToUpperInvariant())")
        if (!$vm -or $vm -notlike 'ludius-local-*' -or $vm -in $machines.Values -or (Get-VM $vm).State -ne 'Running') { throw "Invalid desktop mapping for $u" }
        $machines[$u] = $vm
        $owners = @(Invoke-Command -VMName $vm -Credential (Get-LocalDirectCredential) {
            Get-Process explorer,uiprobe -IncludeUserName -ErrorAction Stop |
                ForEach-Object { $_.UserName -replace '@corp\.ludius\.test$', '' } | Sort-Object -Unique
        })
        if ($owners.Count -ne 1 -or $owners[0] -ne "CORP\$u") { throw "Session mismatch on $vm" }
        & $Exe --vm $vm observe --limit 0 | Out-Null
        if ($LASTEXITCODE) { throw "Observer failed for $u" }
        foreach ($service in 'mail','chat') {
            & $Exe $service check $u
            if ($LASTEXITCODE) { throw "$service check failed for $u" }
        }
    }
    if (!(Get-NetTCPConnection -LocalPort $TemporalPort -State Listen -ErrorAction Ignore)) { throw 'Start the dedicated Temporal server first' }
    New-Item $outDir -ItemType Directory | Out-Null
    Get-LocalCounts | ConvertTo-Json | Set-Content "$outDir/before.json"
    & $Exe plan day --date $Date | Tee-Object "$outDir/planning.log"
    if ($LASTEXITCODE) { throw 'Day planning failed' }
    $savedPersona = $env:LUDIUS_PERSONA
    $workers = @{}
    $clients = @{}
    try {
        foreach ($u in $users) {
            $env:LUDIUS_PERSONA = $u
            $workers[$u] = Start-Process $Exe -WindowStyle Hidden -PassThru -ArgumentList @('--vm',$machines[$u],'worker','--persona',$u,'--temporal',$temporal) -RedirectStandardOutput "$outDir/$u.worker.log" -RedirectStandardError "$outDir/$u.worker.err"
        }
        Start-Sleep 3
        if ($workers.Values | Where-Object HasExited) { throw "Worker startup failed. See $outDir" }
        foreach ($u in $users) {
            $env:LUDIUS_PERSONA = $u
            $clients[$u] = Start-Process $Exe -WindowStyle Hidden -PassThru -ArgumentList "day `"$runsDir/plans/$Date-$u.yaml`" --clock compressed --temporal $temporal" -RedirectStandardOutput "$outDir/$u.day.log" -RedirectStandardError "$outDir/$u.day.err"
        }
        $deadline = (Get-Date).AddMinutes(45)
        while ($clients.Values | Where-Object { !$_.HasExited }) {
            if ((Get-Date) -gt $deadline -or ($workers.Values | Where-Object HasExited)) { throw "Day interrupted. Inspect workflows on $temporal before resuming." }
            Start-Sleep 5
        }
    } finally {
        $env:LUDIUS_PERSONA = $savedPersona
        foreach ($process in @($workers.Values) + @($clients.Values)) {
            if (!$process.HasExited) { $process.Kill() }
        }
        Get-LocalCounts | ConvertTo-Json | Set-Content "$outDir/after.json"
    }
    } finally { $lease.Dispose() }
}

$before = Get-Content "$outDir/before.json" -Raw | ConvertFrom-Json
$after = Get-Content "$outDir/after.json" -Raw | ConvertFrom-Json
$usage = @(if (Test-Path "$outDir/usage.jsonl") { Get-Content "$outDir/usage.jsonl" | ConvertFrom-Json })
$priced = @($usage | Where-Object { $null -ne $_.cost_usd })
$summary = [ordered]@{
    date = $Date
    decision_requests = $after.decision - $before.decision
    llm_requests = $after.llm - $before.llm
    responses = $usage.Count
    priced_responses = $priced.Count
    reported_usd = if ($priced.Count) { [Math]::Round(($priced | Measure-Object cost_usd -Sum).Sum, 9) } else { $null }
    unpriced_responses = $usage.Count - $priced.Count
}
foreach ($log in $logs) {
    if (!(Test-Path $log) -or !(Get-Content $log | ConvertFrom-Json -AsHashtable | Where-Object { $_.event -eq 'day_end' })) { throw "No completed day in $log" }
}
$events = @(Get-Content -LiteralPath $logs | ConvertFrom-Json -AsHashtable)
$revisions = @($events | Where-Object event -eq agenda_revision)
$summary.revisions = $revisions.Count
$summary.changes = @($revisions | ForEach-Object { $_.changes } | Where-Object { $_ }).Count
$summary.requests_without_usage = $summary.decision_requests + $summary.llm_requests - $usage.Count
# Step costs are a subset of provider usage. Never add them to the reported total.
$costs = @($events | Where-Object { $_.event -eq 'step' -and $null -ne $_.decision.cost } | ForEach-Object { $_.decision.cost })
$summary.priced_steps = $costs.Count
$summary.step_usd = if ($costs.Count) { [Math]::Round(($costs | Measure-Object -Sum).Sum, 9) } else { $null }
$metrics = & $Exe metrics @logs
if ($LASTEXITCODE) { throw 'Metrics failed' }
$metrics | Set-Content "$outDir/metrics.json"
$summary.performance = ($metrics | ConvertFrom-Json -AsHashtable).performance
$summary | ConvertTo-Json -Depth 10 | Tee-Object "$outDir/summary.json"
