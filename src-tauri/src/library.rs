//! The recent captures: an index (library.json) of the screenshots in %LOCALAPPDATA%\Snip\Screenshots and the
//! recordings in the recordings folder, with their thumbnails and where they were saved to.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Image,
    Video,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Capture {
    pub id: String,
    pub kind: Kind,
    pub path: String,
    pub thumb: Option<String>,
    pub created_ms: u64,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
    pub duration_ms: Option<u64>,
    pub fps: Option<u32>,
    pub audio_tracks: Option<Vec<String>>,
    #[serde(default)]
    pub saved_to: Vec<String>,
    /// An instant-replay clip (a video).
    #[serde(default)]
    pub clip: bool,
}

pub struct Library {
    file: PathBuf,
    pub items: Vec<Capture>,
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// "2026-11-18 14-03-22" in local time.
pub fn stamp() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let t = unsafe { GetLocalTime() };
    format!("{:04}-{:02}-{:02} {:02}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// `dir/base.ext`, or `dir/base (2).ext`, … when taken.
pub fn unique(dir: &Path, base: &str, ext: &str) -> PathBuf {
    let first = dir.join(format!("{base}.{ext}"));
    if !first.exists() {
        return first;
    }
    (2..10_000).map(|i| dir.join(format!("{base} ({i}).{ext}"))).find(|p| !p.exists()).unwrap_or(first)
}

/// Width and height from a PNG header.
pub fn png_size(path: &Path) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).ok()?;
    let mut b = [0u8; 24];
    f.read_exact(&mut b).ok()?;
    (&b[1..4] == b"PNG").then(|| (u32::from_be_bytes([b[16], b[17], b[18], b[19]]), u32::from_be_bytes([b[20], b[21], b[22], b[23]])))
}

