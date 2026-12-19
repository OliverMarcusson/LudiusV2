# Create one local test range desktop and start its unattended Windows 10 Pro install.
#   .\windows-new.ps1 -Name ludius-local-aberg [-NoStart] [-MaxRunning 1]
# Never replaces an existing VM: it refuses if the name is taken. The VM gets one NIC on the
# private ludius-range switch (no external switch), dynamic memory 1/2/4 GB, no auto checkpoints.
param(
    [Parameter(Mandatory)][string]$Name,
    [switch]$NoStart,
    [int]$MaxRunning = 1,
    [int]$ProcessorCount = 2,
    [uint64]$DiskBytes = 64GB
)
. (Join-Path $PSScriptRoot 'windows-common.ps1')
$d = Get-LocalDesktop $Name
if (Get-VM -Name $d.VM -ErrorAction SilentlyContinue) { throw "$($d.VM) already exists; not touching it (windows-configure.ps1 finishes an existing one)" }
$sw = Get-VMSwitch -Name $LocalSwitch -ErrorAction SilentlyContinue
if (-not $sw) { throw "switch $LocalSwitch not found" }
if ($sw.SwitchType -ne 'Private') { throw "switch $LocalSwitch is $($sw.SwitchType), expected Private" }
if (-not (Test-Path -LiteralPath $LocalIso)) { throw "install ISO not found: $LocalIso" }
$macTaken = Get-VM | Get-VMNetworkAdapter | Where-Object MacAddress -eq $d.Mac
if ($macTaken) { throw "MAC $($d.Mac) already used by $($macTaken.VMName)" }

$dir = Get-LocalDesktopDir $d
New-Item -ItemType Directory -Force $dir, $LocalVmRoot | Out-Null
$cred = Get-LocalAdminCredential -Create

$xml = (Get-Content -Raw (Join-Path $PSScriptRoot 'windows-autounattend.xml')).
    Replace('{{IMAGE_NAME}}', $LocalImageName).Replace('{{COMPUTER_NAME}}', $d.Computer).
    Replace('{{ADMIN_USER}}', $cred.UserName).Replace('{{ADMIN_PASSWORD}}', $cred.GetNetworkCredential().Password)
$answerXml = Join-Path $dir 'autounattend.xml'
$answerIso = Join-Path $dir 'answer.iso'
Set-Content -Encoding utf8 -LiteralPath $answerXml $xml
$py = @'
import sys
import pycdlib
iso = pycdlib.PyCdlib()
iso.new(interchange_level=3, joliet=3, vol_ident="ANSWER")
iso.add_file(sys.argv[1], "/AUTOUNATTEND.XML;1", joliet_path="/autounattend.xml")
iso.write(sys.argv[2])
iso.close()
'@
$pyFile = Join-Path $dir 'make-answer-iso.py'
Set-Content -Encoding utf8 -LiteralPath $pyFile $py
uv run --quiet --no-project --with pycdlib python $pyFile $answerXml $answerIso
if ($LASTEXITCODE) { throw 'answer ISO build failed' }

$vhd = Join-Path $LocalVmRoot "$($d.VM)\$($d.VM).vhdx"
New-VM -Name $d.VM -Generation 2 -Path $LocalVmRoot -MemoryStartupBytes 2GB -NewVHDPath $vhd -NewVHDSizeBytes $DiskBytes -SwitchName $LocalSwitch | Out-Null
Set-VM -Name $d.VM -ProcessorCount $ProcessorCount -DynamicMemory -MemoryMinimumBytes 1GB -MemoryStartupBytes 2GB -MemoryMaximumBytes 4GB `
    -AutomaticCheckpointsEnabled $false -CheckpointType Standard -AutomaticStopAction ShutDown -AutomaticStartAction Nothing `
    -Notes "Ludius local test range desktop $($d.Computer) $($d.Address)"
Set-VMVideo -VMName $d.VM -ResolutionType Single -HorizontalResolution 1920 -VerticalResolution 1080
Set-VMNetworkAdapter -VMName $d.VM -StaticMacAddress $d.Mac
Rename-VMNetworkAdapter -VMName $d.VM -NewName 'Range'
Add-VMDvdDrive -VMName $d.VM -Path $LocalIso
Add-VMDvdDrive -VMName $d.VM -Path $answerIso
Set-VMFirmware -VMName $d.VM -FirstBootDevice (Get-VMDvdDrive -VMName $d.VM | Where-Object Path -eq $LocalIso)
Enable-VMIntegrationService -VMName $d.VM -Name 'Guest Service Interface'
"created $($d.VM) ($($d.Computer)) on $LocalSwitch, MAC $($d.Mac)"
if ($NoStart) { return }

Assert-LocalCanStart $d -MaxRunning $MaxRunning
Start-LocalInstall $d
"started $($d.VM); unattended install running (admin credential: $LocalAdminXml)"
