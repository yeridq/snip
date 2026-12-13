# Installs or updates Snip for the current user (no admin):
#   copies target\release\snip.exe to %LOCALAPPDATA%\Programs\Snip, adds a Start menu shortcut and starts it.
# Snip itself registers "start with Windows" and the ms-screenclip: handler when it runs.
#
#   powershell -ExecutionPolicy Bypass -File scripts\install.ps1 [-NoStart]
param([switch]$NoStart)
$ErrorActionPreference = 'Stop'

$src = Join-Path $PSScriptRoot '..\target\release\snip.exe'
if (-not (Test-Path -LiteralPath $src -PathType Leaf)) { throw 'Build the release version of Snip first (see README).' }
$dir = Join-Path $env:LOCALAPPDATA 'Programs\Snip'
$dst = Join-Path $dir 'snip.exe'
New-Item -ItemType Directory -Force $dir | Out-Null

# Ask a running copy to quit cleanly (it finishes a recording first), then wait until every handle is gone.
$running = @(Get-Process snip -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $dst })
if ($running.Count -gt 0) {
    $quitter = Start-Process $dst -ArgumentList '--quit' -PassThru
    $running | Wait-Process -Timeout 15 -ErrorAction SilentlyContinue
    $quitter | Wait-Process -Timeout 5 -ErrorAction SilentlyContinue
    $left = @(Get-Process snip -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $dst })
    if ($left.Count -gt 0) {
        $left | Stop-Process -Force -ErrorAction SilentlyContinue
        $left | Wait-Process -Timeout 5 -ErrorAction SilentlyContinue
    }
}
for ($i = 0; $i -lt 15; $i++) {
    try {
        Copy-Item $src $dst -Force
        break
    } catch {
        if ($i -eq 14) { throw }
        Start-Sleep -Milliseconds 200
    }
}

$lnk = Join-Path ([Environment]::GetFolderPath('Programs')) 'Snip.lnk'
$shell = New-Object -ComObject WScript.Shell
$s = $shell.CreateShortcut($lnk)
$s.TargetPath = $dst
$s.WorkingDirectory = $dir
$s.Description = 'Snip - screenshots and screen recording'
$s.Save()

$uninstall = Join-Path $dir 'uninstall.ps1'
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'uninstall.ps1') -Destination $uninstall -Force
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Snip'
New-Item -Path $key -Force | Out-Null
Set-ItemProperty -LiteralPath $key -Name DisplayName -Value 'Snip'
Set-ItemProperty -LiteralPath $key -Name DisplayIcon -Value $dst
Set-ItemProperty -LiteralPath $key -Name UninstallString -Value ('powershell.exe -NoProfile -ExecutionPolicy Bypass -File "' + $uninstall + '"')

if (-not $NoStart) { Start-Process $dst -ArgumentList '--background' }
Write-Host "Snip installed to $dst"
