// Copyright (c) 2026 arumes31
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

//! internal/service/photo_store.go: collectors' own card photos on disk.
use std::{
    collections::HashSet,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, SystemTime},
};

/// PhotoStoreMaxBytes.
pub const MAX_BYTES: usize = 6 << 20;
const ERASED_SUFFIX: &str = ".deleted";
const MAX_STAGED: usize = 20;

pub type Result<T> = std::result::Result<T, String>;

#[derive(Default)]
pub struct PhotoStore {
    pub dir: String,
    erased: Mutex<HashSet<String>>,
}

/// The process-wide store (Go's Handler.Photos), from PORTFOLIO_PHOTO_STORE.
pub fn global() -> &'static PhotoStore {
    static STORE: OnceLock<PhotoStore> = OnceLock::new();
    STORE.get_or_init(|| PhotoStore::new(&std::env::var("PORTFOLIO_PHOTO_STORE").unwrap_or_else(|_| "data/card-photos".into())))
}

/// photoSegmentPattern: ^[A-Za-z0-9_-]{1,64}$
fn segment_ok(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn invalid_id<T>() -> Result<T> {
    Err("photo store: invalid identifier".into())
}

/// http.DetectContentType restricted to the image formats the store accepts.
pub fn image_extension(data: &[u8]) -> Result<&'static str> {
    if data.starts_with(b"\xFF\xD8\xFF") {
        Ok(".jpg")
    } else if data.starts_with(b"\x89PNG\x0D\x0A\x1A\x0A") {
        Ok(".png")
    } else if data.len() >= 14 && &data[..4] == b"RIFF" && &data[8..14] == b"WEBPVP" {
        Ok(".webp")
    } else {
        Err("photo store: unsupported image format".into())
    }
}

/// path.Clean for slash-separated paths.
fn clean(p: &str) -> String {
    let rooted = p.starts_with('/');
    let mut out: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if out.last().is_some_and(|l| *l != "..") {
                    out.pop();
                } else if !rooted {
                    out.push("..");
                }
            }
            s => out.push(s),
        }
    }
    let j = out.join("/");
    match (rooted, j.is_empty()) {
        (true, _) => format!("/{j}"),
        (false, true) => ".".into(),
        _ => j,
    }
}

fn err(e: io::Error) -> String {
    e.to_string()
}

/// Cancellation-safe rollback guard for photos moved aside during account deletion.
/// Restores moved directories on drop unless disarmed after the database commit succeeds;
/// keeps the trash directory intact if any restore fails so no photo is permanently lost.
pub struct RestoreGuard {
    moved: Vec<(PathBuf, PathBuf)>,
    trash: PathBuf,
    armed: bool,
}

impl RestoreGuard {
    pub fn disarm(&mut self) {
        self.armed = false;
    }

    pub fn restore(mut self) {
        self.restore_inner();
    }

    fn restore_inner(&mut self) {
        if !self.armed {
            return;
        }
        self.armed = false;
        let all_ok = undo_moves(&self.moved);
        if all_ok && !self.trash.as_os_str().is_empty() {
            let _ = remove_all(&self.trash);
        }
    }
}

impl Drop for RestoreGuard {
    fn drop(&mut self) {
        self.restore_inner();
    }
}

fn undo_moves(moved: &[(PathBuf, PathBuf)]) -> bool {
    let mut all_ok = true;
    for (from, to) in moved {
        if let Err(e) = restore_dir(to, from) {
            all_ok = false;
            crate::log::error("Photo store: failed to restore trashed photos", &[("from", &from.to_string_lossy()), ("error", &e)]);
        }
    }
    all_ok
}

impl PhotoStore {
    /// NewPhotoStore: a blank directory (or one that cannot be created) disables the store.
    pub fn new(dir: &str) -> PhotoStore {
        let t = dir.trim();
        if t.is_empty() || fs::create_dir_all(t).is_err() {
            return PhotoStore::default();
        }
        if let Ok(rd) = fs::read_dir(Path::new(t).join("trash")) {
            for e in rd.flatten() {
                if e.file_name().to_string_lossy().ends_with(ERASED_SUFFIX) {
                    let _ = fs::remove_dir_all(e.path()).or_else(|_| fs::remove_file(e.path()));
                }
            }
        }
        PhotoStore { dir: t.to_string(), ..Default::default() }
    }

    pub fn enabled(&self) -> bool {
        !self.dir.trim().is_empty()
    }

    fn join(&self, parts: &[&str]) -> PathBuf {
        parts.iter().fold(PathBuf::from(&self.dir), |p, s| p.join(s))
    }

