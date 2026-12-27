# Builds dist\dimenshare-aac.dll, which decodes the iPad's sound, in Docker.
#
# Takes a few minutes the first time. Afterwards Docker remembers the result.

$ErrorActionPreference = 'Stop'
$dist = Join-Path (Split-Path (Split-Path (Split-Path $PSScriptRoot))) 'dist'
docker build --target library --output "type=local,dest=$dist" $PSScriptRoot
if ($LASTEXITCODE) { throw 'building dimenshare-aac.dll failed; is Docker running?' }
Get-Item (Join-Path $dist 'dimenshare-aac.dll')
