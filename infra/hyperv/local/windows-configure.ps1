# Finish and verify one local desktop over PowerShell Direct after windows-new.ps1:
# waits for the install, ejects media, sets static range networking (no gateway), removes
# plaintext answer files, verifies, then shuts down cleanly (or saves / leaves it running).
#   .\windows-configure.ps1 -Name ludius-local-aberg [-After Off|Saved|Running] [-WaitMinutes 75]
param(
    [Parameter(Mandatory)][string]$Name,
    [ValidateSet('Off', 'Saved', 'Running')][string]$After = 'Off',
    [int]$WaitMinutes = 75,
    [int]$MaxRunning = 1
)
. (Join-Path $PSScriptRoot 'windows-common.ps1')
$d = Get-LocalDesktop $Name
$vm = Get-VM -Name $d.VM
if ($vm.State -ne 'Running') { Assert-LocalCanStart $d -MaxRunning $MaxRunning; if ($vm.State -eq 'Off' -and (Get-VMDvdDrive $d.VM | Where-Object Path)) { Start-LocalInstall $d } else { Start-VM -Name $d.VM } }
$seen = Wait-LocalDirect $d -Minutes $WaitMinutes
if ($seen -ne $d.Computer) { throw "$($d.VM) reports computer name '$seen', expected $($d.Computer)" }
$cred = Get-LocalDirectCredential

Get-VMDvdDrive -VMName $d.VM | Where-Object Path | Set-VMDvdDrive -Path $null
$mac = ($d.Mac -split '(..)' | Where-Object { $_ }) -join '-'

$configure = {
    param($mac, $addr, $prefix, $dns, $suffix, $admin)
    $ErrorActionPreference = 'Stop'
    $nic = $null
    foreach ($i in 1..30) { $nic = Get-NetAdapter | Where-Object MacAddress -eq $mac; if ($nic) { break }; Start-Sleep 1 }
    if (-not $nic) { throw "range NIC $mac not visible in the guest" }
    if ($nic.Name -ne 'Range') { Rename-NetAdapter -InputObject $nic -NewName 'Range' }
    $have = Get-NetIPAddress -InterfaceAlias Range -AddressFamily IPv4 -ErrorAction SilentlyContinue
    if (-not ($have | Where-Object { $_.IPAddress -eq $addr -and $_.PrefixLength -eq $prefix -and $_.PrefixOrigin -eq 'Manual' })) {
        Set-NetIPInterface -InterfaceAlias Range -AddressFamily IPv4 -Dhcp Disabled
        $have | Remove-NetIPAddress -Confirm:$false -ErrorAction SilentlyContinue
        New-NetIPAddress -InterfaceAlias Range -AddressFamily IPv4 -IPAddress $addr -PrefixLength $prefix | Out-Null
    }
    Get-NetRoute -InterfaceAlias Range -DestinationPrefix '0.0.0.0/0' -ErrorAction SilentlyContinue | Remove-NetRoute -Confirm:$false
    Set-DnsClientServerAddress -InterfaceAlias Range -ServerAddresses $dns
    Set-DnsClient -InterfaceAlias Range -ConnectionSpecificSuffix $suffix
    Set-DnsClientGlobalSetting -SuffixSearchList @($suffix)

    # A gateway-less LAN is an "unidentified network" (Public by default); make it Private.
    $sig = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows NT\CurrentVersion\NetworkList\Signatures\010103000F0000F0010000000F0000F0C967A3643C3AD745950DA7859209176EF5B87C875FA20DF21951640E807D7C24'
    New-Item -Force $sig | Out-Null
    Set-ItemProperty $sig Category 1 -Type DWord
    New-Item -Force 'HKLM:\SYSTEM\CurrentControlSet\Control\Network\NewNetworkWindowOff' | Out-Null
    Set-NetConnectionProfile -InterfaceAlias Range -NetworkCategory Private -ErrorAction SilentlyContinue
    # Echo request in on Private/Public (FPS-ICMP4-ERQ-In) and, after the domain join, Domain (-NoScope).
    Enable-NetFirewallRule -Name 'FPS-ICMP4-ERQ-In', 'FPS-ICMP4-ERQ-In-NoScope' -ErrorAction SilentlyContinue

    powercfg /change standby-timeout-ac 0; powercfg /change monitor-timeout-ac 0; powercfg /change hibernate-timeout-ac 0
    powercfg /hibernate off
    Set-LocalUser -Name $admin -PasswordNeverExpires $true
    # Setup keeps copies of the answer file (with the admin password) in the guest.
    foreach ($f in 'C:\Windows\Panther\unattend.xml', 'C:\Windows\Panther\Unattend\unattend.xml', 'C:\Windows\System32\Sysprep\unattend.xml') {
        Remove-Item -LiteralPath $f -Force -ErrorAction SilentlyContinue
    }
}
$verify = {
    param($dns)
    $os = Get-CimInstance Win32_OperatingSystem
    $ip = Get-NetIPConfiguration -InterfaceAlias Range
    $cs = Get-CimInstance Win32_ComputerSystem
    [pscustomobject]@{
        Computer   = $env:COMPUTERNAME
        Edition    = $os.Caption
        Build      = $os.BuildNumber
        IPv4       = ($ip.IPv4Address | ForEach-Object { "$($_.IPAddress)/$($_.PrefixLength)" }) -join ','
        Dhcp       = "$((Get-NetIPInterface -InterfaceAlias Range -AddressFamily IPv4).Dhcp)"
        Gateway    = if ($ip.IPv4DefaultGateway) { $ip.IPv4DefaultGateway.NextHop -join ',' } else { 'none' }
        Dns        = (Get-DnsClientServerAddress -InterfaceAlias Range -AddressFamily IPv4).ServerAddresses -join ','
        Suffix     = (Get-DnsClient -InterfaceAlias Range).ConnectionSpecificSuffix
        Profile    = "$((Get-NetConnectionProfile -InterfaceAlias Range -ErrorAction SilentlyContinue).NetworkCategory)"
        LinkUp     = "$((Get-NetAdapter -Name Range).Status)"
        Domain     = if ($cs.PartOfDomain) { $cs.Domain } else { "workgroup $($cs.Workgroup)" }
        DnsPing    = Test-Connection $dns -Count 1 -Quiet
        AnswerLeft = [bool](Get-ChildItem C:\Windows\Panther -Filter unattend.xml -Recurse -ErrorAction SilentlyContinue)
    }
}

