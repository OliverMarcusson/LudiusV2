# Add a generated company (roster) to the provisioned, sealed local lab and move the desktops onto its personas.
#   .\roster.ps1 -WorldDir infra/hyperv/build/local/fjord [-Id fjord] [-Map @{'ludius-local-aberg'='klindqvist'}]
#   .\roster.ps1 -WorldDir ... -PlanOnly        validate and write build/local/rosters/<id> only (no VM is touched)
#   .\roster.ps1 -WorldDir ... -SkipServer      resume the desktop switches after a server run
#   .\roster.ps1 -Base                          give the logins and desktops back to the base company
# WorldDir holds personas/*.yaml and runs/world/narrative.yaml (YAML or JSON), optionally chat.yaml. Additive only:
# srv01 and each desktop get a "pre-roster-<id>" checkpoint before their first change, nothing is deleted, the other
# companies' login mailboxes become shared mailboxes (grommunio allows 5 logins), and the server firewall stays sealed.
param(
    [string]$WorldDir,
    [string]$BundleRoot,
    [string[]]$Machines,
    [string]$Id,
    [hashtable]$Map,
    [switch]$Base,
    [switch]$PlanOnly,
    [switch]$SkipServer,
    [switch]$ServerOnly,
    [string[]]$Desktop
)
. "$PSScriptRoot/windows-common.ps1"
$root = (Resolve-Path "$PSScriptRoot/../../..").Path
if ($Base -eq [bool]$WorldDir) { throw 'Give either -WorldDir or -Base' }
$rosters = if ($BundleRoot) { $BundleRoot } else { Join-Path $LocalBuild 'rosters' }
if (!$Machines) { $Machines = $LocalDesktops.VM }

# ---- Plan: validate the world against the base company and write the bundle ----
$py = @('run', '--quiet', '--no-project', '--with', 'pyyaml', 'python', "$PSScriptRoot/roster.py")
$py += if ($Base) { 'base' } else { 'plan', '--world', (Resolve-Path $WorldDir).Path }
$py += '--out', $rosters, '--desktops', ($Machines -join ',')
if ($BundleRoot) { $py += '--allow-staff-shares' }
if ($Id) { $py += '--id', $Id }
foreach ($k in $Map.Keys) { $py += '--map', "$k=$($Map[$k])" }
$summary = uv @py
if ($LASTEXITCODE) { throw "Roster validation failed ($LASTEXITCODE)" }
$summary
$plan = $summary | ConvertFrom-Json
$rid = $plan.id  # not $id: PowerShell names ignore case, that is the -Id parameter
$dir = Join-Path $rosters $rid
if ($PlanOnly) { return }
$label = "roster-$rid"

# ---- Server: upload a kit and run roster.yml, sealed ----
if (-not $SkipServer) {
    $srv = Get-LocalServerTarget
    if (-not (Get-VMSnapshot -VMName ludius-local-srv01 -Name "pre-$label" -ErrorAction Ignore)) {
        Checkpoint-VM -Name ludius-local-srv01 -SnapshotName "pre-$label"
    }
    $kit = Join-Path $dir 'kit'
    Remove-Item -LiteralPath $kit -Recurse -Force -ErrorAction Ignore
    $files = @(
        'infra/hyperv/local/roster.yml', 'infra/hyperv/local/roster-run.sh', 'infra/hyperv/local/roster-guest.py',
        'infra/hyperv/local/guest-check.py', 'infra/hyperv/local/guest-vars.yml',
        'infra/ansible/group_vars/all/main.yml', 'infra/ansible/roles/chat01/templates/chat-setup.sh.j2'
    )
    foreach ($f in $files) {
        New-Item -ItemType Directory -Force (Split-Path "$kit/$f") | Out-Null
        Copy-Item "$root/$f" "$kit/$f"
    }
    Copy-Item "$dir/roster.json" "$kit/roster.json"
    tar -czf "$dir/kit.tgz" -C $kit .
    if ($LASTEXITCODE) { throw 'Packaging failed' }
    $remote = "lab/rosters/$rid"
    $o = $srv.Options
    # Sealed means: no DNS or web egress on the management NIC (firewall.sh build mode is off).
    Invoke-LocalServerCommand $srv @'
set -e
rules=$(sudo nft list table inet local_range)
echo "$rules" | grep -q 'oifname "eth0" reject'
echo "$rules" | grep -q 'hook forward .*policy drop'
if echo "$rules" | grep -F 'oifname "eth0"' | grep -vE 'tcp sport 22 ct state established accept|udp sport 68 udp dport 67 accept|eth0" reject'; then exit 1; fi
sudo test -f lab/build/secrets.yml
'@
    scp @o "$dir/kit.tgz" "$($srv.Target):roster-$rid.tgz"
    if ($LASTEXITCODE) { throw 'Upload failed' }
    Invoke-LocalServerCommand $srv "set -e; mkdir -p lab/rosters; sudo rm -rf $remote; mkdir -m 700 $remote; sudo tar -xzf roster-$rid.tgz -C $remote; rm roster-$rid.tgz; sudo sed -i 's/\r$//' $remote/infra/hyperv/local/roster-run.sh"
    Invoke-LocalServerCommand $srv "cd $remote && sudo bash infra/hyperv/local/roster-run.sh -e secrets_file=`$HOME/lab/build/secrets.yml"
    if (-not $Base) {
        Invoke-LocalServerCommand $srv "cd $remote && umask 077 && sudo tar -czf - -C out chat > ../$rid-certs.tgz"
        scp @o "$($srv.Target):lab/rosters/$rid-certs.tgz" "$dir/certs.tgz"
        if ($LASTEXITCODE) { throw 'Certificate transfer failed' }
        Invoke-LocalServerCommand $srv "rm lab/rosters/$rid-certs.tgz"
        tar -xzf "$dir/certs.tgz" -C "$LocalBuild/server"
        if ($LASTEXITCODE) { throw 'Certificate extraction failed' }
    }
    # The server now gives the logins to this company: the controller follows it.
    if ($BundleRoot) { return } # staged console deployment publishes after desktop setup
    @{ id = $rid } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $LocalBuild 'roster-active.json') -Encoding utf8NoBOM
}
if ($SkipServer) {
    $active = Get-Content -LiteralPath (Join-Path $LocalBuild 'roster-active.json') -Raw -ErrorAction Stop | ConvertFrom-Json
    if ($active.id -ne $rid) { throw "Cannot resume $rid while the server roster is $($active.id)" }
}
if ($ServerOnly) { return }

# ---- Desktops: one at a time, each onto its persona ----
foreach ($d in $LocalDesktops) {
    if ($Desktop -and $d.VM -notin $Desktop) { continue }
    $user = $plan.desktops.($d.VM)
    if (-not $user) { throw "no persona for $($d.VM) in the plan" }
    if ((Get-LocalDesktopUser $d) -eq $user -and (Get-VMSnapshot -VMName $d.VM -Name $label -ErrorAction Ignore)) { "skip $($d.VM): already $user"; continue }
    & "$PSScriptRoot/profile.ps1" -Name $d.VM -User $user -Label $label
}
'Desktops switched. Complete Outlook''s first sign-in per persona, then dot-source controller.ps1.'
