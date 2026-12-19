# Host-side status of the local desktops; adds a live guest probe for running ones.
#   .\windows-status.ps1 [-NoGuest]
param([switch]$NoGuest)
. (Join-Path $PSScriptRoot 'windows-common.ps1')
$cred = if (-not $NoGuest -and (Test-Path -LiteralPath $LocalAdminXml)) { Get-LocalDirectCredential }
foreach ($d in $LocalDesktops) {
    $vm = Get-VM -Name $d.VM -ErrorAction SilentlyContinue
    $nic = if ($vm) { Get-VMNetworkAdapter -VMName $d.VM | Select-Object -First 1 }
    $guest = $null
    if ($vm -and $vm.State -eq 'Running' -and $cred) {
        $guest = Invoke-Command -VMName $d.VM -Credential $cred -ErrorAction SilentlyContinue {
            $ip = Get-NetIPConfiguration -InterfaceAlias Range -ErrorAction SilentlyContinue
            "$env:COMPUTERNAME $(($ip.IPv4Address.IPAddress) -join ',') dns=$((Get-DnsClientServerAddress -InterfaceAlias Range -AddressFamily IPv4 -ErrorAction SilentlyContinue).ServerAddresses -join ',')"
        }
    }
    [pscustomobject]@{
        VM         = $d.VM
        Computer   = $d.Computer
        Address    = $d.Address
        State      = if ($vm) { $vm.State } else { 'absent' }
        Switch     = $nic.SwitchName
        Mac        = $nic.MacAddress
        MemoryMB   = if ($vm) { '{0}/{1}/{2}' -f ($vm.MemoryMinimum / 1MB), ($vm.MemoryStartup / 1MB), ($vm.MemoryMaximum / 1MB) }
        Dynamic    = $vm.DynamicMemoryEnabled
        Configured = Test-Path -LiteralPath (Join-Path (Get-LocalDesktopDir $d) 'configured')
        Guest      = $guest
    }
}
'host free RAM {0:N1} GB; admin credential {1}' -f ((Get-HostFreeMemory) / 1GB), $(if (Test-Path -LiteralPath $LocalAdminXml) { 'present' } else { 'missing' })