    /// Path resolves a stored relative path, refusing anything outside Dir.
    pub fn path(&self, relative: &str) -> Result<PathBuf> {
        if !self.enabled() {
            return Err("photo store: disabled".into());
        }
        let c = clean(relative.trim());
        if c.is_empty() || c == "." || c.starts_with("..") || c.starts_with('/') {
            return Err("photo store: invalid path".into());
        }
        let root = clean(&self.dir);
        let full = clean(&format!("{root}/{c}"));
        if full != root && !full.starts_with(&format!("{root}/")) {
            return Err("photo store: path escapes the photo directory".into());
        }
        Ok(PathBuf::from(full))
    }

    pub fn read(&self, relative: &str) -> Result<Vec<u8>> {
        fs::read(self.path(relative)?).map_err(err)
    }

    pub fn remove(&self, relative: &str) -> Result<()> {
        if !self.enabled() || relative.trim().is_empty() {
            return Ok(());
        }
        match fs::remove_file(self.path(relative)?) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(err(e)),
            _ => Ok(()),
        }
    }

    pub fn stage(&self, user_id: &str, token: &str, data: &[u8]) -> Result<String> {
        if !self.enabled() {
            return Err("photo store: disabled".into());
        }
        if !segment_ok(user_id) || !segment_ok(token) {
            return invalid_id();
        }
        if data.is_empty() || data.len() > MAX_BYTES {
            return Err(format!("photo store: photo must be between 1 and {MAX_BYTES} bytes"));
        }
        let ext = image_extension(data)?;
        let dir = self.join(&["staging", user_id]);
        fs::create_dir_all(&dir).map_err(err)?;
        let path = self.path(&format!("staging/{user_id}/{token}{ext}"))?;
        write_private_atomic(&path, data)?;
        self.drop_if_erased(user_id)?;
        cleanup_staging(&dir);
        Ok(token.to_string())
    }

    fn find_staged(&self, user_id: &str, token: &str) -> Result<PathBuf> {
        if !segment_ok(user_id) || !segment_ok(token) {
            return invalid_id();
        }
        let prefix = format!("{token}.");
        let mut names: Vec<_> = fs::read_dir(self.join(&["staging", user_id]))
            .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&prefix))).collect())
            .unwrap_or_default();
        names.sort(); // filepath.Glob returns sorted matches
        names.into_iter().find(|p| image_extension(&read_prefix(p)).is_ok()).ok_or_else(|| "file does not exist".into())
    }

    pub fn promote(&self, user_id: &str, token: &str, item_id: &str) -> Result<String> {
        if !self.enabled() {
            return Err("photo store: disabled".into());
        }
        if !segment_ok(user_id) || !segment_ok(item_id) {
            return invalid_id();
        }
        let staged = self.find_staged(user_id, token)?;
        let data = fs::read(&staged).map_err(err)?;
        let ext = image_extension(&data)?;
        fs::create_dir_all(self.join(&["items", user_id])).map_err(err)?;
        let relative = format!("items/{user_id}/{item_id}{ext}");
        let path = self.path(&relative)?;
        write_private_atomic(&path, &data)?;
        self.drop_if_erased(user_id)?;
        let _ = fs::remove_file(staged);
        Ok(relative)
    }

    pub fn remove_user(&self, user_id: &str) -> Result<()> {
        if !self.enabled() {
            return Ok(());
        }
        if !segment_ok(user_id) {
            return invalid_id();
        }
        let errs: Vec<String> = ["items", "staging"].iter().filter_map(|k| remove_all(&self.join(&[k, user_id])).err()).collect();
        if errs.is_empty() { Ok(()) } else { Err(errs.join("\n")) }
    }

    /// TrashUser: moves the user's photos aside before the account row is removed.
    pub fn trash_user(&self, user_id: &str) -> Result<RestoreGuard> {
        if !self.enabled() {
            return Ok(RestoreGuard { moved: Vec::new(), trash: PathBuf::new(), armed: false });
        }
        if !segment_ok(user_id) {
            return invalid_id();
        }
        let nonce = hex::encode(rand::random::<[u8; 6]>());
        let trash = self.join(&["trash", &format!("{user_id}-{nonce}")]);
        let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
        for kind in ["items", "staging"] {
            let (from, to) = (self.join(&[kind, user_id]), trash.join(kind));
            if !from.exists() {
                continue;
            }
            if let Err(e) = fs::create_dir_all(&trash).and_then(|_| fs::rename(&from, &to)) {
                if undo_moves(&moved) {
                    let _ = remove_all(&trash);
                }
                return Err(err(e));
            }
            moved.push((from, to));
        }
        Ok(RestoreGuard { moved, trash, armed: true })
    }

    /// EraseUser: removes the trashed photos and fences later writes in this process.
    pub fn erase_user(&self, user_id: &str) -> Result<()> {
        self.erased.lock().unwrap().insert(user_id.to_string());
        if !self.enabled() {
            return Ok(());
        }
        if !segment_ok(user_id) {
            return invalid_id();
        }
        let mut errs = Vec::new();
        let prefix = format!("{user_id}-");
        let trash_root = self.join(&["trash"]);
        let mut targets = vec![trash_root.join(user_id)];
        match fs::read_dir(&trash_root) {
            Ok(rd) => {
                for entry in rd {
                    match entry {
                        Ok(e) => {
                            let name = e.file_name().to_string_lossy().into_owned();
                            if name.starts_with(&prefix) && !name.ends_with(ERASED_SUFFIX) {
                                targets.push(e.path());
                            }
                        }
                        Err(e) => errs.push(err(e)),
                    }
                }
            }
            Err(e) if e.kind() != io::ErrorKind::NotFound => errs.push(err(e)),
            Err(_) => {}
        }
        for trash in targets {
            let marked = PathBuf::from(format!("{}{ERASED_SUFFIX}", trash.display()));
            if let Err(e) = fs::rename(&trash, &marked)
                && e.kind() != io::ErrorKind::NotFound
            {
                errs.push(err(e));
            }
            errs.extend(remove_all(&marked).err());
            errs.extend(remove_all(&trash).err());
        }
        errs.extend(self.remove_user(user_id).err());
        if errs.is_empty() { Ok(()) } else { Err(errs.join("\n")) }
    }

    pub async fn read_async(&'static self, relative: String) -> Result<Vec<u8>> {
        tokio::task::spawn_blocking(move || self.read(&relative)).await.unwrap_or_else(|e| Err(e.to_string()))
    }

    pub async fn remove_async(&'static self, relative: String) -> Result<()> {
        tokio::task::spawn_blocking(move || self.remove(&relative)).await.unwrap_or_else(|e| Err(e.to_string()))
    }

    pub async fn stage_scan_async(&'static self, user_id: String, image: Vec<u8>) -> String {
        tokio::task::spawn_blocking(move || self.stage_scan(&user_id, &image)).await.unwrap_or_default()
    }

    pub async fn promote_async(&'static self, user_id: String, token: String, item_id: String) -> Result<String> {
        tokio::task::spawn_blocking(move || self.promote(&user_id, &token, &item_id)).await.unwrap_or_else(|e| Err(e.to_string()))
    }

    pub async fn trash_user_async(&'static self, user_id: String) -> Result<RestoreGuard> {
        tokio::task::spawn_blocking(move || self.trash_user(&user_id)).await.unwrap_or_else(|e| Err(e.to_string()))
    }

    pub async fn erase_user_async(&'static self, user_id: String) -> Result<()> {
        tokio::task::spawn_blocking(move || self.erase_user(&user_id)).await.unwrap_or_else(|e| Err(e.to_string()))
    }

    fn drop_if_erased(&self, user_id: &str) -> Result<()> {
        if !self.erased.lock().unwrap().contains(user_id) {
            return Ok(());
        }
        let _ = self.remove_user(user_id);
        Err("photo store: account deleted".into())
    }
}