Invoke-Command -VMName $d.VM -Credential $cred $configure -ArgumentList $mac, $d.Address, $LocalPrefix, $LocalDns, $LocalDomain, $LocalAdminUser
$r = Invoke-Command -VMName $d.VM -Credential $cred $verify -ArgumentList $LocalDns |
    Select-Object * -ExcludeProperty PSComputerName, RunspaceId, PSShowComputerName
$problems = @()
if ($r.Computer -ne $d.Computer) { $problems += "computer $($r.Computer)" }
if ($r.IPv4 -ne "$($d.Address)/$LocalPrefix") { $problems += "IPv4 $($r.IPv4)" }
if ($r.Gateway -ne 'none') { $problems += "gateway $($r.Gateway)" }
if ($r.Dns -ne $LocalDns) { $problems += "DNS $($r.Dns)" }
if ("$($r.Dhcp)" -ne 'Disabled') { $problems += "DHCP $($r.Dhcp)" }
if ($r.AnswerLeft) { $problems += 'answer file left in guest' }
if ($problems) { throw "$($d.VM) verification failed: $($problems -join '; ')" }

# The install is done and verified; the host copies of the answer file hold the password.
Remove-Item -LiteralPath (Join-Path (Get-LocalDesktopDir $d) 'autounattend.xml'), (Join-Path (Get-LocalDesktopDir $d) 'answer.iso') -Force -ErrorAction SilentlyContinue
Set-Content -LiteralPath (Join-Path (Get-LocalDesktopDir $d) 'configured') (Get-Date -Format o)

switch ($After) {
    'Off' { Stop-VM -Name $d.VM }
    'Saved' { Save-VM -Name $d.VM }
}
$r | Add-Member -NotePropertyName VM -NotePropertyValue $d.VM -PassThru | Add-Member -NotePropertyName State -NotePropertyValue (Get-VM -Name $d.VM).State -PassThru
