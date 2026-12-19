# Run after server.ps1 and cloud-init. No desktop may be running while apt has outbound access.
param([switch]$BundleOnly)
. "$PSScriptRoot/windows-common.ps1"
$root = (Resolve-Path "$PSScriptRoot/../../..").Path
$server = "$LocalBuild/server"
$staging = "$LocalBuild/package"
$bundle = "$LocalBuild/local.tgz"
New-Item -ItemType Directory -Force "$staging/build" | Out-Null
if (!(Test-Path "$LocalBuild/secrets.yml")) {
    function New-LocalSecret {
        [Convert]::ToHexString([Security.Cryptography.RandomNumberGenerator]::GetBytes(16))
    }
    @(
        "vault_dc_admin_password: Dc7-$(New-LocalSecret)"
        "vault_grommunio_admin_password: Gx7-$(New-LocalSecret)"
        "vault_ews_password: Rd7-$(New-LocalSecret)"
        "vault_user_password_suffix: -$(New-LocalSecret)"
    ) | Set-Content "$LocalBuild/secrets.yml" -Encoding ascii
}
Copy-Item "$LocalBuild/secrets.yml" "$staging/build/"
& "$root/target/debug/ludius.exe" intranet check "$root/data/intranet" | Set-Content "$staging/build/intranet.json" -Encoding utf8NoBOM
if ($LASTEXITCODE) { throw 'Intranet validation failed' }
tar --exclude .dsh --exclude __pycache__ -czf $bundle -C $root infra/ansible/roles/srv01 infra/ansible/roles/chat01 infra/ansible/roles/dc01 `
    infra/ansible/group_vars/all/main.yml infra/hyperv/local/guest.yml infra/hyperv/local/guest-vars.yml `
    infra/hyperv/local/share-read.py infra/hyperv/local/guest-check.py infra/hyperv/local/guest-run.sh data/chat.yaml data/intranet/files runs/world/narrative.yaml -C $staging build
if ($LASTEXITCODE) { throw 'Packaging failed' }
if ($BundleOnly) { return }
$vm = Get-VM ludius-local-srv01
if ($vm.Id.ToString() -ne (Get-Content "$server/vm-id")) { throw 'Unexpected server VM' }
if (Get-VMNetworkAdapter -All | Where-Object { $_.SwitchName -eq $LocalSwitch -and $_.VMName -ne $vm.Name -and $_.VMName -and (Get-VM $_.VMName).State -notin 'Off','Saved' }) { throw 'Save or shut down range desktops first' }
$ip = ($vm | Get-VMNetworkAdapter | Where-Object SwitchName -eq 'Default Switch').IPAddresses | Where-Object { $_ -match '^\d+\.' } | Select-Object -First 1
if (!$ip) { throw 'Wait for cloud-init and Hyper-V integration' }
$target = "ludius@$ip"
$options = @('-i',"$server/id_ed25519",'-o',"UserKnownHostsFile=$server/known_hosts",'-o','StrictHostKeyChecking=accept-new','-o','BatchMode=yes')
function Invoke-LocalServer([string]$Command) {
    ssh @options $target $Command
    if ($LASTEXITCODE) { throw "Local server command failed ($LASTEXITCODE)" }
}
Invoke-LocalServer 'cloud-init status --wait && mkdir -p -m 700 lab'
scp @options $bundle "$PSScriptRoot/firewall.sh" "${target}:lab/"
if ($LASTEXITCODE) { throw 'Upload failed' }
Invoke-LocalServer "cd lab && sed -i 's/\r$//' firewall.sh && sudo tar -xzf local.tgz && rm local.tgz && sudo sed -i 's/\r$//' infra/hyperv/local/guest-run.sh"
try {
    Invoke-LocalServer 'cd lab && sudo --preserve-env=SSH_CONNECTION bash firewall.sh build && sudo bash infra/hyperv/local/guest-run.sh --skip-tags srv01_firewall'
} finally {
    Invoke-LocalServer 'cd lab && sudo --preserve-env=SSH_CONNECTION bash firewall.sh sealed'
}
Invoke-LocalServer 'cd lab && umask 077 && sudo tar -czf - -C out chat range-ca.crt > certs.tgz'
scp @options "${target}:lab/certs.tgz" "$server/certs.tgz"
if ($LASTEXITCODE) { throw 'Certificate transfer failed' }
tar -xzf "$server/certs.tgz" -C $server
if ($LASTEXITCODE) { throw 'Certificate extraction failed' }