/// os.RemoveAll: a missing path is not an error.
fn remove_all(p: &Path) -> Result<()> {
    match fs::remove_dir_all(p) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(err(e)),
        _ => Ok(()),
    }
}

/// Writes a private photo atomically with mode 0600 (on Unix) before renaming into place.
fn write_private_atomic(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    let nonce = hex::encode(rand::random::<[u8; 6]>());
    let tmp = path.with_extension(format!("tmp-{nonce}"));
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let write_res = opts.open(&tmp).and_then(|mut f| {
        f.write_all(data)?;
        f.sync_all()
    });
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err(e));
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err(e));
    }
    Ok(())
}

/// Restores a trashed directory, merging file-by-file if `from` was recreated concurrently.
fn restore_dir(to: &Path, from: &Path) -> Result<()> {
    if !to.exists() {
        return Ok(());
    }
    if !from.exists() {
        if let Some(parent) = from.parent() {
            let _ = fs::create_dir_all(parent);
        }
        return fs::rename(to, from).map_err(err);
    }
    let mut errs = Vec::new();
    let rd = fs::read_dir(to).map_err(err)?;
    for entry in rd.flatten() {
        let dst = from.join(entry.file_name());
        if !dst.exists()
            && let Err(e) = fs::rename(entry.path(), &dst)
        {
            errs.push(err(e));
        }
    }
    let _ = fs::remove_dir(to);
    if errs.is_empty() { Ok(()) } else { Err(errs.join("\n")) }
}

