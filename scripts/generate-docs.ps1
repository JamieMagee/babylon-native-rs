#!/usr/bin/env pwsh
<#
.SYNOPSIS
    Regenerate the workspace API documentation into the tracked `docs/` folder.

.DESCRIPTION
    Builds rustdoc for both crates and mirrors the result into `docs/`, which is
    published via GitHub Pages. Cross-references are wired up as follows:

      * cxx types             -> docs.rs        (via `-Z rustdoc-map`)
      * babylon_native <-> _sys inter-crate     (local relative links, rustdoc-map)
      * windows crate types   -> windows-docs-rs (explicit links in the doc comments;
                                 the `windows` crate is `doc(hidden)` without its
                                 private "docs" feature and is not hosted on docs.rs)

    `-Z rustdoc-map` is a nightly-only cargo feature, so this script uses the
    nightly toolchain (installing it if necessary).

    NOTE: this compiles `babylon_native_sys`, whose build.rs performs the native
    BabylonNative CMake build. The first run can take ~1hr; subsequent runs reuse
    the checkout at `$env:BABYLON_NATIVE_DIR` (or `babylon_native_sys/.babylon-native`).
    Requires: CMake and MSVC (Visual Studio C++ build tools) on PATH.

.EXAMPLE
    ./scripts/generate-docs.ps1
#>
[CmdletBinding()]
param(
    # Skip mirroring into docs/ (leave output under target/doc only).
    [switch]$NoMirror
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

# Repo root = parent of this script's directory.
$RepoRoot = Split-Path -Parent $PSScriptRoot
$DocsDir = Join-Path $RepoRoot 'docs'
$TargetDoc = Join-Path $RepoRoot 'target\doc'

Push-Location $RepoRoot
try {
    # 1. Ensure the nightly toolchain (needed for -Z rustdoc-map) is available.
    $hasNightly = (rustup toolchain list) -match 'nightly'
    if (-not $hasNightly) {
        Write-Host 'Installing nightly toolchain (required for -Z rustdoc-map)...' -ForegroundColor Cyan
        rustup toolchain install nightly --profile minimal
    }

    # 2. Generate docs for our two crates only (--no-deps), mapping registry deps to
    #    docs.rs and path deps to local relative links.
    Write-Host 'Generating documentation...' -ForegroundColor Cyan
    cargo +nightly doc -Z rustdoc-map --no-deps --workspace `
        --config 'doc.extern-map.registries.crates-io="https://docs.rs/"'
    if ($LASTEXITCODE -ne 0) { throw "cargo doc failed with exit code $LASTEXITCODE" }

    if ($NoMirror) {
        Write-Host "Docs generated at $TargetDoc (mirror skipped)." -ForegroundColor Green
        return
    }

    # 3. Mirror target/doc -> docs/ (exact copy; /MIR prunes stale files).
    Write-Host "Mirroring $TargetDoc -> $DocsDir ..." -ForegroundColor Cyan
    robocopy $TargetDoc $DocsDir /MIR /NFL /NDL /NJH /NP /R:1 /W:1 | Out-Null
    # robocopy exit codes 0-7 indicate success; >=8 is a real failure.
    if ($LASTEXITCODE -ge 8) { throw "robocopy failed with exit code $LASTEXITCODE" }
    # robocopy uses non-zero success codes (e.g. 1/3 = files copied); reset so the
    # script's own exit code reflects success for callers/CI.
    $global:LASTEXITCODE = 0

    # 4. GitHub Pages helpers: a root redirect to the primary crate, and .nojekyll
    #    so Pages serves rustdoc's underscore-prefixed files verbatim.
    $redirect = @'
<!DOCTYPE html>
<html lang="en">
  <head>
    <meta charset="utf-8" />
    <meta http-equiv="refresh" content="0; url=babylon_native/index.html" />
    <link rel="canonical" href="babylon_native/index.html" />
    <title>babylon_native documentation</title>
  </head>
  <body>
    <p>Redirecting to <a href="babylon_native/index.html">babylon_native/index.html</a>&hellip;</p>
  </body>
</html>
'@
    Set-Content -Path (Join-Path $DocsDir 'index.html') -Value $redirect -NoNewline
    New-Item -Path (Join-Path $DocsDir '.nojekyll') -ItemType File -Force | Out-Null

    Write-Host "Documentation refreshed in $DocsDir." -ForegroundColor Green
}
finally {
    Pop-Location
}
