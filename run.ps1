<#
.SYNOPSIS
  Build and run Private Explorer for a quick test. Stopping this script (Ctrl+C, closing
  the window, or an error) also stops the program and every process it started.

.EXAMPLE
  .\run.ps1                              # debug: build UI + cargo build, run the exe
  .\run.ps1 -Mode release -Open          # release exe (UI embedded), open the browser
  .\run.ps1 -Mode dev                    # Vite dev server (:5173) + cargo run
  .\run.ps1 -SkipWeb -Config C:\tmp\test.toml
#>
param(
  [ValidateSet("debug", "release", "dev")]
  [string]$Mode = "debug",
  [string]$Config = "config.toml",
  [switch]$Open,
  [switch]$SkipWeb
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
    # /T = the whole process tree (npm -> node -> vite, cargo -> exe).
    & taskkill.exe /PID $P.Id /T /F 2>$null | Out-Null
  }
}

# A running exe locks target\...\private-explorer.exe and makes cargo build fail.
$targetDir = (Join-Path $Root "target").ToLower()
Get-Process private-explorer -ErrorAction SilentlyContinue |
  Where-Object { $_.Path -and $_.Path.ToLower().StartsWith($targetDir) } |
  ForEach-Object {
    Write-Host "Stopping running instance (PID $($_.Id))" -ForegroundColor Yellow
    Stop-Process -Id $_.Id -Force
  }

$configPath = if ([System.IO.Path]::IsPathRooted($Config)) { $Config } else { Join-Path $Root $Config }
if (-not (Test-Path $configPath)) {
  Write-Host "Config $configPath not found; the server will use its defaults." -ForegroundColor Yellow
}
$serverArgs = @("--config", "`"$configPath`"")
if ($Open -and $Mode -ne "dev") { $serverArgs += "--open" }

$procs = @()
try {
  switch ($Mode) {
    "dev" {
      Invoke-Step "cargo build" { cargo build }
      # Point the Vite proxy at the config's `bind` address (children inherit the env).
      $bind = "127.0.0.1:7878"
      if (Test-Path $configPath) {
        $m = Select-String -Path $configPath -Pattern '^\s*bind\s*=\s*["'']([^"'']+)["'']' | Select-Object -First 1
        if ($m) { $bind = $m.Matches[0].Groups[1].Value }
      }
      $env:PE_API = "http://$bind"
      Write-Host "==> Vite dev server on http://localhost:5173 (API proxied to the server)" -ForegroundColor Cyan
      $procs += Start-Child "cmd.exe" @("/c", "npm --prefix web run dev")
      $procs += Start-Child (Join-Path $Root "target\debug\private-explorer.exe") $serverArgs
      if ($Open) { Start-Process "http://localhost:5173" }
    }
    default {
      if (-not $SkipWeb) {
        if (-not (Test-Path (Join-Path $Root "web\node_modules"))) {
          Invoke-Step "npm install" { npm --prefix web install }
        }
        Invoke-Step "npm run build (web)" { npm --prefix web run build }
      }
      if ($Mode -eq "release") {
        Invoke-Step "cargo build --release" { cargo build --release }
      } else {
        Invoke-Step "cargo build" { cargo build }
      }
      $exe = Join-Path $Root "target\$Mode\private-explorer.exe"
      Write-Host "==> Running $exe (Ctrl+C to stop)" -ForegroundColor Cyan
      $procs += Start-Child $exe $serverArgs
    }
  }

  # Wait until any child exits (or Ctrl+C, which jumps to finally).
  while (-not ($procs | Where-Object { $_.HasExited })) {
    Start-Sleep -Milliseconds 300
  }
  $dead = $procs | Where-Object { $_.HasExited } | Select-Object -First 1
  Write-Host "Process $($dead.Id) exited with code $($dead.ExitCode)" -ForegroundColor Yellow
}
finally {
  # Children share this console, so Ctrl+C already reached them: give the server a moment
  # to shut down cleanly (commit the index, close the DB), then force-kill what is left.
  $deadline = (Get-Date).AddSeconds(5)
  while (($procs | Where-Object { -not $_.HasExited }) -and (Get-Date) -lt $deadline) {
    Start-Sleep -Milliseconds 200
  }
  foreach ($p in $procs) { Stop-Tree $p }
  Write-Host "Stopped." -ForegroundColor Cyan
}
