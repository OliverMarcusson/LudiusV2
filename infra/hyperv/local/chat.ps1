# -User defaults to the desktop's current account (Get-LocalDesktopUser); the user must be logged on.
param([Parameter(Mandatory)][string]$Name, [string]$User)
. "$PSScriptRoot/windows-common.ps1"
$d = Get-LocalDesktop $Name
if (-not $User) { $User = Get-LocalDesktopUser $d }  # $user below is the same variable
if ($user -notmatch '^[a-z][a-z0-9._-]{0,19}$') { throw "bad account '$user'" }
$chat = "$LocalBuild/server/chat"
$ca = [Convert]::ToBase64String([IO.File]::ReadAllBytes("$chat/ca.crt"))
$pfx = [Convert]::ToBase64String([IO.File]::ReadAllBytes("$chat/$user.p12"))
$yaml = Get-Content "$PSScriptRoot/../../ansible/roles/chat_client/tasks/main.yml" -Raw
$parts = $yaml -split 'script: \|\r?\n'
$code = foreach ($part in $parts[1..2]) {
    (($part -split '(?m)^        parameters:',2)[0] -replace '(?m)^          ','' -replace '(?m)^\s*\$Ansible\.\w+ = .*','')
}
$path = "C:\Windows\Temp\$user.p12"
$cred = Get-LocalDirectCredential
$account = "CORP\$user"
Invoke-Command -VMName $d.VM -Credential $cred -FilePath "$PSScriptRoot/../../ansible/tasks/edge-favorites.ps1" -ArgumentList $LocalDomain,"https://chat.$LocalDomain/"
Invoke-Command -VMName $d.VM -Credential $cred -ScriptBlock ([scriptblock]::Create($code[0])) -ArgumentList $ca,$pfx,$path,$account,'chat.corp.ludius.test',$LocalDns
Invoke-Command -VMName $d.VM -Credential $cred {
    param($account,$path,$script)
    $ErrorActionPreference = 'Stop'
    $task = 'LudiusChatImport'
    $body = "& {`n$script`n} '$path'"
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($body))
    $action = New-ScheduledTaskAction -Execute 'powershell.exe' -Argument "-NoProfile -NonInteractive -WindowStyle Hidden -EncodedCommand $encoded"
    $principal = New-ScheduledTaskPrincipal -UserId $account -LogonType Interactive -RunLevel Limited
    try {
        Register-ScheduledTask -TaskName $task -Principal $principal -Action $action -Force | Out-Null
        Start-ScheduledTask $task
        Start-Sleep 3
        for ($i=0; $i -lt 30 -and (Get-ScheduledTask $task).State -eq 'Running'; $i++) { Start-Sleep 1 }
        $rc = (Get-ScheduledTaskInfo $task).LastTaskResult
        if ($rc -ne 0) { throw "Chat import failed ($rc)" }
        "Installed chat certificate for $account"
    } finally {
        Unregister-ScheduledTask $task -Confirm:$false -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue
    }
} -ArgumentList $account,$path,$code[1]