fn read_prefix(p: &Path) -> Vec<u8> {
    let mut buf = vec![0u8; 512];
    match fs::File::open(p).and_then(|mut f| f.read(&mut buf)) {
        Ok(n) if n > 0 => {
            buf.truncate(n);
            buf
        }
        _ => Vec::new(),
    }
}

/// cleanupStaging: keeps the newest MAX_STAGED files younger than two hours.
fn cleanup_staging(dir: &Path) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut files: Vec<(PathBuf, SystemTime)> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| !t.is_dir()))
        .filter_map(|e| Some((e.path(), e.metadata().ok()?.modified().ok()?)))
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.1));
    let cutoff = SystemTime::now() - Duration::from_secs(2 * 3600);
    for (i, (p, m)) in files.iter().enumerate() {
        if i >= MAX_STAGED || *m < cutoff {
            let _ = fs::remove_file(p);
        }
    }
}

/// scanPhotoTokenBytes makes the staged photo token unguessable.
const SCAN_TOKEN_BYTES: usize = 12;

impl PhotoStore {
    /// stageScanPhoto (handlers/portfolio_photo.go): keeps the uploaded scan image so the
    /// saved card can get exactly this photo; "" when disabled or the image cannot be stored.
    pub fn stage_scan(&self, user_id: &str, image: &[u8]) -> String {
        if !self.enabled() || image.is_empty() || user_id.is_empty() {
            return String::new();
        }
        let token = hex::encode(rand::random::<[u8; SCAN_TOKEN_BYTES]>());
        match self.stage(user_id, &token, image) {
            Ok(t) => t,
            Err(e) => {
                crate::log::log(crate::log::Level::Debug, "Scan photo: cannot stage the uploaded image", &[("error", &e)]);
                String::new()
            }
        }
    }
}

