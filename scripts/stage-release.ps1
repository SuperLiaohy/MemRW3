#Requires -Version 7.0
# Copy an explicit allowlist into a fresh folder. Never collect local settings,
# firmware, CSV files or unrelated output from target/release.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$binary = if ($IsWindows) { 'MemRW3.exe' } else { 'MemRW3' }
$files = @(
    'README.md'
    'LICENSE'
    'docs/USAGE.md'
    'docs/mcp/README.md'
    'docs/mcp/tools.json'
    'vendor/probe-rs-debug/LICENSE-MIT'
)
$bundle = Join-Path $root "target/bundles/$([guid]::NewGuid())"
New-Item -ItemType Directory -Path $bundle -Force | Out-Null
Copy-Item -LiteralPath (Join-Path $root "target/release/$binary") -Destination $bundle
foreach ($file in $files) {
    $destination = Join-Path $bundle $file
    New-Item -ItemType Directory -Path (Split-Path -Parent $destination) -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $root $file) -Destination $destination
}
Write-Output $bundle
