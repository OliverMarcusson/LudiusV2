# Switch one local desktop to another domain account (a roster persona, or back to the base one).
#   .\profile.ps1 -Name ludius-local-aberg -User klindqvist -Label roster-fjord
# Checkpoints "pre-<Label>" first (kept if it exists), points autologon at the account, reboots into its session,
# installs its chat certificate and the observer task, records the account in build/local/<vm>/user and checkpoints
# <Label>. Old profiles, accounts and checkpoints stay. The VM returns to its earlier state (Off, Saved or Running).
# Outlook's first sign-in for a new account is still done by hand (see README).
param(
    [Parameter(Mandatory)][string]$Name,
    [Parameter(Mandatory)][string]$User,
    [Parameter(Mandatory)][string]$Label,
    [int]$MaxRunning = 3
)
. "$PSScriptRoot/windows-common.ps1"
$d = Get-LocalDesktop $Name
if ($User -notmatch '^[a-z][a-z0-9._-]{0,19}$') { throw "bad account '$User'" }
if ($Label -notmatch '^[a-z][a-z0-9-]{1,40}$') { throw "bad label '$Label'" }
if (-not (Test-Path "$LocalBuild/server/chat/$User.p12")) { throw "no chat certificate for $User (run roster.ps1 for the server first)" }
$secrets = Get-LocalSecrets
$vm = Get-VM -Name $d.VM
$was = $vm.State
if (-not (Get-VMSnapshot -VMName $d.VM -Name "pre-$Label" -ErrorAction Ignore)) { Checkpoint-VM -Name $d.VM -SnapshotName "pre-$Label" }
if ($was -ne 'Running') { Assert-LocalCanStart $d -MaxRunning $MaxRunning; Start-VM -Name $d.VM }
if ((Wait-LocalDirect $d -Minutes 10) -ne $d.Computer) { throw 'Unexpected desktop' }
$admin = Get-LocalDirectCredential
$ca = [Convert]::ToBase64String([IO.File]::ReadAllBytes("$LocalBuild/server/range-ca.crt"))
$s = New-PSSession -VMName $d.VM -Credential $admin
try {
    $joined = Invoke-Command $s { (Get-CimInstance Win32_ComputerSystem).PartOfDomain }
    if (-not $joined) { throw "$($d.VM) is not in the domain (build it with join.ps1 first)" }
    Invoke-Command $s (Get-LocalDomainSettings) -ArgumentList $ca, 'CORP', $User, ($User + $secrets.user_password_suffix) | Out-Null
    Invoke-Command $s { shutdown.exe /r /t 3 }
} finally { Remove-PSSession $s }
Start-Sleep 20
Wait-LocalSession $d "CORP\$User"
& "$PSScriptRoot/chat.ps1" -Name $d.VM -User $User
& "$PSScriptRoot/observer.ps1" -Name $d.VM -User $User
Set-Content -LiteralPath (Join-Path (Get-LocalDesktopDir $d) 'user') $User -Encoding ascii
if (-not (Get-VMSnapshot -VMName $d.VM -Name $Label -ErrorAction Ignore)) { Checkpoint-VM -Name $d.VM -SnapshotName $Label }
switch ($was) {
    'Off' { Stop-VM -Name $d.VM }
    'Saved' { Save-VM -Name $d.VM }
}
"$($d.VM) logs on as CORP\$User (checkpoints pre-$Label, $Label)"
