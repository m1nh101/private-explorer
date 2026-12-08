<#
.SYNOPSIS
  Stop Private Explorer instances started from this repo (target\debug or target\release).
  A hard kill is safe: SQLite is transactional and the search index is rebuilt at startup
  when it does not match the database. (Closing the window already stops the app cleanly.)
#>
$targetDir = (Join-Path $PSScriptRoot "target").ToLower()
Get-Process private-explorer -ErrorAction SilentlyContinue |
  Where-Object { $_.Path -and $_.Path.ToLower().StartsWith($targetDir) } |
  ForEach-Object { Stop-Process -Id $_.Id -Force }
