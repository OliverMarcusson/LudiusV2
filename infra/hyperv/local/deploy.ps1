# Reuse the sealed lab provisioner with a fresh bundle, retaining earlier worlds and run evidence.
function Install-ConsoleRoster([string]$Slug, [hashtable]$Map, [switch]$PlanOnly) {
    if ($Slug -cnotmatch '^[a-z][a-z0-9-]{1,23}$' -or $Slug -eq 'base') { throw 'Use a generated company with a 2-24 character lab ID' }
    $target = "$LocalBuild/rosters/$Slug"
    $company = "$env:LUDIUS_COMPANIES/$Slug"
    $desks = @(121..125 | ForEach-Object { Get-LocalSlot $_ } | Where-Object { $Map.ContainsKey($_.VM) })
    if (!$desks.Count -or $desks.Count -ne $Map.Count) { throw 'The local range needs at least one configured desktop' }
    $stage = "$LocalBuild/deployments/$([guid]::NewGuid().ToString('N'))"
    $world = "$stage/input"
    New-Item -ItemType Directory -Force "$world/runs/world","$world/personas" | Out-Null
    Copy-Item "$company/narrative.yaml" "$world/runs/world/"
    if (Test-Path "$target/chat.yaml") { Copy-Item "$target/chat.yaml" "$world/" }
    foreach ($user in $Map.Values) {
        if ($user -cnotmatch '^[a-z][a-z0-9._-]{0,19}$') { throw 'Invalid desktop user' }
        Copy-Item -LiteralPath "$company/staff/$user.yaml" -Destination "$world/personas/"
    }
    $params = @{WorldDir=$world; Id=$Slug; Map=$Map; Machines=$desks.VM; BundleRoot=$stage; ServerOnly=$true}
    & "$PSScriptRoot/roster.ps1" @params -PlanOnly
    $bundle = "$stage/$Slug"
    $slots = @($desks.Slot)
    ConvertTo-Json -InputObject $slots | Set-Content "$stage/slots.json"
    if ($PlanOnly) { return }
    if (Get-ChildItem "$env:LUDIUS_RUNS/locks" -Filter '*.day.json' -ErrorAction Ignore) { throw 'A desktop is still reserved' }
    $srv = Get-LocalServerTarget
    Invoke-LocalServerCommand $srv 'systemctl is-active --quiet mattermost && ! sudo grep -q "# ludius-console" /etc/samba/smb.conf'
    foreach ($d in $desks) {
        $vm = Get-VM -Name $d.VM -ErrorAction Ignore
        if (!$vm) {
            if (!(Test-Path $LocalIso) -or !(Test-Path "$LocalBuild/apps.iso")) { throw 'Missing Windows or Office installation media' }
            if ((Get-HostFreeMemory) -lt 4GB -or (Get-PSDrive (Get-Item $LocalBuild).PSDrive.Name).Free -lt 64GB) { throw 'Need 4 GB available memory and 64 GB free disk' }
        } elseif (($vm | Get-VMNetworkAdapter).SwitchName -ne $LocalSwitch -or @($vm | Get-VMNetworkAdapter).Count -ne 1) {
            throw "Unexpected network for $($d.VM)"
        }
    }
    $pending = "$LocalBuild/deployment-pending.json"
    @{stage=$stage; slug=$Slug; map=$Map} | ConvertTo-Json | Set-Content $pending
    & "$PSScriptRoot/roster.ps1" @params
    foreach ($old in $LocalDesktops) {
        if ($old.VM -notin $desks.VM -and (Get-VM $old.VM).State -ne 'Off') {
            Checkpoint-VM $old.VM -SnapshotName "park-$(Get-Date -Format yyyyMMddHHmmss)"
            Stop-VM -Name $old.VM -Confirm:$false
        }
    }
    $env:LUDIUS_STAGED_SLOTS = "$stage/slots.json"
    foreach ($d in $desks) {
        $user = $Map[$d.VM]
        $dir = Get-LocalDesktopDir $d
        $name = $d.VM
        if (!(Get-VM -Name $name -ErrorAction Ignore)) {
            & "$PSScriptRoot/windows-new.ps1" -Name $name -MaxRunning 5
        }
        if (!(Test-Path "$dir/configured")) {
            & "$PSScriptRoot/windows-configure.ps1" -Name $name -After Running -MaxRunning 5
        }
        if ((Get-VM $name).State -ne 'Running') {
            Assert-LocalCanStart $d -MaxRunning 5
            Start-VM -Name $name
        }
        if (!(Get-VMSnapshot -VMName $name -Name domain-office -ErrorAction Ignore)) {
            Set-Content "$dir/user" $user -Encoding ascii
            & "$PSScriptRoot/apps.ps1" -Name $name
            & "$PSScriptRoot/join.ps1" -Name $name
            Start-Sleep 12
            & "$PSScriptRoot/finish.ps1" -Name $name
        } elseif ((Get-LocalDesktopUser $d) -ne $user) {
            & "$PSScriptRoot/profile.ps1" -Name $name -User $user -Label "roster-$Slug" -MaxRunning 5
        }
        Wait-LocalSession $d "CORP\$user"
    }
    Remove-Item Env:LUDIUS_STAGED_SLOTS
    New-Item -ItemType Directory -Force "$target/runs/world" | Out-Null
    if (Test-Path "$target/world") { Move-Item -LiteralPath "$target/world" -Destination "$stage/previous-world" }
    if (Test-Path "$target/runs/world/narrative.yaml") { Copy-Item "$target/runs/world/narrative.yaml" "$stage/previous-narrative.yaml" }
    Copy-Item "$bundle/world" $target -Recurse
    Copy-Item "$bundle/roster.json","$bundle/chat.yaml" $target -Force
    Copy-Item "$world/runs/world/narrative.yaml" "$target/runs/world/" -Force
    Copy-Item "$stage/slots.json" "$LocalBuild/desktop-slots.json" -Force
    @{id=$Slug} | ConvertTo-Json | Set-Content "$LocalBuild/roster-active.json"
    New-Item "$company/.console-catalogue" -ItemType File -Force | Out-Null
    Set-Content "$env:LUDIUS_COMPANIES/active" $Slug -NoNewline
    @{stage=$stage; slug=$Slug; map=$Map; ready=$true} | ConvertTo-Json | Set-Content $pending
    "Provisioned $Slug. New Outlook profiles need first sign-in. Refreshing console."
    @{slug=$Slug; users=@($Map.Values); activated=$true} | ConvertTo-Json -Compress
    Start-Process pwsh -WindowStyle Hidden -ArgumentList "-NoProfile -File ""$PSScriptRoot/reload.ps1"" -JobPid $PID" -RedirectStandardOutput "$stage/reload.log" -RedirectStandardError "$stage/reload.err"
}
