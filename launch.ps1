<#
.SYNOPSIS
  Start the release server if it is not running (no build), then open the UI in Brave.
  Used by the "Private Explorer" Start Menu shortcut (see install-shortcuts.ps1).
  The server keeps running after the browser closes; stop it with stop.ps1.
#>
param([string]$Config = "config.toml")

$ErrorActionPreference = "Stop"
$Root = $PSScriptRoot
Add-Type -AssemblyName System.Windows.Forms

function Show-Error([string]$Msg) {
  [System.Windows.Forms.MessageBox]::Show($Msg, "Private Explorer", "OK", "Error") | Out-Null
  exit 1
}

$configPath = if ([System.IO.Path]::IsPathRooted($Config)) { $Config } else { Join-Path $Root $Config }
$bind = "127.0.0.1:7878"
if (Test-Path $configPath) {
  $m = Select-String -Path $configPath -Pattern '^\s*bind\s*=\s*["'']([^"'']+)["'']' | Select-Object -First 1
  if ($m) { $bind = $m.Matches[0].Groups[1].Value }
}
$url = "http://$bind/"

# Any HTTP answer from the public status route means the server is up.
function Test-Server {
  try {
    $req = [System.Net.WebRequest]::Create("${url}api/auth/status")
    $req.Proxy = $null
    $req.Timeout = 1000
    $req.GetResponse().Close()
    return $true
  } catch [System.Net.WebException] {
    if ($_.Exception.Response) { $_.Exception.Response.Close(); return $true }
    return $false
  }
}

if (-not (Test-Server)) {
  $exe = Join-Path $Root "target\release\private-explorer.exe"
  if (-not (Test-Path $exe)) {
    Show-Error "Release build not found:`n$exe`n`nBuild it first:  .\run.ps1 -Mode release"
  }
  $logDir = Join-Path $env:LOCALAPPDATA "PrivateExplorer\logs"
  New-Item -ItemType Directory -Force $logDir | Out-Null
  $out = Join-Path $logDir "server.out.log"
  $err = Join-Path $logDir "server.err.log"
  $exeArgs = @()
  if (Test-Path $configPath) { $exeArgs = @("--config", "`"$configPath`"") }
  $startParams = @{
    FilePath = $exe; WorkingDirectory = $Root; WindowStyle = "Hidden"; PassThru = $true
    RedirectStandardOutput = $out; RedirectStandardError = $err
  }
  if ($exeArgs) { $startParams.ArgumentList = $exeArgs }
  $proc = Start-Process @startParams

  # Startup may rebuild the search index, so allow some time.
  $deadline = (Get-Date).AddSeconds(30)
  while (-not (Test-Server)) {
    if ($proc.HasExited) { Show-Error "The server exited (code $($proc.ExitCode)).`nSee logs in:`n$logDir" }
    if ((Get-Date) -gt $deadline) { Show-Error "The server did not answer on $url within 30 s.`nSee logs in:`n$logDir" }
    Start-Sleep -Milliseconds 250
  }
}

# Open in Brave explicitly; the system default browser is left alone.
$brave = $null
foreach ($key in @(
    "HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\brave.exe",
    "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\brave.exe")) {
  $v = (Get-ItemProperty -Path $key -ErrorAction SilentlyContinue).'(default)'
  if ($v -and (Test-Path $v.Trim('"'))) { $brave = $v.Trim('"'); break }
}
if (-not $brave) {
  $brave = @(
    "$env:ProgramFiles\BraveSoftware\Brave-Browser\Application\brave.exe",
    "${env:ProgramFiles(x86)}\BraveSoftware\Brave-Browser\Application\brave.exe",
    "$env:LOCALAPPDATA\BraveSoftware\Brave-Browser\Application\brave.exe"
  ) | Where-Object { Test-Path $_ } | Select-Object -First 1
}
if (-not $brave) { Show-Error "Brave was not found. The server is running at $url" }
Start-Process -FilePath $brave -ArgumentList $url
