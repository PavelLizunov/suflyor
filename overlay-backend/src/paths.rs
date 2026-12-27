//! Single source of truth for the per-user data directory + its one-time rename
//! from the legacy Tauri product name to the brand name.
//!
//! The app shipped for a long time writing its data (`config.json`, `sessions/`,
//! `recordings/`, `catalog.sqlite`, `overlay-host.log`) under
//! `%APPDATA%\overlay-mvp\` — the OLD Tauri product name, kept for back-compat
//! after the Slint rewrite. The brand is now "suflyor", so the dir name was
//! confusing/undiscoverable (a user hunting "suflyor" in %APPDATA% found
//! nothing). [`migrate_data_root`] renames it ONCE, at startup, atomically and
//! fail-safe; [`data_root`] is the resolver every data path goes through —
//! preferring the brand dir but falling back to the legacy one if the rename
//! hasn't happened (or couldn't), so a pre-migration or unmigratable install
//! never loses data.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub(crate) mod storage;

// Kept separate from portable settings: a model disk belongs to this machine.
static MODEL_STORAGE_ROOT: OnceLock<Option<PathBuf>> = OnceLock::new();

/// The optional model disk, fixed for the process lifetime. Changes take effect
/// after restart so a running download or engine never switches roots midway.
#[must_use]
pub fn model_storage_root() -> Option<PathBuf> {
    MODEL_STORAGE_ROOT
        .get_or_init(configured_model_storage_root)
        .clone()
}

/// The saved choice, including a change awaiting restart.
#[must_use]
pub fn configured_model_storage_root() -> Option<PathBuf> {
    let text = std::fs::read_to_string(data_root()?.join("models-dir")).ok()?;
    let path = PathBuf::from(text.trim());
    path.is_absolute().then_some(path)
}

/// Select an existing directory without moving, deleting or downloading models.
/// An empty value restores the legacy locations after restart.
pub fn save_model_storage_root(value: &str) -> std::io::Result<()> {
    let value = value.trim();
    let path = Path::new(value);
    if !value.is_empty() && (!path.is_absolute() || !path.is_dir()) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "choose an existing absolute model directory",
        ));
    }
    let data = data_root().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "configuration directory unavailable",
        )
    })?;
    std::fs::create_dir_all(&data)?;
    replace_private(&data.join("models-dir"), value.as_bytes())
}

/// Speech assets follow the chosen disk; old installations keep their paths.
#[must_use]
pub fn speech_model_dir(name: &str) -> Option<PathBuf> {
    model_storage_root()
        .or_else(data_root)
        .map(|root| root.join(name))
}

/// Legacy Tauri product name — the old `%APPDATA%\overlay-mvp\` data dir.
const LEGACY_DIR: &str = "overlay-mvp";
/// Brand name — the new `%APPDATA%\suflyor\` data dir.
const BRAND_DIR: &str = "suflyor";

/// The per-user data root, e.g. `%APPDATA%\suflyor\`. Prefers the brand dir; only
/// falls back to the legacy `overlay-mvp\` when the brand dir is absent AND the
/// legacy one exists (a pre-migration / unmigratable install). Never points at
/// both. `None` only if the OS config dir can't be resolved.
#[must_use]
pub fn data_root() -> Option<PathBuf> {
    dirs::config_dir().map(|base| data_root_in(&base))
}

/// Pure resolver (test seam): given the platform config base, pick the data dir.
fn data_root_in(base: &Path) -> PathBuf {
    let brand = base.join(BRAND_DIR);
    // Brand wins if it exists (post-migration / fresh install). Use legacy ONLY
    // when the brand dir is absent and the legacy one is present.
    if !brand.exists() && base.join(LEGACY_DIR).exists() {
        base.join(LEGACY_DIR)
    } else {
        brand
    }
}

/// Write `bytes` to `path` so that only the owner can read the file on Unix (mode 0600),
/// whether it is new or already exists with a wider mode. An existing file is emptied only
/// after its mode was restricted, so a failure to restrict it leaves its content intact.
/// Elsewhere this is `std::fs::write`.
pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(false).mode(0o600);
        let mut file = options.open(path)?;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        file.set_len(0)?;
        file.write_all(bytes)?;
    }
    #[cfg(not(unix))]
    std::fs::write(path, bytes)?;
    Ok(())
}

/// Atomically replace a small machine-local file, including an existing Windows target.
pub fn replace_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "file parent unavailable")
    })?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(bytes)?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

/// Restrict an existing file to its owner on Unix (mode 0600). Does nothing elsewhere.
pub fn restrict_to_owner(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn private_file_options() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

/// Start a new session file without opening or truncating a previous one.
pub(crate) fn create_private(path: &Path) -> std::io::Result<std::fs::File> {
    private_file_options().create_new(true).open(path)
}

/// Open `path` for appending; a file created here is owner-only on Unix (mode 0600).
pub fn open_private_append(path: &Path) -> std::io::Result<std::fs::File> {
    private_file_options().create(true).append(true).open(path)
}

pub(crate) fn open_owner_only_append(path: &Path) -> std::io::Result<std::fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

        let file = private_file_options()
            .create(true)
            .append(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
            .open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.nlink() != 1 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "expected a private regular file",
            ));
        }
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        Ok(file)
    }
    #[cfg(not(unix))]
    open_private_append(path)
}

