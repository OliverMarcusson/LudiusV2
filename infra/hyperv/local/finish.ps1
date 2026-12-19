param([Parameter(Mandatory)][string]$Name)
. "$PSScriptRoot/windows-common.ps1"
$d = Get-LocalDesktop $Name
$user = $d.VM.Replace('ludius-local-','')
$cred = Get-LocalDirectCredential
$until = (Get-Date).AddMinutes(12)
do {
    $ready = Invoke-Command -VMName $d.VM -Credential $cred -ErrorAction SilentlyContinue {
        param($who)
        (Get-CimInstance Win32_ComputerSystem).Domain -eq 'corp.ludius.test' -and
            [bool](Get-Process explorer -IncludeUserName -ErrorAction SilentlyContinue | Where-Object UserName -eq $who)
    } -ArgumentList "CORP\$user"
    if ($ready) { break }
    if ((Get-Date) -gt $until) { throw "No interactive domain session for $user" }
    Start-Sleep 12
} while ($true)
# Outlook needs a successful Windows connectivity probe. Only the local intranet answers.
# srv01 has forwarding disabled and a drop policy on the forward chain.
Invoke-Command -VMName $d.VM -Credential $cred {
    $ErrorActionPreference = 'Stop'
    $reg='HKLM:\SYSTEM\CurrentControlSet\Services\NlaSvc\Parameters\Internet'
    $cfg=@{ActiveWebProbeHost='intranet.corp.ludius.test';ActiveWebProbePath='connecttest.txt'; ActiveWebProbeContent='Ludius Range';ActiveDnsProbeHost='srv01.corp.ludius.test'; ActiveDnsProbeContent='10.77.0.11'}
    foreach ($k in $cfg.Keys){Set-ItemProperty $reg -Name $k -Value $cfg[$k]}
    $nic=(Get-NetAdapter -Name Range).InterfaceIndex
    if(!(Get-NetRoute -InterfaceIndex $nic -DestinationPrefix '0.0.0.0/0' -PolicyStore PersistentStore -ErrorAction Ignore)){
        Get-NetRoute -InterfaceIndex $nic -DestinationPrefix '0.0.0.0/0' -PolicyStore ActiveStore -ErrorAction Ignore | Remove-NetRoute -Confirm:$false
        New-NetRoute -InterfaceIndex $nic -DestinationPrefix '0.0.0.0/0' -NextHop '10.77.0.11' | Out-Null
    }
    Start-Sleep 5
    Get-NetConnectionProfile | Select-Object IPv4Connectivity
}
& "$PSScriptRoot/chat.ps1" -Name $Name
& "$PSScriptRoot/observer.ps1" -Name $Name
if (!(Get-VMSnapshot -VMName $Name -Name domain-office -ErrorAction Ignore)) { Checkpoint-VM $Name -SnapshotName domain-office }
