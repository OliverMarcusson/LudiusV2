# Shared config and helpers for the local Hyper-V test range Windows desktops.
# Dot-source it: . (Join-Path $PSScriptRoot 'windows-common.ps1')
# Everything generated (VM files, answer media, the admin credential) lives in the
# gitignored infra/hyperv/build/local. Nothing here touches .env, existing VMs or switches.
$ErrorActionPreference = 'Stop'

$LocalBuild = Join-Path (Resolve-Path (Join-Path $PSScriptRoot '..')) 'build\local'
$LocalVmRoot = Join-Path $LocalBuild 'vms'
$LocalAdminXml = Join-Path $LocalBuild 'windows-admin.xml'
$LocalAdminUser = 'rangeadmin'
$LocalSwitch = 'ludius-range'
$LocalIso = Join-Path $env:USERPROFILE 'Downloads\win10.iso'
$LocalImageName = 'Windows 10 Pro'
$LocalPrefix = 24
$LocalDns = '10.77.0.11'
$LocalDomain = 'corp.ludius.test'
$LocalServerReserve = 4GB

$LocalDesktops = @(
    [pscustomobject]@{ VM = 'ludius-local-aberg';   Computer = 'WS-ABERG01';   Address = '10.77.0.21'; Mac = '00155D4C5521' }
    [pscustomobject]@{ VM = 'ludius-local-dkoster'; Computer = 'WS-DKOSTER01'; Address = '10.77.0.22'; Mac = '00155D4C5522' }
    [pscustomobject]@{ VM = 'ludius-local-eyilmaz'; Computer = 'WS-EYILMAZ01'; Address = '10.77.0.23'; Mac = '00155D4C5523' }
)

foreach ($i in 0..2) { $LocalDesktops[$i] | Add-Member Slot (121 + $i) }
# Slots are stable even when another desktop is parked. Extra slots have fixed private addresses.
function Get-LocalSlot([int]$Slot) {
    if ($Slot -in 121..123) { return $script:BaseDesktops[$Slot-121] }
    if ($Slot -notin 124..125) { throw "Invalid local desktop slot $Slot" }
    [pscustomobject]@{Slot=$Slot; VM="ludius-local-desk$Slot"; Computer="WS-DESK$Slot"
        Address="10.77.0.$($Slot-100)"; Mac="00155D4C55$($Slot-100)"}
}
$script:BaseDesktops = $LocalDesktops
$slotFile = "$LocalBuild/desktop-slots.json"
if ($env:LUDIUS_STAGED_SLOTS) { $slotFile = $env:LUDIUS_STAGED_SLOTS }
if (Test-Path $slotFile) {
    $LocalDesktops = @(foreach ($slot in (Get-Content $slotFile -Raw | ConvertFrom-Json)) { Get-LocalSlot $slot })
}

function Get-LocalDesktop([string]$Name) {
    $d = $LocalDesktops | Where-Object { $_.VM -eq $Name -or $_.Computer -eq $Name }
    if (-not $d) { throw "unknown local desktop '$Name' (known: $($LocalDesktops.VM -join ', '))" }
    $d
}

function Get-LocalDesktopDir([pscustomobject]$Desktop) { Join-Path $LocalBuild $Desktop.VM }

# One rangeadmin password shared by the three desktops, stored DPAPI-protected (current user,
# this machine) with Export-Clixml so the parent can Import-Clixml it for PowerShell Direct.
function Get-LocalAdminCredential([switch]$Create) {
    if (Test-Path -LiteralPath $LocalAdminXml) { return Import-Clixml -LiteralPath $LocalAdminXml }
    if (-not $Create) { throw "no admin credential at $LocalAdminXml (run windows-new.ps1 first)" }
    $chars = [char[]]'abcdefghijkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789'
    $plain = 'Lr7-' + -join (1..20 | ForEach-Object { $chars[[Security.Cryptography.RandomNumberGenerator]::GetInt32($chars.Length)] })
    $cred = [pscredential]::new($LocalAdminUser, (ConvertTo-SecureString $plain -AsPlainText -Force))
    New-Item -ItemType Directory -Force $LocalBuild | Out-Null
    $cred | Export-Clixml -LiteralPath $LocalAdminXml
    $cred
}

# Credential for PowerShell Direct (the guest resolves the bare name as a local account).
function Get-LocalDirectCredential {
    $c = Get-LocalAdminCredential
    [pscredential]::new(".\$($c.UserName)", $c.Password)
}

