# Install Office using only the read-only local deployment ISO, before domain join.
param([Parameter(Mandatory)][string]$Name)
. "$PSScriptRoot/windows-common.ps1"
$d = Get-LocalDesktop $Name
if (-not (Test-Path "$LocalBuild/$Name/configured")) { throw 'Complete Windows setup before installing apps' }
if ((Get-VM $Name).State -ne 'Running') { Start-VM $Name }
if ((Wait-LocalDirect $d -Minutes 10) -ne $d.Computer) { throw 'Unexpected desktop' }
$dvd = Get-VMDvdDrive $Name | Select-Object -First 1
if (-not $dvd) { $dvd = Add-VMDvdDrive $Name -PassThru }
if ($dvd.Path -and $dvd.Path -ne "$LocalBuild\apps.iso") { throw 'DVD already in use' }
$dvd | Set-VMDvdDrive -Path "$LocalBuild\apps.iso"
$cred = Get-LocalDirectCredential
try {
    Invoke-Command -VMName $Name -Credential $cred {
        $ErrorActionPreference = 'Stop'
        $office = 'C:\Program Files\Microsoft Office\root\Office16'
        if (-not (Test-Path "$office\OUTLOOK.EXE")) {
            for ($i=0; $i -lt 30; $i++) {
                $drive = (Get-Volume -FileSystemLabel LUDIUS_APPS -ErrorAction SilentlyContinue).DriveLetter
                if ($drive) { break }
                Start-Sleep 2
            }
            if (-not $drive) { throw 'Apps ISO not mounted' }
            $src = "${drive}:\office"
            (Get-Content "$src\install.xml" -Raw).Replace('D:\office',$src) | Set-Content C:\Windows\Temp\office.xml -Encoding UTF8
            $p = Start-Process "$src\setup.exe" -ArgumentList '/configure C:\Windows\Temp\office.xml' -WindowStyle Hidden -PassThru
            if (-not $p.WaitForExit(1800000)) { throw 'Office exceeded 30 minutes' }
            if ($p.ExitCode) { throw "Office installation failed ($($p.ExitCode))" }
        }
        foreach ($app in 'OUTLOOK','WINWORD','EXCEL','POWERPNT') {
            Get-Item "$office\$app.EXE" | Select-Object Name,@{n='Version';e={$_.VersionInfo.ProductVersion}}
        }
    }
    # Reuse the repository's Windows profile settings, which are PowerShell literal blocks.
    foreach ($role in 'apps/tasks/settings','ux_noise/tasks/preseed') {
        $yaml = Get-Content "$PSScriptRoot/../../ansible/roles/$role.yml" -Raw
        $code = ($yaml -split 'script: \|\r?\n',2)[1] -split '(?m)^(?=\S|  \S|    \S)',2
        $script = [scriptblock]::Create(($code[0] -replace '(?m)^      ','' -replace '\$Ansible\.\w+ = .*',''))
        Invoke-Command -VMName $Name -Credential $cred -ScriptBlock $script -ArgumentList 'C:\Windows\Web\Wallpaper\Windows\img0.jpg'
    }
} finally {
    $dvd | Set-VMDvdDrive -Path $null
}
