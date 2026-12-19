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
