# Install or update Xade from the newest GitHub release that has the Windows build (platforms are
# attached to a release at different times): unpacks xade.exe and shell\bash.exe into
# %LOCALAPPDATA%\Programs\Xade, adds a Start Menu shortcut and puts the folder on the user PATH.
#   irm https://raw.githubusercontent.com/juliomatcom/xade-code/main/scripts/install.ps1 | iex
# Test overrides: XADE_ASSET_URL (e.g. a file:// zip), XADE_APP_DIR (install dir).
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

function Fail($msg) { Write-Error "xade install: $msg"; exit 1 }

if (-not [Environment]::Is64BitOperatingSystem -or $env:PROCESSOR_ARCHITECTURE -eq 'ARM64' -or $env:PROCESSOR_ARCHITEW6432 -eq 'ARM64') {
  Fail 'unsupported platform (supported: Windows x86_64)'
}

$asset = 'Xade-windows-x86_64.zip'
$url = if ($env:XADE_ASSET_URL) { $env:XADE_ASSET_URL } else { "https://github.com/juliomatcom/xade-code/releases/latest/download/$asset" }
$appDir = if ($env:XADE_APP_DIR) { $env:XADE_APP_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\Xade' }

$tmp = Join-Path ([IO.Path]::GetTempPath()) ("xade-install-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
try {
  Write-Host "Downloading $url"
  $zip = Join-Path $tmp $asset
  try {
    $uri = [Uri]$url
    if ($uri.IsFile) {
      Copy-Item -Force -Path $uri.LocalPath -Destination $zip
    } else {
      Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $zip
    }
  } catch {
    $status = if ($_.Exception.Response) { [int]$_.Exception.Response.StatusCode } else { 0 }
    if ($status -ne 404 -or $env:XADE_ASSET_URL) { Fail "download failed: $url" }
    try {
      # Newest first; assigned before looping so Windows PowerShell 5.1 unrolls the array.
      $releases = Invoke-RestMethod -UseBasicParsing -Uri 'https://api.github.com/repos/juliomatcom/xade-code/releases?per_page=30'
      $url = $releases | Where-Object { -not $_.prerelease } | ForEach-Object { $_.assets } |
        Where-Object { $_.name -eq $asset } | Select-Object -First 1 -ExpandProperty browser_download_url
      if (-not $url) { Fail "no release with $asset found" }
      Write-Host "The latest release has no $asset yet; downloading $url"
      Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $zip
    } catch { Fail "download failed: $_" }
  }
  Expand-Archive -Path $zip -DestinationPath (Join-Path $tmp 'x') -Force
  $exe = Join-Path $tmp 'x\xade.exe'
  if (-not (Test-Path $exe)) { Fail "xade.exe not found in $asset" }

  New-Item -ItemType Directory -Force -Path $appDir | Out-Null
  $target = Join-Path $appDir 'xade.exe'
  $old = $null
  # A running copy cannot be overwritten but can be renamed, so an update works while Xade is open.
  if (Test-Path $target) {
    $old = "$target.old"
    Remove-Item -Force $old -ErrorAction SilentlyContinue
    Move-Item -Force $target $old
  }
  try {
    Copy-Item -Force -ErrorAction Stop $exe $target
  } catch {
    # Put the old copy back so a failed install leaves a working Xade.
    if ($old -and (Test-Path $old)) { Move-Item -Force $old $target -ErrorAction SilentlyContinue }
    Fail "could not install xade.exe to $appDir"
  }
  Remove-Item -Force "$target.old" -ErrorAction SilentlyContinue
  Write-Host "Installed $target"

  $shellSrc = Join-Path $tmp 'x\shell'
  $shellExe = Join-Path $shellSrc 'bash.exe'
  if (Test-Path $shellExe) {
    $shellDir = Join-Path $appDir 'shell'
    New-Item -ItemType Directory -Force -Path $shellDir | Out-Null
    $shellTarget = Join-Path $shellDir 'bash.exe'
    $shellOld = "$shellTarget.old"
    Remove-Item -Force $shellOld -ErrorAction SilentlyContinue
    if (Test-Path $shellTarget) { Move-Item -Force $shellTarget $shellOld }
    try {
      Copy-Item -Force -ErrorAction Stop $shellExe $shellTarget
    } catch {
      if ($shellOld -and (Test-Path $shellOld)) { Move-Item -Force $shellOld $shellTarget -ErrorAction SilentlyContinue }
      Fail "could not install shell\bash.exe to $appDir"
    }
    Remove-Item -Force $shellOld -ErrorAction SilentlyContinue
    Write-Host "Installed $shellTarget"
  }
  foreach ($doc in 'LICENSE', 'THIRD_PARTY_NOTICES.md') {
    $srcDoc = Join-Path $tmp ('x\' + $doc)
    if (Test-Path $srcDoc) { Copy-Item -Force -ErrorAction Stop $srcDoc (Join-Path $appDir $doc) }
  }

  $programs = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'
  $shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path $programs 'Xade.lnk'))
  $shortcut.TargetPath = $target
  $shortcut.WorkingDirectory = $appDir
  $shortcut.Save()
  Write-Host 'Added a Start Menu shortcut'

  $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
  if (-not $userPath) { $userPath = '' }
  if (($userPath -split ';') -notcontains $appDir) {
    [Environment]::SetEnvironmentVariable('Path', ($userPath.TrimEnd(';') + ';' + $appDir).TrimStart(';'), 'User')
    Write-Host "Added $appDir to your PATH; open a new terminal to run ``xade``."
  }
  Write-Host 'Done. Try: xade --help'
} finally {
  Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
