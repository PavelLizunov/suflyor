//! Directory access for the catalog, recordings and verified downloads.
//! Only apply owner-only permissions to application-managed leaf directories.

use std::io;
use std::path::Path;

/// Existing user-selected directories keep their permissions.
pub(crate) fn create_dir(dir: &Path, managed: bool) -> io::Result<()> {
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
pub(crate) fn open_managed_dir(dir: &Path, create: bool) -> io::Result<std::fs::File> {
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
            "managed directory must be owned by the user",
        ));
    }
    Ok(dir)
}

#[cfg(unix)]
pub(crate) fn restrict_dir(dir: &std::fs::File) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    if dir.metadata()?.permissions().mode() & 0o7777 != 0o700 {
        dir.set_permissions(std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn effective_uid() -> libc::uid_t {
    // SAFETY: geteuid has no arguments and returns the calling user's effective UID.
    unsafe { libc::geteuid() }
}

pub(crate) fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}
