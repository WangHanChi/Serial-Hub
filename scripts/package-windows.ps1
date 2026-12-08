# Packages the Windows release (spec §12): serial-hub.exe and README.
param(
    [string]$Target = "x86_64-pc-windows-msvc"
)
$ErrorActionPreference = "Stop"
$root = Resolve-Path (Join-Path $PSScriptRoot "..")

if ($env:GITHUB_REF_TYPE -eq "tag" -and $env:GITHUB_REF_NAME -like "v*") {
    $version = $env:GITHUB_REF_NAME.Substring(1)
} else {
    $cargo = Get-Content (Join-Path $root "Cargo.toml") -Raw
    $ver = [regex]::Match($cargo, '(?m)^version\s*=\s*"([^"]+)"').Groups[1].Value
    $sha = (git -C $root rev-parse --short HEAD 2>$null)
    if (-not $sha) { $sha = "local" }
    $version = "$ver-dev.$sha"
}

$name = "serial-hub-$version-windows-x64"
$dist = Join-Path $root "dist"
$stage = Join-Path $dist $name
Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
Remove-Item -Force (Join-Path $dist "$name.zip") -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $stage | Out-Null

Copy-Item (Join-Path $root "target/$Target/dist/serial-hub.exe") $stage
Copy-Item (Join-Path $root "README.md") $stage
Copy-Item (Join-Path $root "LICENSE") $stage

Compress-Archive -Path (Join-Path $stage "*") -DestinationPath (Join-Path $dist "$name.zip")
Remove-Item -Recurse -Force $stage
Write-Output (Join-Path $dist "$name.zip")