impl Library {
    pub fn load(file: PathBuf, screenshots: &Path) -> Library {
        let items: Vec<Capture> = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let mut lib = Library { file, items };
        // Files removed outside Snip go; screenshots that were never indexed (a crash) come back.
        lib.items.retain(|c| Path::new(&c.path).is_file());
        if let Ok(rd) = std::fs::read_dir(screenshots) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().and_then(|x| x.to_str()) != Some("png") {
                    continue;
                }
                let ps = p.to_string_lossy().into_owned();
                if lib.items.iter().any(|c| c.path == ps) {
                    continue;
                }
                let meta = e.metadata().ok();
                let (w, h) = png_size(&p).unwrap_or((0, 0));
                lib.items.push(Capture {
                    id: p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
                    kind: Kind::Image,
                    path: ps,
                    thumb: None,
                    created_ms: meta
                        .as_ref()
                        .and_then(|m| m.modified().ok())
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_millis() as u64)
                        .unwrap_or(0),
                    width: w,
                    height: h,
                    bytes: meta.map(|m| m.len()).unwrap_or(0),
                    duration_ms: None,
                    fps: None,
                    audio_tracks: None,
                    saved_to: Vec::new(),
                    clip: false,
                });
            }
        }
        for c in &mut lib.items {
            if let Some(t) = &c.thumb {
                if !Path::new(t).exists() {
                    c.thumb = None;
                }
            }
            c.saved_to.retain(|s| Path::new(s).exists());
        }
        lib.sort();
        lib.save();
        lib
    }

    fn sort(&mut self) {
        self.items.sort_by(|a, b| b.created_ms.cmp(&a.created_ms));
    }

    pub fn save(&self) {
        let _ = self.persist();
    }

    pub fn persist(&self) -> std::io::Result<()> {
        let tmp = self.file.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(&self.items)?)?;
        std::fs::rename(&tmp, &self.file)
    }

    pub fn add(&mut self, c: Capture) {
        self.items.retain(|x| x.id != c.id);
        self.items.push(c);
        self.sort();
        self.save();
    }

    pub fn get(&self, id: &str) -> Option<&Capture> {
        self.items.iter().find(|c| c.id == id)
    }

    /// Unique id for a new capture.
    pub fn new_id(&self, base: &str) -> String {
        if self.get(base).is_none() {
            return base.to_string();
        }
        (2..10_000).map(|i| format!("{base} ({i})")).find(|id| self.get(id).is_none()).unwrap_or_else(|| base.to_string())
    }

    /// A failed or skipped move leaves the original capture and its metadata intact.
    pub fn remove_recycled(&mut self, paths: &[String]) -> Vec<Capture> {
        let requested: std::collections::HashSet<_> = paths.iter().collect();
        let (gone, keep): (Vec<_>, Vec<_>) = self.items.drain(..).partition(|c| {
            requested.contains(&c.path) && matches!(Path::new(&c.path).try_exists(), Ok(false))
        });
        self.items = keep;
        if !gone.is_empty() {
            self.save();
        }
        gone
    }

    pub fn mark_saved(&mut self, id: &str, to: String) {
        if let Some(c) = self.items.iter_mut().find(|c| c.id == id) {
            if !c.saved_to.contains(&to) {
                c.saved_to.push(to);
            }
        }
        self.save();
    }

    pub fn update_video_tracks(&mut self, id: &str, audio_tracks: Vec<String>, bytes: u64) -> Option<Capture> {
        let updated = if let Some(c) = self.items.iter_mut().find(|c| c.id == id) {
            c.audio_tracks = Some(audio_tracks);
            c.bytes = bytes;
            Some(c.clone())
        } else {
            None
        };
        if updated.is_some() {
            self.save();
        }
        updated
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cap(id: &str, t: u64, path: &Path) -> Capture {
        Capture {
            id: id.into(),
            kind: Kind::Image,
            path: path.to_string_lossy().into_owned(),
            thumb: None,
            created_ms: t,
            width: 1,
            height: 1,
            bytes: 1,
            duration_ms: None,
            fps: None,
            audio_tracks: None,
            saved_to: vec![],
            clip: false,
        }
    }

    #[test]
    fn index_round_trip_sorting_and_cleanup() {
        let dir = std::env::temp_dir().join(format!("snip-lib-{}", std::process::id()));
        let shots = dir.join("Screenshots");
        std::fs::create_dir_all(&shots).unwrap();
        let a = shots.join("a.png");
        let b = shots.join("b.png");
        std::fs::write(&a, b"x").unwrap();
        std::fs::write(&b, b"x").unwrap();
        let file = dir.join("library.json");
        {
            let mut lib = Library { file: file.clone(), items: vec![] };
            lib.add(cap("a", 1, &a));
            lib.add(cap("b", 2, &b));
            lib.add(cap("gone", 3, &dir.join("missing.png")));
            assert_eq!(lib.items[0].id, "gone");
            assert_eq!(lib.new_id("a"), "a (2)");
        }
        let mut lib = Library::load(file.clone(), &shots);
        assert_eq!(lib.items.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), vec!["b", "a"]);
        let requested = [a.to_string_lossy().into_owned(), b.to_string_lossy().into_owned()];
        assert!(lib.remove_recycled(&requested).is_empty());
        assert_eq!(lib.items.len(), 2);
        std::fs::remove_file(&a).unwrap();
        let gone = lib.remove_recycled(&requested);
        assert_eq!(gone.len(), 1);
        assert_eq!(gone[0].id, "a");
        assert!(lib.get("b").is_some());
        // an un-indexed screenshot is picked up again
        let c = shots.join("c.png");
        std::fs::write(&c, b"x").unwrap();
        let lib = Library::load(file, &shots);
        assert!(lib.get("c").is_some() && lib.get("b").is_some() && lib.get("a").is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unique_names() {
        let dir = std::env::temp_dir().join(format!("snip-uniq-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Snip.png"), b"x").unwrap();
        assert_eq!(unique(&dir, "Snip", "png"), dir.join("Snip (2).png"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
