//! Stable GitHub releases only. The webview can request a version, never a URL or a file.
use crate::{App, Ev};
use reqwest::blocking::{Client, RequestBuilder};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
    process::Command,
    sync::{atomic::Ordering, mpsc, Arc},
    time::Duration,
};
use tempfile::TempPath;

const RELEASES: &str = "https://api.github.com/repos/yeridq/snip/releases";
const CURRENT: &str = env!("CARGO_PKG_VERSION");
const NETWORK: &str = "Couldn’t check for updates. Check your internet connection and try again.";
const DOWNLOAD: &str = "Couldn’t download the update. Please try again.";
const INSTALL: &str = "Couldn’t install the update. Check your free disk space and try again.";
const MAX_SIZE: u64 = 128 * 1024 * 1024;

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    id: u64,
    name: String,
    size: u64,
    digest: Option<String>,
}

impl Release {
    fn newer(self, current: &str) -> Option<(String, Asset)> {
        let v = Version::parse(self.tag_name.strip_prefix('v').unwrap_or(&self.tag_name)).ok()?;
        if self.draft
            || self.prerelease
            || !v.pre.is_empty()
            || v.cmp_precedence(&Version::parse(current).ok()?).is_le()
        {
            return None;
        }
        let asset = self.assets.into_iter().find(|a| {
            a.name == "snip.exe"
                && (1..=MAX_SIZE).contains(&a.size)
                && a.digest
                    .as_deref()
                    .and_then(|d| d.strip_prefix("sha256:"))
                    .is_some_and(|d| d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit()))
        })?;
        Some((v.to_string(), asset))
    }
}

struct GitHub {
    client: Client,
}

impl GitHub {
    fn connect() -> Result<Self, String> {
        let client = Client::builder()
            .user_agent(concat!("Snip/", env!("CARGO_PKG_VERSION")))
            .https_only(true)
            .connect_timeout(Duration::from_secs(8))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| NETWORK)?;
        Ok(Self { client })
    }

    fn get(&self, path: &str) -> RequestBuilder {
        self.client.get(format!("{RELEASES}{path}"))
    }

    fn latest(&self) -> Result<Option<Release>, String> {
        let response = self
            .get("/latest")
            .timeout(Duration::from_secs(15))
            .send()
            .map_err(|_| NETWORK)?;
        match response.status().as_u16() {
            200 => serde_json::from_reader(response.take(2 * 1024 * 1024)).map(Some).map_err(|_| NETWORK.into()),
            404 => Ok(None),
            _ => Err(NETWORK.into()),
        }
    }

    fn download(&self, asset: &Asset, dir: &Path) -> Result<TempPath, String> {
        let timeout = Duration::from_secs(120);
        let mut response = self
            .get(&format!("/assets/{}", asset.id))
            .header("Accept", "application/octet-stream")
            .timeout(timeout)
            .send()
            .map_err(|_| DOWNLOAD)?;
        // Only follow GitHub release redirects to its HTTPS asset storage.
        if response.status().is_redirection() {
            let url = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or(DOWNLOAD)?;
            let location = reqwest::Url::parse(url).map_err(|_| DOWNLOAD)?;
            if !location
                .host_str()
                .is_some_and(|host| host.ends_with(".githubusercontent.com"))
            {
                return Err(DOWNLOAD.into());
            }
            response = self
                .client
                .get(location)
                .timeout(timeout)
                .send()
                .map_err(|_| DOWNLOAD)?;
        }
        if !response.status().is_success() {
            return Err(DOWNLOAD.into());
        }
        stage(response, asset, dir)
    }
}

fn stage(response: impl Read, asset: &Asset, dir: &Path) -> Result<TempPath, String> {
    let mut file = tempfile::Builder::new()
        .prefix(".snip-update-")
        .tempfile_in(dir)
        .map_err(|_| INSTALL)?;
    let mut hash = Sha256::new();
    let mut reader = response.take(asset.size + 1);
    let mut buf = [0u8; 64 * 1024];
    let mut signature = [0; 2];
    reader.read_exact(&mut signature).map_err(|_| DOWNLOAD)?;
    if signature != *b"MZ" {
        return Err("This update won’t run on Windows. Keep using your current version.".into());
    }
    file.write_all(&signature).map_err(|_| INSTALL)?;
    hash.update(signature);
    let mut size = 2;
    loop {
        let n = reader.read(&mut buf).map_err(|_| DOWNLOAD)?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|_| INSTALL)?;
        hash.update(&buf[..n]);
        size += n as u64;
    }
    let mut digest = String::from("sha256:");
    for byte in hash.finalize() {
        use std::fmt::Write;
        write!(digest, "{byte:02x}").unwrap();
    }
    if size != asset.size || asset.digest.as_ref() != Some(&digest) {
        return Err("Snip couldn’t verify the update. Your version hasn’t changed. Try again later.".into());
    }
    file.as_file().sync_all().map_err(|_| INSTALL)?;
    Ok(file.into_temp_path())
}

#[tauri::command]
pub async fn check_update() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        Ok(GitHub::connect()?.latest()?.and_then(|r| r.newer(CURRENT)).map(|(version, _)| version))
    })
    .await
    .map_err(|_| NETWORK)?
}

fn idle(app: &App) -> Result<(), String> {
    if app.recording.lock().is_some()
        || app.recording_starting.load(Ordering::Acquire)
        || app.recording_stopping.load(Ordering::Acquire)
        || app.replay_saving.load(Ordering::Acquire)
        || app.restore_window.load(Ordering::Acquire)
    {
        return Err("Finish recording or saving your capture before updating.".into());
    }
    Ok(())
}

