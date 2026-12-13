# Per-user removal. Keep all captures and the local library.
# Windows Installed apps runs this file directly. The app embeds it and passes its live process.
param([System.Diagnostics.Process]$SnipProcess)
$ErrorActionPreference = 'Stop'
$dir = Join-Path $env:LOCALAPPDATA 'Programs\Snip'
$installed = Join-Path $dir 'snip.exe'
$exe = $installed

try {
    if ($SnipProcess) {
        $exe = $SnipProcess.Path
        if (-not $exe -or -not (Test-Path -LiteralPath $exe -PathType Leaf)) { throw 'Cannot locate Snip.' }
        [Console]::WriteLine('ready')
        if (-not $SnipProcess.WaitForExit(30000)) { throw 'Snip is still running. Retry after it closes.' }
    } else {
        if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { throw 'Installed Snip executable is missing.' }
        $running = @(Get-Process -Name snip -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe })
        if ($running.Count) {
            $quitter = Start-Process -FilePath $exe -ArgumentList '--quit' -WindowStyle Hidden -PassThru
            if (-not $quitter.WaitForExit(30000)) { throw 'Snip did not respond. Close it and try again.' }
            $running | Wait-Process -Timeout 30 -ErrorAction SilentlyContinue
            if ($running | Where-Object { -not $_.HasExited }) { throw 'Snip is still finishing a recording. Retry after it closes.' }
        }
    }

    $restore = Start-Process -FilePath $exe -ArgumentList '--restore-windows' -WindowStyle Hidden -Wait -PassThru
    if ($restore.ExitCode -ne 0) { throw 'Could not restore Windows settings. Snip has been kept for retry.' }

    # A portable copy can sit beside unrelated files or a separate installation.
    if ($exe -eq $installed) {
        $shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'Snip.lnk'
        if (Test-Path -LiteralPath $shortcut -PathType Leaf) {
            $shell = New-Object -ComObject WScript.Shell
            if ($shell.CreateShortcut($shortcut).TargetPath -eq $exe) { Remove-Item -LiteralPath $shortcut }
        }
        $key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Snip'
        if (Test-Path -LiteralPath $key) { Remove-Item -LiteralPath $key }
        $script = Join-Path $dir 'uninstall.ps1'
        if (Test-Path -LiteralPath $script -PathType Leaf) { Remove-Item -LiteralPath $script }
    }
    Remove-Item -LiteralPath $exe
    if ($exe -eq $installed -and -not (Get-ChildItem -LiteralPath $dir -Force)) {
        [System.IO.Directory]::Delete($dir)
    }
} catch {
    Add-Type -AssemblyName System.Windows.Forms
    [void][System.Windows.Forms.MessageBox]::Show($_.Exception.Message, 'Snip uninstall failed', 'OK', 'Error')
    exit 1
}
