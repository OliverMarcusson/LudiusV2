param([string]$Domain, [string]$ChatUrl)
$ErrorActionPreference = 'Stop'
$edge = 'HKLM:\SOFTWARE\Policies\Microsoft\Edge'
if (!(Test-Path $edge)) { New-Item $edge -Force | Out-Null }
$links = @([ordered]@{toplevel_name='Company'}, [ordered]@{name='Intranet';url="http://intranet.$Domain/"})
if ($ChatUrl) { $links += [ordered]@{name='Team chat';url=$ChatUrl} }
$json = ConvertTo-Json -InputObject $links -Compress
$current = Get-ItemProperty $edge
$changed = $current.ManagedFavorites -ne $json -or $current.FavoritesBarEnabled -ne 1
if ($changed) {
    Set-ItemProperty $edge ManagedFavorites $json -Type String
    Set-ItemProperty $edge FavoritesBarEnabled 1 -Type DWord
}
if (Get-Variable Ansible -ErrorAction Ignore) { $Ansible.Changed = $changed }
