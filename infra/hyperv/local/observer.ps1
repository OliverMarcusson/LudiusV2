param([Parameter(Mandatory)][string]$Name, [string]$User)
. "$PSScriptRoot/windows-common.ps1"
$d = Get-LocalDesktop $Name
$vm = $d.VM
$admin = Get-LocalDirectCredential
$personaAccount = 'CORP\' + $(if ($User) { $User } else { Get-LocalDesktopUser $d })
$root = (Resolve-Path "$PSScriptRoot/../../..").Path
$installDir = 'C:\Program Files\RangeAssist'
$secrets = $LocalBuild
$ca = Get-ChildItem Cert:\CurrentUser\My | Where-Object Subject -eq 'CN=Ludius Range Root CA' | Select-Object -First 1
if (-not $ca) {
    $ca = New-SelfSignedCertificate -Subject 'CN=Ludius Range Root CA' -CertStoreLocation Cert:\CurrentUser\My -KeyUsage CertSign, CRLSign `
        -Type Custom -TextExtension @('2.5.29.19={critical}{text}ca=1&pathlength=0', '2.5.29.37={text}1.3.6.1.5.5.7.3.3') -NotAfter (Get-Date).AddYears(5)
}
$signer = Get-ChildItem Cert:\CurrentUser\My -CodeSigningCert | Where-Object Subject -eq 'CN=Ludius Range Code Signing' | Select-Object -First 1
if (-not $signer) {
    $signer = New-SelfSignedCertificate -Subject 'CN=Ludius Range Code Signing' -Type CodeSigningCert -Signer $ca `
        -CertStoreLocation Cert:\CurrentUser\My -NotAfter (Get-Date).AddYears(2)
}
$caFile = Join-Path $secrets 'range-root-ca.cer'
Export-Certificate -Cert $ca -FilePath $caFile | Out-Null

$out = $LocalBuild
if (!(Test-Path "$root/target/release/uiprobe.exe")) { throw 'Build ludius-observer with --release --features uiaccess' }
$exe = Join-Path $out 'uiprobe.exe'
Copy-Item (Join-Path $root 'target\release\uiprobe.exe') $exe -Force
if ((Set-AuthenticodeSignature $exe -Certificate $signer -HashAlgorithm SHA256).Status -notin 'Valid', 'UnknownError') { throw 'signing failed' }

$s = New-PSSession -VMName $vm -Credential $admin
try {
    Invoke-Command $s { param($dir) Get-Process uiprobe -ErrorAction SilentlyContinue | Stop-Process -Force; New-Item -ItemType Directory -Force $dir | Out-Null } -ArgumentList $installDir
    Copy-Item -ToSession $s $exe, $caFile -Destination $installDir -Force
    Invoke-Command $s {
        param($dir)
        $ErrorActionPreference = 'Stop'
        certutil -f -addstore Root "$dir\range-root-ca.cer" | Out-Null
        if ($LASTEXITCODE) { throw "certutil failed: $LASTEXITCODE" }
        Remove-Item "$dir\range-root-ca.cer"
    } -ArgumentList $installDir
    Invoke-Command $s {
        param($dir, $persona)
        $ErrorActionPreference = 'Stop'
        $action = New-ScheduledTaskAction -Execute 'C:\Windows\explorer.exe' -Argument "`"$dir\uiprobe.exe`""
        $crash = Get-CimClass MSFT_TaskEventTrigger root/Microsoft/Windows/TaskScheduler | New-CimInstance -ClientOnly
        $crash.Enabled = $true
        $crash.Delay = 'PT30S'
        $crash.Subscription = '<QueryList><Query Id="0" Path="Application"><Select Path="Application">' +
            "*[System[Provider[@Name='Application Error'] and EventID=1000]] and *[EventData[Data[1]='uiprobe.exe']]" +
            '</Select></Query></QueryList>'
        $triggers = @((New-ScheduledTaskTrigger -AtLogOn -User $persona), (New-ScheduledTaskTrigger -Daily -At 4am), $crash)
        $principal = New-ScheduledTaskPrincipal -UserId $persona -LogonType Interactive -RunLevel Limited
        $settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit 0 -RestartCount 999 -RestartInterval (New-TimeSpan -Minutes 1) `
            -MultipleInstances IgnoreNew -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
        Register-ScheduledTask -TaskName 'RangeAssist' -Action $action -Trigger $triggers -Principal $principal -Settings $settings -Force | Out-Null
        Start-ScheduledTask -TaskName 'RangeAssist'
        Start-Sleep 3
        $p = Get-Process uiprobe -ErrorAction SilentlyContinue
        if (-not $p) { throw "observer did not start (task result $((Get-ScheduledTaskInfo RangeAssist).LastTaskResult))" }
        "observer running, pid $($p.Id), session $($p.SessionId)"
    } -ArgumentList $installDir, $personaAccount
}
finally { Remove-PSSession $s }
