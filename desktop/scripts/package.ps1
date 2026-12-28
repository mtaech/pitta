# Backward-compatible wrapper delegating to scripts/package-windows.ps1 (Pitta)
# Usage: pwsh -File scripts/package.ps1 [-Configuration release] [-Version 0.3.0] [-Profile core|bird|full] [-Portable] [-NoBirdTrace] [-NoPlugins] [-VerifyOnly] [-AllowMissingAssets]

[CmdletBinding()]
param(
    [string]$Configuration = "release",
    [string]$Version = "",
    [ValidateSet("core", "bird", "full")]
    [string]$Profile = "bird",
    [switch]$IncludeBirdTrace,
    [switch]$NoBirdTrace,
    [switch]$NoPlugins,
    [switch]$Portable,
    [switch]$VerifyOnly,
    [switch]$AllowMissingAssets
)

$targetScript = Join-Path $PSScriptRoot "package-windows.ps1"
& $targetScript `
    -Configuration $Configuration `
    -Version $Version `
    -Profile $Profile `
    -IncludeBirdTrace:$IncludeBirdTrace `
    -NoBirdTrace:$NoBirdTrace `
    -NoPlugins:$NoPlugins `
    -Portable:$Portable `
    -VerifyOnly:$VerifyOnly `
    -AllowMissingAssets:$AllowMissingAssets
exit $LASTEXITCODE
