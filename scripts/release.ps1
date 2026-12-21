# Builds Xade-windows-x86_64.zip on this Windows machine and attaches it to the GitHub release
# v<version>, without CI. The first run creates the release, later runs add or replace the asset.
# Needs gh (logged in), cargo (MSVC toolchain), git, and a pushed HEAD.
# Usage: scripts\release.ps1 [-SkipChecks]
param([switch]$SkipChecks)
$ErrorActionPreference = 'Stop'

$Root = Split-Path -Parent $PSScriptRoot
Set-Location $Root

# Fails the script when a native command exits non-zero.
function Run {
  & $args[0] $args[1..($args.Count - 1)]
  if ($LASTEXITCODE -ne 0) { throw "failed: $($args -join ' ')" }
}

$Version = ((Select-String -Path 'apps\desktop\Cargo.toml' -Pattern '^version' | Select-Object -First 1).Line -split '"')[1]
$Tag = "v$Version"
$Sha = (git rev-parse HEAD).Trim()

if (git status --porcelain) { throw 'Working tree is not clean; commit or stash first.' }
Run git fetch -q origin main
git merge-base --is-ancestor $Sha origin/main
if ($LASTEXITCODE -ne 0) { throw "HEAD $Sha is not on origin/main; push it first." }

if (-not $SkipChecks) {
  Run cargo fmt --all --check
  Run cargo clippy --locked --workspace --all-targets -- -D warnings
  Run cargo test --locked --workspace
  Run cargo test --locked -p xade --test e2e
}

$Dist = Join-Path $Root 'dist'
if (Test-Path $Dist) { Remove-Item -Recurse -Force $Dist }
New-Item -ItemType Directory -Force -Path $Dist | Out-Null
& (Join-Path $PSScriptRoot 'bundle-windows.ps1') -Dest $Dist
$Asset = Join-Path $Dist 'Xade-windows-x86_64.zip'
if (-not (Test-Path $Asset)) { throw "Missing $Asset" }

# gh calls retry: a flaky network should not throw away a finished build.
function Retry([scriptblock]$Action) {
  foreach ($attempt in 1..5) {
    & $Action
    if ($LASTEXITCODE -eq 0) { return }
    Write-Warning "Attempt $attempt failed; retrying..."
    Start-Sleep -Seconds ($attempt * 5)
  }
  throw 'gh failed after 5 attempts'
}

# The release body, as scripts/release-notes.sh prints it: this version's CHANGELOG.md section,
# then a rule and the build note.
function ReleaseNotes([string]$Note) {
  $Lines = @()
  $On = $false
  foreach ($Line in [System.IO.File]::ReadAllLines((Join-Path $Root 'CHANGELOG.md'))) {
    if ($Line.StartsWith('## ')) { $On = ($Line -split '\s+')[1] -eq $Version; continue }
    if ($On) { $Lines += $Line }
  }
  $Notes = ($Lines -join "`n").Trim()
  if (-not $Notes) { throw "CHANGELOG.md has no notes for $Version" }
  $File = Join-Path $Dist 'release-notes.md'
  [System.IO.File]::WriteAllText($File, "$Notes`n`n---`n`n$Note`n")
  $File
}

gh release view $Tag *> $null
if ($LASTEXITCODE -eq 0) {
  Retry { gh release upload $Tag $Asset --clobber }
} else {
  $NotesFile = ReleaseNotes "Local build of $Sha. Unsigned: on Windows, SmartScreen > More info > Run anyway the first time."
  Retry {
    gh release create $Tag $Asset --target $Sha --title "Xade $Version" --notes-file $NotesFile
  }
}
Write-Host "Released $(Split-Path -Leaf $Asset) to $Tag"
