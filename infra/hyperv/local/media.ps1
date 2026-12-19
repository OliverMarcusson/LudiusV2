$ErrorActionPreference = 'Stop'
$d = (New-Item -ItemType Directory -Force "$PSScriptRoot/../build/local/office").FullName
$x = (Get-Content "$PSScriptRoot/../../ansible/roles/apps/templates/office.xml.j2" -Raw).Replace('{{ office_channel }}','PerpetualVL2024').Replace('{{ office_product_id }}','ProPlus2024Volume').Replace('{{ office_language }}','en-gb') -replace '{% if .*?endif %}',''
$x.Replace('<Add ',('<Add SourcePath="'+$d+'" ')) | Set-Content "$d/download.xml"
$x.Replace('<Add ','<Add SourcePath="D:\office" AllowCdnFallback="FALSE" ') | Set-Content "$d/install.xml"
Invoke-WebRequest https://officecdn.microsoft.com/pr/wsus/setup.exe -OutFile "$d/setup.exe"
$s = Get-AuthenticodeSignature "$d/setup.exe"
if ($s.Status -ne 'Valid' -or $s.SignerCertificate.Subject -notmatch 'O=Microsoft Corporation') { throw 'Invalid Office installer signature' }
$p = Start-Process "$d/setup.exe" -WorkingDirectory $d -WindowStyle Hidden -ArgumentList "/download `"$d/download.xml`"" -Wait -PassThru
if ($p.ExitCode) { throw "Office download failed ($($p.ExitCode))" }
uv run --with pycdlib python "$PSScriptRoot/apps-iso.py"
if ($LASTEXITCODE) { throw 'ISO creation failed' }