/// Create `dir` and, on Unix, restrict it to its owner (mode 0700). A filesystem that cannot
/// change the mode is logged and tolerated: losing the journal would be worse.
pub(crate) fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)) {
            log::warn!("could not restrict directory to its owner: {e}");
        }
    }
    Ok(())
}

/// Outcome of [`migrate_data_root`], for one-line logging at startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataMigration {
    /// Renamed `overlay-mvp` → `suflyor` this launch.
    Migrated,
    /// The brand dir already existed — nothing to do (prior migration / fresh).
    AlreadyDone,
    /// No legacy dir to move (fresh install / new user).
    FreshInstall,
    /// The OS config dir couldn't be resolved.
    NoConfigDir,
    /// The rename failed; the legacy dir is intact and still used, so no data is
    /// lost — retries next launch. Carries a short IO-error reason for the log
    /// (an error string, never file contents/secrets).
    Failed(String),
}

/// One-time, atomic, fail-safe rename of the data dir from the legacy
/// `overlay-mvp` name to the brand `suflyor`. Call ONCE at the very start of
/// `main()`, BEFORE logging or config touch the data dir.
///
/// - No-op when already migrated (`suflyor` exists) or a fresh install (no
///   `overlay-mvp`). NEVER writes to both dirs.
/// - `std::fs::rename` is atomic on the same volume (both live under
///   `%APPDATA%`), so there is no partial/torn state — it fully succeeds or
///   fully fails.
/// - On failure (e.g. a file in the dir is held open by another instance) the
///   legacy dir is left untouched and [`data_root`] keeps resolving to it, so no
///   data is ever lost; the migration simply retries on the next launch.
pub fn migrate_data_root() -> DataMigration {
    match dirs::config_dir() {
        Some(base) => migrate_in(&base),
        None => DataMigration::NoConfigDir,
    }
}

/// Pure migration step (test seam): operate on an explicit base dir.
fn migrate_in(base: &Path) -> DataMigration {
    let brand = base.join(BRAND_DIR);
    let legacy = base.join(LEGACY_DIR);
    if brand.exists() {
        return DataMigration::AlreadyDone; // never write both
    }
    if !legacy.exists() {
        return DataMigration::FreshInstall;
    }
    match std::fs::rename(&legacy, &brand) {
        Ok(()) => DataMigration::Migrated,
        Err(e) => DataMigration::Failed(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[cfg(unix)]
    #[test]
    fn write_private_replaces_a_longer_wide_file_with_an_owner_only_one() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("export.json");
        std::fs::write(&path, "a much longer previous content").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

        write_private(&path, b"new").unwrap();

        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn owner_only_append_rejects_shared_or_redirected_files() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("original");
        std::fs::write(&target, b"previous").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
        let alias = tmp.path().join("alias");
        symlink(&target, &alias).unwrap();
        assert!(open_owner_only_append(&alias).is_err());
        std::fs::remove_file(&alias).unwrap();
        std::fs::hard_link(&target, &alias).unwrap();
        assert!(open_owner_only_append(&alias).is_err());
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o644
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"previous");
    }

    #[cfg(unix)]
    #[test]
    fn open_private_append_and_restrict_to_owner_enforces_mode_0600() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("overlay-host.log");

        let file = open_private_append(&path).unwrap();
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o077, 0);
        file.set_permissions(std::fs::Permissions::from_mode(0o644))
            .unwrap();
        restrict_to_owner(&path).unwrap();

        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn data_root_in_prefers_brand_then_legacy_then_brand() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        // Neither exists yet → brand (a fresh install writes there).
        assert_eq!(data_root_in(base), base.join("suflyor"));
        // Only legacy exists → fall back to legacy (pre-migration).
        std::fs::create_dir_all(base.join("overlay-mvp")).unwrap();
        assert_eq!(data_root_in(base), base.join("overlay-mvp"));
        // Brand exists → brand wins even if legacy still lingers.
        std::fs::create_dir_all(base.join("suflyor")).unwrap();
        assert_eq!(data_root_in(base), base.join("suflyor"));
    }

    #[test]
    fn migrate_in_renames_legacy_to_brand_once_and_moves_contents() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        std::fs::create_dir_all(base.join("overlay-mvp")).unwrap();
        std::fs::write(base.join("overlay-mvp").join("config.json"), b"{}").unwrap();

        assert_eq!(migrate_in(base), DataMigration::Migrated);
        assert!(!base.join("overlay-mvp").exists(), "legacy dir is gone");
        assert!(
            base.join("suflyor").join("config.json").exists(),
            "data moved into the brand dir"
        );

        // Second call: brand exists → no-op, never recreates legacy.
        assert_eq!(migrate_in(base), DataMigration::AlreadyDone);
        assert!(!base.join("overlay-mvp").exists());
    }

    #[test]
    fn migrate_in_fresh_install_is_noop() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(migrate_in(tmp.path()), DataMigration::FreshInstall);
        assert!(!tmp.path().join("suflyor").exists());
    }

    #[test]
    fn migrate_in_never_clobbers_when_brand_already_present() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        std::fs::create_dir_all(base.join("overlay-mvp")).unwrap();
        std::fs::create_dir_all(base.join("suflyor")).unwrap();
        // Brand present → AlreadyDone; legacy left as-is (we never merge/clobber).
        assert_eq!(migrate_in(base), DataMigration::AlreadyDone);
        assert!(base.join("overlay-mvp").exists());
        assert!(base.join("suflyor").exists());
    }
}