#[tauri::command]
pub async fn install_update(app: tauri::State<'_, Arc<App>>, version: String) -> Result<(), String> {
    if !cfg!(feature = "custom-protocol") {
        return Err("Open the installed version of Snip to update it.".into());
    }
    let app = app.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        idle(&app)?;
        let github = GitHub::connect()?;
        let (_, asset) = github
            .latest()?
            .and_then(|r| r.newer(CURRENT))
            .filter(|(v, _)| v == &version)
            .ok_or("A different version is now available. Check for updates again.")?;
        let exe = std::env::current_exe().map_err(|_| INSTALL)?;
        let file = github.download(&asset, exe.parent().ok_or(INSTALL)?)?;
        let (tx, rx) = mpsc::channel();
        app.send(Ev::InstallUpdate(file, tx));
        rx.recv().map_err(|_| INSTALL)?
    })
    .await
    .map_err(|_| INSTALL)?
}

pub(super) fn apply(app: &App, file: TempPath) -> Result<(), String> {
    // A recording may have started during the download. This runs on the capture worker.
    idle(app)?;
    let exe = std::env::current_exe().map_err(|_| INSTALL)?;
    replace_and_start(&exe, file).map_err(|_| INSTALL.into())
}

fn replace_and_start(exe: &Path, file: TempPath) -> std::io::Result<()> {
    let pid = std::process::id().to_string();
    let backup = exe.with_extension(format!("exe.{pid}.old"));
    // On Windows a running executable can be renamed, but not overwritten.
    fs::rename(exe, &backup)?;
    if let Err(e) = file.persist_noclobber(exe) {
        fs::rename(backup, exe)?;
        return Err(e.error);
    }
    if let Err(e) = Command::new(exe).args(["--updated", &pid]).spawn() {
        fs::remove_file(exe)?;
        fs::rename(backup, exe)?;
        return Err(e);
    }
    Ok(())
}

pub(super) fn finish_restart() {
    use windows::Win32::{
        Foundation::CloseHandle,
        System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE},
    };
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some("--updated") {
        return;
    }
    let Some(pid) = args.next().and_then(|s| s.parse::<u32>().ok()) else {
        return;
    };
    // Wait for the old tray instance to release its single-instance lock and capture devices.
    unsafe {
        if let Ok(parent) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            WaitForSingleObject(parent, 30_000);
            let _ = CloseHandle(parent);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let _ = fs::remove_file(exe.with_extension(format!("exe.{pid}.old")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str) -> Release {
        let data = b"MZsnip";
        Release {
            tag_name: tag.into(),
            draft: false,
            prerelease: false,
            assets: vec![Asset {
                id: 1,
                name: "snip.exe".into(),
                size: data.len() as u64,
                digest: Some("sha256:91a042de78373938ca41641b6e381a76ea26d4fb4151eaa8dacacf67a8c26bc1".into()),
            }],
        }
    }

    #[test]
    fn public_releases_do_not_require_a_github_login() {
        let github = GitHub::connect().unwrap();
        for path in ["/latest", "/assets/123"] {
            let req = github.get(path).build().unwrap();
            assert_eq!(req.url().as_str(), format!("https://api.github.com/repos/yeridq/snip/releases{path}"));
            assert!(!req.headers().contains_key(reqwest::header::AUTHORIZATION));
        }
    }

    #[test]
    fn only_newer_stable_releases() {
        assert_eq!(release("v0.10.0").newer("0.9.9").unwrap().0, "0.10.0");
        for tag in ["0.9.9", "v0.9.8", "v0.9.9+build", "v0.10.0-beta.1", "main", "vv1.0.0"] {
            assert!(release(tag).newer("0.9.9").is_none(), "{tag}");
        }
        assert!(Release {
            draft: true,
            ..release("1.0.0")
        }
        .newer("0.9.9")
        .is_none());
        assert!(Release {
            prerelease: true,
            ..release("1.0.0")
        }
        .newer("0.9.9")
        .is_none());
    }

    #[test]
    fn requires_expected_asset_and_hash() {
        let mut r = release("v1.0.0");
        r.assets[0].name = "source.zip".into();
        assert!(r.newer(CURRENT).is_none());
        let mut r = release("v1.0.0");
        r.assets[0].digest = None;
        assert!(r.newer(CURRENT).is_none());
        let mut r = release("v1.0.0");
        r.assets[0].size = MAX_SIZE + 1;
        assert!(r.newer(CURRENT).is_none());
    }

    #[test]
    fn rejects_truncated_modified_and_oversized_downloads() {
        let dir = tempfile::tempdir().unwrap();
        let asset = release("v1.0.0").assets.pop().unwrap();
        for data in [b"MZ".as_slice(), b"MZbad!", b"MZsnip+", b"nope!!"] {
            assert!(stage(data, &asset, dir.path()).is_err());
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        let file = stage(b"MZsnip".as_slice(), &asset, dir.path()).unwrap();
        assert_eq!(fs::read(file).unwrap(), b"MZsnip");
    }

    #[test]
    fn failed_replacement_restores_original() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("snip.exe");
        fs::write(&exe, b"original").unwrap();
        let missing = tempfile::NamedTempFile::new_in(dir.path()).unwrap().into_temp_path();
        fs::remove_file(&missing).unwrap();
        assert!(replace_and_start(&exe, missing).is_err());
        assert_eq!(fs::read(exe).unwrap(), b"original");
    }

    #[test]
    #[ignore = "uses live GitHub releases and downloads the latest build without launching it"]
    fn verify_published_release() {
        let github = GitHub::connect().unwrap();
        let (version, asset) = github.latest().unwrap().unwrap().newer("0.0.0").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let binary = github.download(&asset, dir.path()).unwrap();
        assert_eq!(fs::metadata(binary).unwrap().len(), asset.size);
        println!("Verified Snip {version} from GitHub, {} bytes", asset.size);
    }
}
