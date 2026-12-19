[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
. "$PSScriptRoot/windows-common.ps1"
. "$PSScriptRoot/deploy.ps1"
$lease = [IO.File]::Open($env:LUDIUS_LAB_LOCK, 'OpenOrCreate', 'Write', 'None')
try {
    $slug = $args[2]
    if ($slug -cnotmatch '^[a-z0-9][a-z0-9-]*$') { throw 'Invalid company' }
    switch ($args[1]) {
        'activate' {
            $users = $args[4].Split(',')
            if ($users.Count -ne $LocalDesktops.Count) { throw 'Desktop count changed' }
            $map = @{}
            foreach ($i in 0..($users.Count-1)) { $map[$LocalDesktops[$i].VM] = $users[$i] }
            Install-ConsoleRoster $slug $map
        }
        'remove' {
            if (Test-Path "$LocalBuild/rosters/$slug/roster.json") { throw 'This company has provisioned accounts and range history' }
            & $env:LUDIUS_BIN company remove $slug
            if ($LASTEXITCODE) { throw 'Company removal failed' }
        }
        default { throw 'Unknown company operation' }
    }
} finally { $lease.Dispose() }
