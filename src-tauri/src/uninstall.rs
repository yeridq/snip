//! Run the installed uninstaller from memory so standalone releases work too.
use crate::{App, Ev};
use std::{
    io::{BufRead, BufReader},
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{mpsc, Arc},
};

const FAILED: &str = "Couldn’t start the uninstaller. Check that Windows PowerShell is available.";

#[tauri::command]
pub async fn uninstall_snip(app: tauri::State<'_, Arc<App>>) -> Result<(), String> {
    if !cfg!(feature = "custom-protocol") {
        return Err("Open a release build of Snip to uninstall it.".into());
    }
    let (tx, rx) = mpsc::channel();
    app.send(Ev::Uninstall(tx));
    tauri::async_runtime::spawn_blocking(move || rx.recv())
        .await
        .map_err(|_| FAILED)?
        .map_err(|_| FAILED)?
}

pub(super) fn start() -> Result<(), String> {
    // The webview supplies neither a filename nor a command. The helper reads
    // the executable path from our live process before we release its handle.
    let script = format!(
        "& {{\n{}\n}} -SnipProcess (Get-Process -Id {} -ErrorAction Stop)",
        include_str!("../../scripts/uninstall.ps1"),
        std::process::id()
    );
    let powershell = PathBuf::from(std::env::var_os("SystemRoot").ok_or(FAILED)?)
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut child = Command::new(powershell)
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        // The Start menu shortcut uses the install directory as its working directory.
        .current_dir(std::env::temp_dir())
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| FAILED)?;
    let mut ready = String::new();
    BufReader::new(child.stdout.take().ok_or(FAILED)?)
        .read_line(&mut ready)
        .map_err(|_| FAILED)?;
    if ready.trim() != "ready" {
        return Err(FAILED.into());
    }
    Ok(())
}