/// photoContentType (portfolio_photo.go).
pub fn content_type(relative: &str) -> &'static str {
    let ext = relative.rsplit_once('.').map(|(b, e)| if b.ends_with('/') || e.contains('/') { "" } else { e }).unwrap_or("");
    match ext.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "webp" => "image/webp",
        _ => "image/jpeg",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(payload: &str) -> Vec<u8> {
        let mut v = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00];
        v.extend_from_slice(payload.as_bytes());
        v
    }

    fn tmp(name: &str) -> String {
        let d = std::env::temp_dir().join(format!("rcard-photos-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d.to_string_lossy().into_owned()
    }

    #[test]
    fn stages_and_promotes() {
        let dir = tmp("promote");
        let s = PhotoStore::new(&dir);
        assert!(s.enabled());
        assert_eq!(s.stage("user-1", "token-1", &jpeg("card")).unwrap(), "token-1");
        let rel = s.promote("user-1", "token-1", "item-1").unwrap();
        assert_eq!(rel, "items/user-1/item-1.jpg");
        assert!(String::from_utf8_lossy(&s.read(&rel).unwrap()).contains("card"));
        assert!(!Path::new(&dir).join("staging/user-1/token-1.jpg").exists());
        s.remove(&rel).unwrap();
        assert!(s.read(&rel).is_err());
        s.remove(&rel).unwrap();
    }

    #[test]
    fn rejects_bad_input_and_foreign_tokens() {
        let s = PhotoStore::new(&tmp("reject"));
        assert!(s.stage("user-1", "token-1", b"not an image at all").is_err());
        let mut big = vec![0u8; MAX_BYTES + 1];
        big[..11].copy_from_slice(&jpeg(""));
        assert!(s.stage("user-1", "token-2", &big).is_err());
        assert!(s.stage("", "token-3", &jpeg("x")).is_err());
        assert!(s.stage("../escape", "token-4", &jpeg("x")).is_err());
        s.stage("user-1", "token-1", &jpeg("card")).unwrap();
        assert!(s.promote("user-2", "token-1", "item-1").is_err());
    }

    #[test]
    fn path_stays_inside() {
        let s = PhotoStore::new(&tmp("path"));
        for c in ["", ".", "..", "../etc/passwd", "items/../../escape.jpg", "/abs/path.jpg"] {
            assert!(s.path(c).is_err(), "{c}");
        }
        assert!(s.path("items/user-1/item-1.jpg").is_ok());
    }

    #[test]
    fn disabled_without_dir() {
        let s = PhotoStore::new("  ");
        assert!(!s.enabled());
        assert!(s.stage("user-1", "token-1", &jpeg("x")).is_err());
        assert!(s.read("items/x.jpg").is_err());
    }

    #[test]
    fn caps_staged_and_removes_user() {
        let dir = tmp("cap");
        let s = PhotoStore::new(&dir);
        for i in 0..MAX_STAGED + 5 {
            s.stage("user-1", &format!("token-{}", "a".repeat(i + 1)), &jpeg("card")).unwrap();
        }
        assert!(fs::read_dir(Path::new(&dir).join("staging/user-1")).unwrap().count() <= MAX_STAGED);
        s.remove_user("user-1").unwrap();
        assert!(!Path::new(&dir).join("staging/user-1").exists());
        assert!(s.remove_user("../user-2").is_err());

        // A rolled-back deletion gets its photos back; a committed one loses them.
        s.stage("user-3", "token", &jpeg("card")).unwrap();
        let staged = Path::new(&dir).join("staging/user-3/token.jpg");
        let restore = s.trash_user("user-3").unwrap();
        assert!(!staged.exists());
        restore.restore();
        assert!(staged.exists());
        // Dropping an armed guard restores photos automatically and removes the trash dir.
        {
            let _guard = s.trash_user("user-3").unwrap();
            assert!(!staged.exists());
        }
        assert!(staged.exists());
        assert_eq!(fs::read_dir(Path::new(&dir).join("trash")).unwrap().count(), 0);
        let mut guard = s.trash_user("user-3").unwrap();
        guard.disarm();
        s.erase_user("user-3").unwrap();
        assert_eq!(fs::read_dir(Path::new(&dir).join("trash")).unwrap().count(), 0);
        // A start finishes an erasure whose removal failed.
        let pending = Path::new(&dir).join(format!("trash/user-4{ERASED_SUFFIX}"));
        fs::create_dir_all(&pending).unwrap();
        PhotoStore::new(&dir);
        assert!(!pending.exists());
        // A write that arrives after the account was erased leaves nothing behind.
        s.erase_user("user-1").unwrap();
        assert!(s.stage("user-1", "late", &jpeg("card")).is_err());
        assert!(s.stage_scan("user-1", &jpeg("card")).is_empty());
        assert!(!Path::new(&dir).join("staging/user-1").exists());
        assert!(s.trash_user("../x").is_err());
        assert!(PhotoStore::new("").trash_user("../x").is_ok());
    }

    #[test]
    fn stage_scan_returns_a_promotable_token() {
        let s = PhotoStore::new(&tmp("scan"));
        let t = s.stage_scan("user-1", &jpeg("card"));
        assert_eq!(t.len(), 24);
        assert_eq!(s.promote("user-1", &t, "item-1").unwrap(), "items/user-1/item-1.jpg");
        assert!(s.stage_scan("", &jpeg("card")).is_empty());
        assert!(s.stage_scan("user-1", b"not an image").is_empty());
        assert!(PhotoStore::new("").stage_scan("user-1", &jpeg("card")).is_empty());
    }

    #[test]
    fn content_types() {
        assert_eq!(content_type("items/u/i.PNG"), "image/png");
        assert_eq!(content_type("items/u/i.webp"), "image/webp");
        assert_eq!(content_type("items/u/i.jpg"), "image/jpeg");
        assert_eq!(content_type("items/u/i"), "image/jpeg");
    }

    #[test]
    fn restore_dir_merges_and_erase_user_clears_timestamped_trash() {
        let dir = tmp("restore-merge");
        let s = PhotoStore::new(&dir);
        let root = Path::new(&dir);
        let from = root.join("staging/user-9");
        let to = root.join("trash/user-9-123");
        fs::create_dir_all(&from).unwrap();
        fs::create_dir_all(&to).unwrap();
        fs::write(from.join("keep.jpg"), b"new").unwrap();
        fs::write(to.join("old.jpg"), b"old").unwrap();
        restore_dir(&to, &from).unwrap();
        assert!(from.join("keep.jpg").exists());
        assert!(from.join("old.jpg").exists());
        assert!(!to.exists());

        let stale = root.join("trash/user-9-456");
        fs::create_dir_all(&stale).unwrap();
        fs::write(stale.join("stale.jpg"), b"x").unwrap();
        s.erase_user("user-9").unwrap();
        assert!(!stale.exists());
        assert!(!from.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
