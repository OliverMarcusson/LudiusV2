param([Parameter(Mandatory)][string]$Name)
. "$PSScriptRoot/windows-common.ps1"
$d = Get-LocalDesktop $Name
$user = $Name.Replace('ludius-local-','')
$values = @{}
foreach ($line in Get-Content "$LocalBuild/secrets.yml") {
    if ($line -match '^vault_(\w+): (.+)$') { $values[$Matches[1]] = $Matches[2].Trim("'") }
}
if (!$values.dc_admin_password -or !$values.user_password_suffix) { throw 'Missing domain credentials' }
$domainAdmin = [pscredential]::new('CORP\Administrator',(ConvertTo-SecureString $values.dc_admin_password -AsPlainText -Force))
$ca = [Convert]::ToBase64String([IO.File]::ReadAllBytes("$LocalBuild/server/range-ca.crt"))
$admin = Get-LocalDirectCredential
$yaml = Get-Content "$PSScriptRoot/../../ansible/roles/domain/tasks/main.yml" -Raw
$block = ($yaml -split 'script: \|\r?\n',2)[1] -split '(?m)^    parameters:',2
$settings = [scriptblock]::Create(($block[0] -replace '(?m)^      ','' -replace '(?m)^\s*\$Ansible\.\w+ = .*',''))
$s = New-PSSession -VMName $d.VM -Credential $admin
try {
    Invoke-Command $s $settings -ArgumentList $ca,'CORP',$user,($user + $values.user_password_suffix)
    Invoke-Command $s {
        param($domain,$cred)
        $ErrorActionPreference = 'Stop'
        if ((Get-CimInstance Win32_ComputerSystem).PartOfDomain) { return }
        Add-Computer -DomainName $domain -Credential $cred
    } -ArgumentList $LocalDomain,$domainAdmin
} finally { Remove-PSSession $s }
Invoke-Command -VMName $d.VM -Credential $admin { shutdown.exe /r /t 3 }
