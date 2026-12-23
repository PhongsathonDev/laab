//! Data directory layout. On Windows everything lives in `%APPDATA%\Laab\`
//! (and `~/Library/Application Support/Laab/` on macOS) unless `LAAB_DATA_DIR`
//! points elsewhere. Demo mode uses `std::env::temp_dir().join("laab-demo")`.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

#[derive(Debug, Clone)]
pub struct Paths {
    pub root: PathBuf,
}

impl Paths {
    /// The data folder, without creating or clearing it.
    pub fn root_for(demo: bool) -> Result<PathBuf> {
        Ok(if demo {
            std::env::temp_dir().join("laab-demo")
        } else if let Some(dir) = std::env::var_os("LAAB_DATA_DIR") {
            PathBuf::from(dir)
        } else {
            dirs::data_dir()
                .context("no application data folder")?
                .join("Laab")
        })
    }

    pub fn resolve(demo: bool) -> Result<Self> {
        let root = Self::root_for(demo)?;
        if demo {
            let _ = fs::remove_dir_all(&root);
        }
        private_dir(&root)?;
        let paths = Self { root };
        for dir in [paths.avatars(), paths.media(), paths.stickers()] {
            private_dir(&dir)?;
        }
        Ok(paths)
    }

    pub fn database(&self) -> PathBuf {
        self.root.join("laab.sqlite")
    }

    /// Where builds before encryption kept the LINE session. `session.rs`
    /// imports these files into the database and deletes them.
    pub fn line_storage(&self) -> PathBuf {
        self.root.join("linejs-rs-storage.json")
    }

    pub fn auth_token(&self) -> PathBuf {
        self.root.join("auth-token.txt")
    }

    pub fn auth_device(&self) -> PathBuf {
        self.root.join("auth-device.txt")
    }

    pub fn avatars(&self) -> PathBuf {
        self.root.join("cache/avatars")
    }

    pub fn media(&self) -> PathBuf {
        self.root.join("cache/media")
    }

    pub fn stickers(&self) -> PathBuf {
        self.root.join("cache/stickers")
    }

    /// The socket MCP clients reach the app through (see `mcp.rs`).
    pub fn mcp_socket(&self) -> PathBuf {
        mcp_socket(&self.root)
    }

    /// The Windows named pipe MCP clients reach the app through (see `mcp.rs`).
    pub fn mcp_pipe(&self, demo: bool) -> String {
        mcp_pipe_name(demo)
    }
}

pub fn mcp_socket(root: &Path) -> PathBuf {
    root.join("mcp.sock")
}

/// Default Windows named pipe path for MCP transport.
pub fn mcp_pipe_name(demo: bool) -> String {
    if demo {
        r"\\.\pipe\laab-mcp-demo".to_string()
    } else {
        r"\\.\pipe\laab-mcp".to_string()
    }
}

pub fn private_dir(path: &Path) -> Result<()> {
    fs::create_dir_all(path).with_context(|| format!("create {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Rename `from` onto `to`, replacing an existing destination without
/// deleting `to` first (which can permanently lose `to` on Windows if a
/// handle is still open on it).
pub fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::rename(from, to)
}

/// Write a file through a temp file and rename, mode 0600 on Unix.
pub fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
    }
    replace_file(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_root_uses_temp_dir() {
        let root = Paths::root_for(true).unwrap();
        assert_eq!(root, std::env::temp_dir().join("laab-demo"));
    }

    #[test]
    fn write_private_overwrites_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("state.json");
        write_private(&file, b"first").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"first");
        write_private(&file, b"second").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"second");
        assert!(!file.with_extension("tmp").exists());
    }

    #[cfg(windows)]
    #[test]
    fn replace_file_never_loses_target_when_open() {
        use std::io::Read;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("orig.bin");
        let tmp = dir.path().join("new.tmp");
        fs::write(&target, b"original").unwrap();
        fs::write(&tmp, b"replacement").unwrap();

        let mut held = fs::File::open(&target).unwrap();
        let res = replace_file(&tmp, &target);
        let mut held_bytes = Vec::new();
        held.read_to_end(&mut held_bytes).unwrap();
        drop(held);

        assert_eq!(held_bytes, b"original");
        match res {
            // NTFS POSIX rename semantics: target atomically switched to new file.
            Ok(()) => assert_eq!(fs::read(&target).unwrap(), b"replacement"),
            // Volumes/handles that refuse rename: original target must stay intact.
            Err(_) => assert_eq!(fs::read(&target).unwrap(), b"original"),
        }
    }
}