function Get-HostFreeMemory { (Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory * 1KB }

# Refuse to start a desktop unless the host keeps the server reserve even if this VM grows
# to its dynamic-memory maximum, and cap how many local desktops run at once.
function Assert-LocalCanStart([pscustomobject]$Desktop, [int]$MaxRunning = 1) {
    $vm = Get-VM -Name $Desktop.VM
    $others = @(Get-VM -Name ($LocalDesktops.VM) -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -ne $Desktop.VM -and $_.State -notin 'Off', 'Saved' })
    if ($others.Count -ge $MaxRunning) { throw "staging cap ($MaxRunning): $($others.Name -join ', ') running; stop or save it before starting $($Desktop.VM)" }
    $server = Get-VM -Name ludius-local-srv01 -ErrorAction SilentlyContinue
    $reserve = [Math]::Max([long]0, [long]($LocalServerReserve - $server.MemoryAssigned))
    $need = $vm.MemoryMaximum + $reserve
    $free = Get-HostFreeMemory
    if ($free -lt $need) { throw ("host has {0:N1} GB free; {1} needs {2:N1} GB (its max plus the {3:N0} GB server reserve)" -f ($free / 1GB), $Desktop.VM, ($need / 1GB), ($reserve / 1GB)) }
}

function Wait-LocalDirect([pscustomobject]$Desktop, [int]$Minutes = 75) {
    $cred = Get-LocalDirectCredential
    $until = (Get-Date).AddMinutes($Minutes)
    while ($true) {
        $ok = Invoke-Command -VMName $Desktop.VM -Credential $cred -ErrorAction SilentlyContinue { $env:COMPUTERNAME }
        if ($ok) { return $ok }
        if ((Get-Date) -gt $until) { throw "$($Desktop.VM): no PowerShell Direct session after $Minutes min" }
        # Setup reboots the guest several times; only a VM that stays off/saved is fatal.
        $state = (Get-VM -Name $Desktop.VM).State
        if ($state -in 'Off', 'Saved', 'Paused') {
            Start-Sleep 20
            $state = (Get-VM -Name $Desktop.VM).State
            if ($state -in 'Off', 'Saved', 'Paused') { throw "$($Desktop.VM) is $state" }
        }
        Start-Sleep 30
    }
}

function Start-LocalInstall($d) {
    Start-VM -Name $d.VM
    # Gen2 DVD boot waits for "press any key"; tap Enter for a few seconds.
    $cs = Get-CimInstance -Namespace root\virtualization\v2 -ClassName Msvm_ComputerSystem -Filter "ElementName='$($d.VM)'"
    $kbd = Get-CimAssociatedInstance $cs -ResultClassName Msvm_Keyboard
    foreach ($i in 1..20) { Invoke-CimMethod -InputObject $kbd -MethodName TypeKey -Arguments @{ keyCode = [uint32]0x0D } -ErrorAction SilentlyContinue | Out-Null; Start-Sleep -Milliseconds 500 }
}

# ---- Rosters (roster.ps1): a generated company added beside the base one, its personas on these desktops ----

# The domain account a desktop logs on as: the last profile.ps1 switch, else the base persona named by the VM.
function Get-LocalDesktopUser([pscustomobject]$Desktop) {
    $file = Join-Path (Get-LocalDesktopDir $Desktop) 'user'
    if (Test-Path -LiteralPath $file) { return (Get-Content -LiteralPath $file -Raw).Trim() }
    $Desktop.VM.Replace('ludius-local-', '')
}

# The active roster ($null for the base company): its id, bundle folder and roster.json.
function Get-LocalRoster {
    $file = Join-Path $LocalBuild 'roster-active.json'
    if (-not (Test-Path -LiteralPath $file)) { return $null }
    $id = (Get-Content -LiteralPath $file -Raw | ConvertFrom-Json).id
    if ($id -eq 'base') { return $null }
    if ($id -notmatch '^[a-z][a-z0-9-]{1,23}$') { throw "bad roster id '$id' in $file" }
    $dir = Join-Path $LocalBuild "rosters\$id"
    [pscustomobject]@{ Id = $id; Dir = $dir; Plan = Get-Content -LiteralPath "$dir\roster.json" -Raw -Encoding utf8 | ConvertFrom-Json }
}

