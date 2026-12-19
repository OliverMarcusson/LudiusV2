# Build the three local desktops one at a time (staged for host RAM): create + install,
# configure + verify over PowerShell Direct, then shut down before the next one starts.
# Re-runnable: VMs already marked configured are skipped, existing VMs are never recreated.
#   .\windows-all.ps1 [-Name ludius-local-dkoster,...] [-After Off|Saved|Running]
param(
    [string[]]$Name,
    [ValidateSet('Off', 'Saved', 'Running')][string]$After = 'Off'
)
. (Join-Path $PSScriptRoot 'windows-common.ps1')
$targets = if ($Name) { $Name | ForEach-Object { Get-LocalDesktop $_ } } else { $LocalDesktops }
foreach ($d in $targets) {
    $marker = Join-Path (Get-LocalDesktopDir $d) 'configured'
    $vm = Get-VM -Name $d.VM -ErrorAction SilentlyContinue
    if ($vm -and (Test-Path -LiteralPath $marker)) { "skip $($d.VM): already configured ($($vm.State))"; continue }
    if (-not $vm) { & (Join-Path $PSScriptRoot 'windows-new.ps1') -Name $d.VM }
    & (Join-Path $PSScriptRoot 'windows-configure.ps1') -Name $d.VM -After $After
}
& (Join-Path $PSScriptRoot 'windows-status.ps1')
