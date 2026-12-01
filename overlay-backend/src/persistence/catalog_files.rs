//! POSIX permissions for catalog data. Only Suflyor-managed directories are chmodded.

use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};
use std::io;
use std::path::{Path, PathBuf};

pub(super) fn create_dir(dir: &Path, managed: bool) -> io::Result<()> {
    #[cfg(unix)]
    if managed {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

        if let Some(parent) = dir.parent() {
            std::fs::create_dir_all(parent)?;
        }
        match std::fs::DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let dir = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(dir)?;
        if dir.metadata()?.permissions().mode() & 0o7777 != 0o700 {
            dir.set_permissions(std::fs::Permissions::from_mode(0o700))?;
        }
        return Ok(());
    }
    #[cfg(not(unix))]
    let _ = managed;
    std::fs::create_dir_all(dir)
}

/// Harden any existing file and report whether it existed. Use path-based chmod
/// here: closing an independently opened catalog descriptor can drop SQLite's
/// POSIX locks held by other connections in this process.
pub(super) fn restrict_existing(path: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        match std::fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_file() => {
                if metadata.permissions().mode() & 0o7777 != 0o600 {
                    match crate::paths::restrict_to_owner(path) {
                        Ok(()) => {}
                        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
                        Err(error) => return Err(error),
                    }
                }
                Ok(true)
            }
            Ok(_) => Err(io::Error::other("catalog path must be a regular file")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }
    #[cfg(not(unix))]
    path.try_exists()
}

/// Set the database mode before SQLite can create any journals. Tighten any
/// journals left by an earlier version before opening the database.
pub(super) fn prepare(path: &Path, create: bool) -> Result<bool> {
    let existed = restrict_existing(path).context("secure catalog file")?;
    #[cfg(unix)]
    {
        for suffix in ["-wal", "-shm", "-journal"] {
            restrict_existing(&sidecar(path, suffix)).context("secure catalog sidecar")?;
        }
        if create && !existed {
            // Close the empty temporary file before publishing its name. SQLite
            // can then open it without racing the close of a separate descriptor.
            let temp = private_temp_near(path)
                .context("prepare private catalog file")?
                .into_temp_path();
            if let Err(error) = temp.persist_noclobber(path) {
                if error.error.kind() == io::ErrorKind::AlreadyExists {
                    return prepare(path, false);
                }
                return Err(error.error).context("create private catalog file");
            }
        }
    }
    #[cfg(not(unix))]
    let _ = create;
    Ok(existed)
}

pub(super) fn open_existing(path: &Path) -> rusqlite::Result<Connection> {
    let flags = OpenFlags::default() - (OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_URI);
    Connection::open_with_flags(path, flags)
}

pub(super) fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

pub(super) fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

pub(super) fn private_temp_near(path: &Path) -> io::Result<tempfile::NamedTempFile> {
    let temp = tempfile::NamedTempFile::new_in(parent_dir(path))?;
    crate::paths::restrict_to_owner(temp.path())?;
    Ok(temp)
}

/// SQLite can VACUUM into an existing empty file. Create it privately and
/// publish it only after SQLite has written a consistent snapshot.
pub(super) fn vacuum_backup(conn: &Connection, path: &Path, replace: bool) -> Result<()> {
    let temp = private_temp_near(path)
        .context("prepare private catalog backup")?
        .into_temp_path();
    let name = temp.to_str().context("backup path is not UTF-8")?;
    conn.execute("VACUUM INTO ?1", [name])?;
    if replace {
        temp.persist(path).map_err(|error| error.error)?;
    } else {
        temp.persist_noclobber(path).map_err(|error| error.error)?;
    }
    Ok(())
}
