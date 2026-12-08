<#
.SYNOPSIS
  Build and run Private Explorer for a quick test. Stopping this script (Ctrl+C, closing
  the window, or an error) also stops the app.

.EXAMPLE
  .\run.ps1                              # debug build, run it
  .\run.ps1 -Mode release                # release build
  .\run.ps1 -Config C:\tmp\test.toml
#>
param(
  [ValidateSet("debug", "release")]
  [string]$Mode = "debug",
  [string]$Config = "config.toml"
)

$ErrorActionPreference = "Stop"
$Root = $PSScriptRoot
Set-Location $Root

function Invoke-Step([string]$Title, [scriptblock]$Cmd) {
  Write-Host "==> $Title" -ForegroundColor Cyan
  & $Cmd
  if ($LASTEXITCODE -ne 0) { throw "$Title failed (exit code $LASTEXITCODE)" }
}

# Job object with KILL_ON_JOB_CLOSE: if this PowerShell process dies in any way (even
# killed from Task Manager, when `finally` cannot run), Windows kills every child in the job.
if (-not ("PeJob" -as [type])) {
  Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class PeJob {
  [StructLayout(LayoutKind.Sequential)] struct BASIC { public long a, b; public uint LimitFlags; public UIntPtr c, d; public uint e; public UIntPtr f; public uint g, h; }
  [StructLayout(LayoutKind.Sequential)] struct IO { public ulong a, b, c, d, e, f; }
  [StructLayout(LayoutKind.Sequential)] struct EXT { public BASIC Basic; public IO Io; public UIntPtr p, q, r, s; }
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] static extern IntPtr CreateJobObject(IntPtr a, string n);
  [DllImport("kernel32.dll")] static extern bool SetInformationJobObject(IntPtr j, int c, ref EXT i, uint l);
  [DllImport("kernel32.dll")] static extern bool AssignProcessToJobObject(IntPtr j, IntPtr p);
  static IntPtr job = IntPtr.Zero;
  public static bool Add(IntPtr process) {
    if (job == IntPtr.Zero) {
      job = CreateJobObject(IntPtr.Zero, null);
      var info = new EXT();
      info.Basic.LimitFlags = 0x2000; // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
      SetInformationJobObject(job, 9, ref info, (uint)Marshal.SizeOf(typeof(EXT)));
    }
    return AssignProcessToJobObject(job, process);
  }
}
"@
}

function Start-Child([string]$File, [string[]]$Arguments) {
  $p = Start-Process -FilePath $File -ArgumentList $Arguments -NoNewWindow -PassThru
  if (-not [PeJob]::Add($p.Handle)) { Write-Host "warning: could not attach PID $($p.Id) to the job" -ForegroundColor Yellow }
  return $p
}

function Stop-Tree([System.Diagnostics.Process]$P) {
  if ($P -and -not $P.HasExited) {
    # /T = the whole process tree.
    & taskkill.exe /PID $P.Id /T /F 2>$null | Out-Null
  }
}

$exeName = "private-explorer"

# A running exe locks target\...\<exe>.exe and makes cargo build fail.
$targetDir = (Join-Path $Root "target").ToLower()
Get-Process $exeName -ErrorAction SilentlyContinue |
  Where-Object { $_.Path -and $_.Path.ToLower().StartsWith($targetDir) } |
  ForEach-Object {
    Write-Host "Stopping running instance (PID $($_.Id))" -ForegroundColor Yellow
    Stop-Process -Id $_.Id -Force
  }

$configPath = if ([System.IO.Path]::IsPathRooted($Config)) { $Config } else { Join-Path $Root $Config }
if (-not (Test-Path $configPath)) {
  Write-Host "Config $configPath not found; the app will use its defaults." -ForegroundColor Yellow
}
$appArgs = @("--config", "`"$configPath`"")

$proc = $null
try {
  if ($Mode -eq "release") {
    Invoke-Step "cargo build --release" { cargo build --release }
  } else {
    Invoke-Step "cargo build" { cargo build }
  }
  $exe = Join-Path $Root "target\$Mode\$exeName.exe"
  # libmpv (video player), if present in desktop\vendor\mpv (see README).
  $mpv = Join-Path $Root "desktop\vendor\mpv\mpv-2.dll"
  if (Test-Path $mpv) { Copy-Item $mpv (Split-Path $exe) -Force }
  Write-Host "==> Running $exe (Ctrl+C to stop)" -ForegroundColor Cyan
  $proc = Start-Child $exe $appArgs
  while (-not $proc.HasExited) { Start-Sleep -Milliseconds 300 }
  Write-Host "Exited with code $($proc.ExitCode)" -ForegroundColor Yellow
}
finally {
  # Give the app a moment to shut down cleanly (commit the index, close the DB), then
  # force-kill what is left.
  $deadline = (Get-Date).AddSeconds(5)
  while ($proc -and -not $proc.HasExited -and (Get-Date) -lt $deadline) {
    Start-Sleep -Milliseconds 200
  }
  Stop-Tree $proc
  Write-Host "Stopped." -ForegroundColor Cyan
}
