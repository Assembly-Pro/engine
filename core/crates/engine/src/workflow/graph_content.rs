//! Media identity for workflow inputs: read, hash and re-verify the files a graph uses.
use crate::Session;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

pub type Result<T> = std::result::Result<T, String>;
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MediaArtifact {
    pub path: String,
    pub sha256: String,
    pub bytes: u64,
    pub media_info: Value,
}
fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) { Err("Preparation cancelled".into()) } else { Ok(()) }
}
fn file(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() || !path.is_file() {
        return Err("Choose an existing absolute file path".into());
    }
    fs::canonicalize(path).map_err(|e| e.to_string())
}
pub fn hash_file(path: &Path, cancel: &AtomicBool) -> Result<String> {
    check_cancel(cancel)?;
    let mut input = fs::File::open(file(path)?).map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    let mut buffer = [0_u8; 65536];
    loop {
        check_cancel(cancel)?;
        let n = input.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(format!("{:x}", hash.finalize()))
}
pub fn read_media(session: &Session, path: &Path, cancel: &AtomicBool) -> Result<MediaArtifact> {
    check_cancel(cancel)?;
    let path = file(path)?;
    let name = path.to_str().ok_or("Media path is not UTF-8")?;
    let sha256 = hash_file(&path, cancel)?;
    let source = session.media.open_file(name, session.services.as_ref()).map_err(|e| e.to_string())?;
    let media_info = serde_json::to_value(source.info()).map_err(|e| e.to_string())?;
    if hash_file(&path, cancel)? != sha256 {
        return Err("Media changed while inspecting".into());
    }
    Ok(MediaArtifact { path: name.into(), sha256, bytes: fs::metadata(&path).map_err(|e| e.to_string())?.len(), media_info })
}
pub fn verify_media(media: &MediaArtifact, cancel: &AtomicBool) -> Result<()> {
    if hash_file(Path::new(&media.path), cancel)? != media.sha256 {
        return Err("Source media changed since graph preparation".into());
    }
    Ok(())
}
