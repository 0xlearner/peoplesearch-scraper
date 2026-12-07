//! Minted sessions on disk, one JSON file per site, so a session minted once
//! serves many runs (and can be minted on a machine with Chrome and replayed
//! on one without). Files hold proxy credentials and live cookies: keep the
//! directory private.

use std::path::{Path, PathBuf};

use super::MintedSite;
use crate::error::{Error, Result};

#[derive(Debug, Clone)]
pub struct SessionStore {
    dir: PathBuf,
}

impl SessionStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn path(&self, site: &str) -> PathBuf {
        self.dir.join(format!("{site}.json"))
    }

    /// The stored session for `site` if it is still fresh.
    pub fn load(&self, site: &str) -> Option<MintedSite> {
        let text = std::fs::read_to_string(self.path(site)).ok()?;
        match serde_json::from_str::<MintedSite>(&text) {
            Ok(m) if m.is_fresh() => Some(m),
            Ok(_) => {
                tracing::info!(site, "stored session expired");
                None
            }
            Err(e) => {
                tracing::warn!(site, "unreadable stored session: {e}");
                None
            }
        }
    }

    pub fn save(&self, minted: &MintedSite) -> Result<()> {
        std::fs::create_dir_all(&self.dir).map_err(io)?;
        let path = self.path(&minted.site);
        let json = serde_json::to_string_pretty(minted).map_err(|e| Error::Mint(e.to_string()))?;
        write_private(&path, json.as_bytes()).map_err(io)
    }

    /// Drop a session that stopped working.
    pub fn remove(&self, site: &str) {
        let _ = std::fs::remove_file(self.path(site));
    }
}

fn io(e: std::io::Error) -> Error {
    Error::Mint(format!("session store: {e}"))
}

#[cfg(unix)]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)
}

#[cfg(not(unix))]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, bytes)
}