# The runs directory of the active company: each roster keeps its own world state.
function Get-LocalRunsDir {
    $r = Get-LocalRoster
    if ($r) { Join-Path $r.Dir 'runs' } else { Join-Path $LocalBuild 'runs' }
}

# Generated secrets (build/local/secrets.yml) as a table without the vault_ prefix.
function Get-LocalSecrets {
    $values = @{}
    foreach ($line in Get-Content (Join-Path $LocalBuild 'secrets.yml')) {
        if ($line -match '^vault_(\w+): (.+)$') { $values[$Matches[1]] = $Matches[2].Trim("'") }
    }
    if (-not $values.dc_admin_password -or -not $values.user_password_suffix) { throw 'Missing domain credentials' }
    $values
}

# The domain role's pre-join settings (range CA trust, machine password kept, persona autologon) as a script block.
function Get-LocalDomainSettings {
    $yaml = Get-Content (Join-Path $PSScriptRoot '../../ansible/roles/domain/tasks/main.yml') -Raw
    $block = ($yaml -split 'script: \|\r?\n', 2)[1] -split '(?m)^    parameters:', 2
    [scriptblock]::Create(($block[0] -replace '(?m)^      ', '' -replace '(?m)^\s*\$Ansible\.\w+ = .*', ''))
}

# Wait until the desktop is in the domain with ACCOUNT's (CORP\user) explorer running.
function Wait-LocalSession([pscustomobject]$Desktop, [string]$Account, [int]$Minutes = 12) {
    $cred = Get-LocalDirectCredential
    $until = (Get-Date).AddMinutes($Minutes)
    while ($true) {
        $ready = Invoke-Command -VMName $Desktop.VM -Credential $cred -ErrorAction SilentlyContinue {
            param($who, $domain)
            (Get-CimInstance Win32_ComputerSystem).Domain -eq $domain -and
                [bool](Get-Process explorer -IncludeUserName -ErrorAction SilentlyContinue | Where-Object UserName -eq $who)
        } -ArgumentList $Account, $LocalDomain
        if ($ready) { return }
        if ((Get-Date) -gt $until) { throw "No interactive domain session for $Account on $($Desktop.VM)" }
        Start-Sleep 12
    }
}

# SSH to the server's management address with the lab key; throws on a failed command.
function Get-LocalServerTarget {
    $server = Join-Path $LocalBuild 'server'
    $vm = Get-VM ludius-local-srv01
    if ($vm.Id.ToString() -ne (Get-Content "$server/vm-id")) { throw 'Unexpected server VM' }
    $ip = ($vm | Get-VMNetworkAdapter | Where-Object SwitchName -eq 'Default Switch').IPAddresses | Where-Object { $_ -match '^\d+\.' } | Select-Object -First 1
    if (-not $ip) { throw 'No management address on the server (is it running?)' }
    # DHCP can move a VM without changing its host key. Bind the new address
    # only after SSH has authenticated it against the original lab pin.
    $pins = "$server/known_hosts"
    $entries = @(Get-Content -LiteralPath $pins | Where-Object { $_ -match '^\d+\.\d+\.\d+\.\d+ ssh-ed25519 ' })
    if (!$entries.Count) { throw 'No pinned server key. Check lab provisioning.' }
    if (!($entries | Where-Object { $_.StartsWith("$ip ") })) {
        $original, $key = $entries[0].Split(' ', 2)
        ssh -o "HostKeyAlias=$original" -o "UserKnownHostsFile=$pins" -o StrictHostKeyChecking=yes -o BatchMode=yes -o ConnectTimeout=8 -i "$server/id_ed25519" "ludius@$ip" true
        if ($LASTEXITCODE) { throw 'Management address changed and SSH could not verify the original server key.' }
        Add-Content -LiteralPath $pins -Encoding ascii -Value "$ip $key"
    }
    [pscustomobject]@{
        Target  = "ludius@$ip"
        Options = @('-i', "$server/id_ed25519", '-o', "UserKnownHostsFile=$server/known_hosts", '-o', 'StrictHostKeyChecking=yes', '-o', 'BatchMode=yes')
    }
}

function Invoke-LocalServerCommand([pscustomobject]$Server, [string]$Command) {
    $o = $Server.Options
    ssh @o $Server.Target $Command
    if ($LASTEXITCODE) { throw "Local server command failed ($LASTEXITCODE)" }
}
