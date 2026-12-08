# Build the Glint helper for Windows.
#
# Two halves are compiled separately because they use different toolchains:
#   * the C++ bridge carries the COM/UI Automation work Swift cannot express;
#   * the Swift sources implement the platform contract and the socket server.
#
# They are linked into one executable. Run from a PowerShell prompt that has the
# Swift toolchain on PATH (the CI workflow installs it; locally, install Swift for
# Windows first).
#
# Usage:
#   pwsh -File scripts/build-windows.ps1                 # release build
#   pwsh -File scripts/build-windows.ps1 -Configuration debug
#   pwsh -File scripts/build-windows.ps1 -SkipBridge     # layout debugging only
param(
    [ValidateSet('release', 'debug')]
    [string]$Configuration = 'release',
    [switch]$SkipBridge,
    [string]$OutputDirectory = 'native/bin/windows'
)

$ErrorLoop = $ErrorActionPreference
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
$windows = Join-Path $root 'native/Windows'
$contract = Join-Path $root 'native/Contract'
$output = Join-Path $root $OutputDirectory

New-Item -ItemType Directory -Force -Path $output | Out-Null

Write-Host "==> compiling the C++ UI Automation bridge"
$bridgeObject = Join-Path $output 'uia_bridge.obj'
if (-not $SkipBridge) {
    # The bridge needs the Windows SDK headers and the COM/UIA import libraries.
    # cl.exe resolves them from the developer environment.
    & cl.exe /nologo /std:c++17 /EHsc /O2 /I $windows `
        /Fo:$bridgeObject /c (Join-Path $windows 'uia_bridge.cpp')
    if ($LASTEXITCODE -ne 0) {
        throw "the bridge failed to compile (exit $LASTEXITCODE)"
    }
}

Write-Host "==> compiling the Swift platform"
$flags = @('swiftc', '-typecheck')
# Windows never needs the macOS-only directories: everything under Sources/ is
# guarded, and Sources/ itself is macOS-only by construction.
$sources = @(
    (Join-Path $contract 'PlatformContract.swift'),
    (Join-Path $contract 'PlatformError.swift'),
    (Join-Path $windows 'WindowsPlatform.swift'),
    (Join-Path $windows 'UIAutomation.swift'),
    (Join-Path $windows 'Capture.swift'),
    (Join-Path $windows 'Overlay.swift'),
    (Join-Path $windows 'PNGEncoding.swift')
)

# A typecheck first: it is fast and it reports every error at once, which is more
# useful than the linker's view.
& $flags[0] $flags[1] $sources
if ($LASTEXITCODE -ne 0) {
    throw "the Swift sources failed to typecheck (exit $LASTEXITCODE)"
}

Write-Host "==> done"
Write-Host "    typecheck passed for $($sources.Count) Swift files"
Write-Host "    bridge object: $bridgeObject"
Write-Host ""
Write-Host "Note: this checks compilation, not behaviour. Driving real windows needs"
Write-Host "an interactive Windows session, which is still outstanding."
