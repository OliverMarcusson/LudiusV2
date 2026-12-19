# Called with the validated console argv. Resolve IDs only within the configured range.
. "$PSScriptRoot/windows-common.ps1"
$lease = [IO.File]::Open($env:LUDIUS_LAB_LOCK, 'OpenOrCreate', 'Write', 'None')
try {
    $op = $args[1]
    $id = if ($args -contains '--vmid') { [int]$args[1 + $args.IndexOf('--vmid')] }
    switch ($args[0]) {
        'vm' {
            if ($op -notin 'start','stop','restart') { throw 'Unknown VM operation' }
            if ($id -eq 110) {
                $vm = Get-VM ludius-local-srv01
                if ($vm.Id.ToString() -ne (Get-Content "$LocalBuild/server/vm-id")) { throw 'Unexpected server VM' }
            } else {
                $d = Get-LocalDesktop (Get-LocalSlot $id).VM
                $vm = Get-VM -Name $d.VM
                if (@($vm | Get-VMNetworkAdapter).Count -ne 1 -or ($vm | Get-VMNetworkAdapter).SwitchName -ne $LocalSwitch) {
                    throw 'Unexpected desktop network'
                }
            }
            if ($op -ne 'start' -and $vm.State -ne 'Off') { Stop-VM -VM $vm -Confirm:$false }
            if ($op -ne 'stop' -and (Get-VM -Name $vm.Name).State -ne 'Running') {
                if ($id -ne 110) { Assert-LocalCanStart $d -MaxRunning 5 }
                Start-VM -Name $vm.Name
            }
            $state = (Get-VM -Name $vm.Name).State.ToString()
            if ($state -ne $(if ($op -eq 'stop') {'Off'} else {'Running'})) { throw "Unexpected state $state" }
            if ($id -eq 110 -and $op -ne 'stop') {
                $previousHost = $env:LUDIUS_CHAT_HOST
                foreach ($attempt in 1..60) {
                    try { $null = Invoke-LocalServerCommand (Get-LocalServerTarget) 'true'; break } catch { if ($attempt -eq 60) { throw }; Start-Sleep 2 }
                }
                . "$PSScriptRoot/controller.ps1"
                if ($previousHost -ne $env:LUDIUS_CHAT_HOST) {
                    Start-Process pwsh -WindowStyle Hidden -ArgumentList "-NoProfile -File ""$PSScriptRoot/reload.ps1"" -JobPid $PID" -RedirectStandardOutput "$LocalBuild/reload.log" -RedirectStandardError "$LocalBuild/reload.err"
                }
            }
            @{vmid=$id; state=$state} | ConvertTo-Json -Compress
        }
        'feature' {
            $feature = $args[2]
            if ($feature -notin 'chat','share','intranet' -or $op -notin 'enable','disable') { throw 'Invalid feature operation' }
            $srv = Get-LocalServerTarget
            $o = $srv.Options
            Get-Content "$PSScriptRoot/feature.py" -Raw | ssh @o $srv.Target "sudo python3 - $feature $op"
            if ($LASTEXITCODE) { throw "Failed to $op $feature" }
            @{feature=$feature; enabled=($op -eq 'enable')} | ConvertTo-Json -Compress
        }
        'desktop' {
            . "$PSScriptRoot/deploy.ps1"
            $slug = (Get-Content "$env:LUDIUS_COMPANIES/active" -Raw).Trim()
            $map = @{}
            foreach ($d in $LocalDesktops) { $map[$d.VM] = Get-LocalDesktopUser $d }
            if ($op -eq 'add') {
                $user = $args[3]
                if (!$id) { $id = 121..125 | Where-Object { $_ -notin $LocalDesktops.Slot } | Select-Object -First 1 }
                if (!$id -or $id -in $LocalDesktops.Slot) { throw 'No available desktop at that slot' }
                if ($user -in $map.Values) { throw 'Choose an unassigned staff member' }
                $map[(Get-LocalSlot $id).VM] = $user
            } elseif ($op -eq 'remove' -and $id -in $LocalDesktops.Slot) {
                $map.Remove((Get-LocalSlot $id).VM)
            } else { throw 'Unknown desktop or operation' }
            Install-ConsoleRoster $slug $map
        }
        default { throw 'Invalid local action' }
    }
} finally { $lease.Dispose() }
