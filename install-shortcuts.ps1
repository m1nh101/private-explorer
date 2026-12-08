<#
.SYNOPSIS
  Create the Start Menu shortcut "Private Explorer", which opens the app
  (target\release\private-explorer.exe), so Windows Start search / Command Palette
  can run it. Closing the window stops the app, so there is no "Stop" shortcut any more
  (an old one is removed). Safe to re-run; run it again if the repo folder moves.

  Build the exe first:  .\run.ps1 -Mode release
#>
param([string]$Config = "config.toml")

$Root = $PSScriptRoot
$programs = [Environment]::GetFolderPath("Programs")   # %APPDATA%\Microsoft\Windows\Start Menu\Programs
$exe = Join-Path $Root "target\release\private-explorer.exe"
$configPath = if ([System.IO.Path]::IsPathRooted($Config)) { $Config } else { Join-Path $Root $Config }

if (-not (Test-Path $exe)) {
  Write-Host "warning: $exe does not exist yet. Build it with: .\run.ps1 -Mode release" -ForegroundColor Yellow
}

$shell = New-Object -ComObject WScript.Shell
$lnk = $shell.CreateShortcut((Join-Path $programs "Private Explorer.lnk"))
$lnk.TargetPath = $exe
$lnk.Arguments = if (Test-Path $configPath) { "--config `"$configPath`"" } else { "" }
$lnk.WorkingDirectory = $Root
$lnk.IconLocation = "$exe,0"
$lnk.Description = "Private Explorer"
$lnk.Save()
Write-Host "Created $(Join-Path $programs "Private Explorer.lnk")"

$old = Join-Path $programs "Stop Private Explorer.lnk"
if (Test-Path $old) {
  Remove-Item $old
  Write-Host "Removed $old (closing the window stops the app)"
}
