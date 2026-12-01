//! POSIX permissions for catalog data. Only Suflyor-managed directories are chmodded.

use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};
use std::io;
use std::path::{Path, PathBuf};

pub(super) fn create_dir(dir: &Path, managed: bool) -> io::Result<()> {
    #[cfg(unix)]
    {
        if managed {
            restrict_dir(&open_managed_dir(dir, true)?)
        } else {
            create_private_dir(dir)
        }
    }
    #[cfg(not(unix))]
    {
        let _ = managed;
        std::fs::create_dir_all(dir)
    }
}

#[cfg(unix)]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;

    std::fs::create_dir_all(parent_dir(dir))?;
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists && dir.is_dir() => Ok(()),
        result => result,
    }
}

/// Only the designated directory is opened without following a symlink.
/// Resolution of ancestors relies on the user's existing data-root layout.
#[cfg(unix)]
pub(super) fn open_managed_dir(dir: &Path, create: bool) -> io::Result<std::fs::File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    if create {
        create_private_dir(dir)?;
    }
    let dir = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(dir)?;
    if dir.metadata()?.uid() != effective_uid() {
        return Err(io::Error::other(
            "managed catalog directory must be owned by the user",
        ));
    }
    Ok(dir)
}

#[cfg(unix)]
pub(super) fn restrict_dir(dir: &std::fs::File) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    if dir.metadata()?.permissions().mode() & 0o7777 != 0o700 {
        dir.set_permissions(std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(unix)]
fn effective_uid() -> libc::uid_t {
    // SAFETY: geteuid has no arguments and returns the calling user's effective UID.
    unsafe { libc::geteuid() }
}

#[cfg(unix)]
pub(super) fn user_controlled_dir(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;

    metadata.is_dir() && metadata.uid() == effective_uid() && metadata.mode() & 0o022 == 0
}

#[cfg(unix)]
fn existing_file(path: &Path) -> io::Result<Option<std::fs::Metadata>> {
    use std::os::unix::fs::MetadataExt;

    match std::fs::symlink_metadata(path) {
        Ok(metadata)
            if metadata.is_file() && metadata.uid() == effective_uid() && metadata.nlink() == 1 =>
        {
            Ok(Some(metadata))
        }
        Ok(_) => Err(io::Error::other(
            "catalog path must be a singly linked, user-owned regular file",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Harden an existing catalog file. Closing a separately opened data descriptor
/// could drop SQLite's POSIX locks. Pin the parent for the no-follow chmod and
/// require directory write access to be limited to its owner. Callers must use
/// stable directory layouts and reserve the database and sidecar names for SQLite.
#[cfg(unix)]
pub(super) fn restrict_existing(path: &Path) -> io::Result<bool> {
    use std::ffi::CString;
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let Some(metadata) = existing_file(path)? else {
        return Ok(false);
    };
    if metadata.permissions().mode() & 0o7777 == 0o600 {
        return Ok(true);
    }
    let parent = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY)
        .open(parent_dir(path))?;
    if !user_controlled_dir(&parent.metadata()?) {
        return Err(io::Error::other(
            "catalog permissions require a user-controlled directory",
        ));
    }
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("missing catalog file name"))?;
    let name = CString::new(name.as_bytes())?;
    // SAFETY: parent is an open directory and name is a NUL-terminated basename.
    let rc = unsafe {
        libc::fchmodat(
            parent.as_raw_fd(),
            name.as_ptr(),
            0o600,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc == 0 {
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    if error.kind() == io::ErrorKind::NotFound {
        return Ok(false);
    }
    Err(error)
}

/// Check the live file names without changing their permissions before a snapshot.
pub(super) fn check_existing(path: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    {
        if existing_file(path)?.is_none() {
            return Ok(false);
        }
        for suffix in ["-wal", "-shm", "-journal"] {
            existing_file(&sidecar(path, suffix))?;
        }
        Ok(true)
    }
    #[cfg(not(unix))]
    path.try_exists()
}

/// Set the database mode before SQLite can create any journals. Tighten any
/// journals left by an earlier version before opening the database.
pub(super) fn prepare(path: &Path, create: bool) -> Result<bool> {
    #[cfg(unix)]
    {
        let existed = restrict_existing(path).context("secure catalog file")?;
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
        Ok(existed)
    }
    #[cfg(not(unix))]
    {
        let _ = create;
        Ok(path.try_exists()?)
    }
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
    let parent = parent_dir(path);
    // SQLite and tempfile later reopen or publish the temporary name by path.
    #[cfg(unix)]
    if !user_controlled_dir(&std::fs::metadata(parent)?) {
        return Err(io::Error::other(
            "catalog temporary files require a user-controlled directory",
        ));
    }
    let temp = tempfile::NamedTempFile::new_in(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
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
