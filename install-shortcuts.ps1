<#
.SYNOPSIS
  Create Start Menu shortcuts "Private Explorer" (launch.ps1) and "Stop Private Explorer"
  (stop.ps1), so Windows Command Palette / Start search can run them. Safe to re-run;
  run it again if the repo folder moves.
#>
$Root = $PSScriptRoot
$programs = [Environment]::GetFolderPath("Programs")   # %APPDATA%\Microsoft\Windows\Start Menu\Programs
$shell = New-Object -ComObject WScript.Shell
$conhost = Join-Path $env:SystemRoot "System32\conhost.exe"
$imageres = Join-Path $env:SystemRoot "System32\imageres.dll"

function New-Shortcut([string]$Name, [string]$Script, [string]$Icon, [string]$Description) {
  $lnk = $shell.CreateShortcut((Join-Path $programs "$Name.lnk"))
  # Headless conhost: no console window flashes while the script runs.
  $lnk.TargetPath = $conhost
  $lnk.Arguments = "--headless powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$(Join-Path $Root $Script)`""
  $lnk.WorkingDirectory = $Root
  $lnk.IconLocation = $Icon
  $lnk.Description = $Description
  $lnk.Save()
  Write-Host "Created $(Join-Path $programs "$Name.lnk")"
}

New-Shortcut "Private Explorer" "launch.ps1" "$imageres,3" "Start the Private Explorer server if needed and open it in Brave"
New-Shortcut "Stop Private Explorer" "stop.ps1" "$imageres,93" "Stop the Private Explorer server"
