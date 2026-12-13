# Per-user removal. Keep all captures and the local library.
$ErrorActionPreference = 'Stop'
$dir = Join-Path $env:LOCALAPPDATA 'Programs\Snip'
$exe = Join-Path $dir 'snip.exe'
if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { throw 'Installed Snip executable is missing.' }
$running = @(Get-Process -Name snip -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe })
if ($running.Count) {
    Start-Process -FilePath $exe -ArgumentList '--quit' -WindowStyle Hidden -Wait
    $running | Wait-Process -Timeout 30 -ErrorAction SilentlyContinue
    if ($running | Where-Object { -not $_.HasExited }) { throw 'Snip is still finishing a recording. Retry after it closes.' }
}
$restore = Start-Process -FilePath $exe -ArgumentList '--restore-windows' -WindowStyle Hidden -Wait -PassThru
if ($restore.ExitCode -ne 0) { throw 'Could not restore Windows settings. Snip has been kept for retry.' }
Remove-Item -LiteralPath $exe
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'Snip.lnk'
if (Test-Path -LiteralPath $shortcut) { Remove-Item -LiteralPath $shortcut }
Remove-Item -LiteralPath 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Snip' -ErrorAction SilentlyContinue
$script = Join-Path $dir 'uninstall.ps1'
if (Test-Path -LiteralPath $script) { Remove-Item -LiteralPath $script }
if (-not (Get-ChildItem -LiteralPath $dir -Force)) { Remove-Item -LiteralPath $dir }
