# Build Xade in release mode and pack Xade-windows-x86_64.zip into -Dest (default: .\dist).
# The archive holds xade.exe and shell\bash.exe; scripts/install.ps1 unpacks it. With -Install, nothing is kept in
# .\dist: the build is installed like the release one (%LOCALAPPDATA%\Programs\Xade, a Start Menu
# shortcut, the user PATH), the Windows twin of bundle-linux.sh --install.
# Needs cargo with the MSVC toolchain (Visual Studio Build Tools, "Desktop development with C++") and Go (pinned in CI by shell-win/go.mod).
param(
  [string]$Dest = '',
  [switch]$Install
)
$ErrorActionPreference = 'Stop'

$Root = Split-Path -Parent $PSScriptRoot
if ($Install) {
  $DestDir = Join-Path ([IO.Path]::GetTempPath()) ("xade-" + [Guid]::NewGuid().ToString('N'))
} elseif ($Dest) {
  $DestDir = $Dest
} else {
  $DestDir = Join-Path $Root 'dist'
}
$Archive = Join-Path $DestDir 'Xade-windows-x86_64.zip'

if (-not (Get-Command go -ErrorAction SilentlyContinue)) { throw 'Go is required to build shell-win' }

Write-Host 'Building xade (release)...'
cargo build --release -p xade --manifest-path (Join-Path $Root 'Cargo.toml')
if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }

Write-Host 'Building shell-win (Go)...'
$ShellDir = Join-Path $Root 'target\release\shell'
New-Item -ItemType Directory -Force -Path $ShellDir | Out-Null
$PrevCgo = $env:CGO_ENABLED
$PrevGoos = $env:GOOS
$PrevGoarch = $env:GOARCH
try {
  $env:CGO_ENABLED = '0'
  $env:GOOS = 'windows'
  $env:GOARCH = 'amd64'
  Push-Location (Join-Path $Root 'shell-win')
  try {
    & go build -trimpath -ldflags "-s -w" -o (Join-Path $ShellDir 'bash.exe') .
    if ($LASTEXITCODE -ne 0) { throw 'go build failed' }
  } finally { Pop-Location }
} finally {
  if ($null -eq $PrevCgo) { Remove-Item Env:CGO_ENABLED -ErrorAction SilentlyContinue } else { $env:CGO_ENABLED = $PrevCgo }
  if ($null -eq $PrevGoos) { Remove-Item Env:GOOS -ErrorAction SilentlyContinue } else { $env:GOOS = $PrevGoos }
  if ($null -eq $PrevGoarch) { Remove-Item Env:GOARCH -ErrorAction SilentlyContinue } else { $env:GOARCH = $PrevGoarch }
}

New-Item -ItemType Directory -Force -Path $DestDir | Out-Null
if (Test-Path $Archive) { Remove-Item -Force $Archive }
Write-Host "Assembling $Archive..."
$Stage = Join-Path ([IO.Path]::GetTempPath()) ("xade-win-" + [Guid]::NewGuid().ToString('N'))
try {
  New-Item -ItemType Directory -Force -Path (Join-Path $Stage 'shell') | Out-Null
  Copy-Item -Force (Join-Path $Root 'target\release\xade.exe') (Join-Path $Stage 'xade.exe')
  Copy-Item -Force (Join-Path $ShellDir 'bash.exe') (Join-Path $Stage 'shell\bash.exe')
  Copy-Item -Force (Join-Path $Root 'LICENSE') (Join-Path $Stage 'LICENSE')
  Copy-Item -Force (Join-Path $Root 'THIRD_PARTY_NOTICES.md') (Join-Path $Stage 'THIRD_PARTY_NOTICES.md')
  Compress-Archive -Path (Join-Path $Stage 'xade.exe'), (Join-Path $Stage 'shell'), (Join-Path $Stage 'LICENSE'), (Join-Path $Stage 'THIRD_PARTY_NOTICES.md') -DestinationPath $Archive
} finally {
  Remove-Item -Recurse -Force $Stage -ErrorAction SilentlyContinue
}
Write-Host "Wrote $Archive"

if ($Install) {
  $prevUrl = $env:XADE_ASSET_URL
  try {
    $env:XADE_ASSET_URL = ([Uri]$Archive).AbsoluteUri
    & (Join-Path $PSScriptRoot 'install.ps1')
  } finally {
    if ($null -eq $prevUrl) {
      Remove-Item Env:XADE_ASSET_URL -ErrorAction SilentlyContinue
    } else {
      $env:XADE_ASSET_URL = $prevUrl
    }
    Remove-Item -Recurse -Force $DestDir -ErrorAction SilentlyContinue
  }
}
