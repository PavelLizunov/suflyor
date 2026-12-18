//! Windows Credential Manager storage for direct cloud-provider API keys and
//! the guided-setup VPNRouter subscription link.
//!
//! Legacy bridge/STT/Hermes secrets intentionally remain in the existing
//! config format for compatibility. New OpenAI and Anthropic keys and the
//! subscription link never enter `Config`, config exports, backups, or
//! diagnostics.

#[cfg(windows)]
use anyhow::Context;
use anyhow::{anyhow, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretSlot {
    OpenAi,
    Anthropic,
    /// The full VPNRouter subscription or device link entered in guided
    /// setup. It is stored only after the assistant accepts it and is never
    /// logged or exported.
    Subscription,
}

impl SecretSlot {
    #[must_use]
    pub const fn target(self) -> &'static str {
        match self {
            Self::OpenAi => "suflyor/ai/openai/v1",
            Self::Anthropic => "suflyor/ai/anthropic/v1",
            Self::Subscription => "suflyor/assistant/subscription/v1",
        }
    }
}

#[cfg(windows)]
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
pub fn write(slot: SecretSlot, secret: &str) -> Result<()> {
    use windows::core::PWSTR;
    use windows::Win32::Security::Credentials::{
        CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    };

    let trimmed = secret.trim();
    if trimmed.is_empty() {
        return delete(slot);
    }
    let mut target = wide(slot.target());
    let mut username = wide("suflyor");
    let mut blob = trimmed.as_bytes().to_vec();
    if blob.len() > 2_560 {
        blob.fill(0);
        anyhow::bail!("credential is too large");
    }
    let blob_len = u32::try_from(blob.len()).context("credential is too large")?;
    let credential = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target.as_mut_ptr()),
        CredentialBlobSize: blob_len,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        UserName: PWSTR(username.as_mut_ptr()),
        ..Default::default()
    };
    let result = unsafe { CredWriteW(&credential, 0) };
    blob.fill(0);
    result.context("store protected credential")
}

#[cfg(windows)]
pub fn read(slot: SecretSlot) -> Result<Option<String>> {
    use windows::core::{HRESULT, PCWSTR};
    use windows::Win32::Foundation::ERROR_NOT_FOUND;
    use windows::Win32::Security::Credentials::{
        CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC,
    };

    let target = wide(slot.target());
    let mut raw: *mut CREDENTIALW = std::ptr::null_mut();
    let result = unsafe { CredReadW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None, &mut raw) };
    if let Err(error) = result {
        if error.code() == HRESULT::from_win32(ERROR_NOT_FOUND.0) {
            return Ok(None);
        }
        return Err(error).context("read protected credential");
    }
    if raw.is_null() {
        return Err(anyhow!("credential store returned no value"));
    }
    let credential = unsafe { &*raw };
    let bytes = if credential.CredentialBlob.is_null() || credential.CredentialBlobSize == 0 {
        &[][..]
    } else {
        unsafe {
            std::slice::from_raw_parts(
                credential.CredentialBlob,
                credential.CredentialBlobSize as usize,
            )
        }
    };
    let parsed = String::from_utf8(bytes.to_vec()).context("decode protected credential");
    unsafe { CredFree(raw.cast()) };
    parsed.map(Some)
}

#[cfg(windows)]
pub fn delete(slot: SecretSlot) -> Result<()> {
    use windows::core::{HRESULT, PCWSTR};
    use windows::Win32::Foundation::ERROR_NOT_FOUND;
    use windows::Win32::Security::Credentials::{CredDeleteW, CRED_TYPE_GENERIC};

    let target = wide(slot.target());
    match unsafe { CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None) } {
        Ok(()) => Ok(()),
        Err(error) if error.code() == HRESULT::from_win32(ERROR_NOT_FOUND.0) => Ok(()),
        Err(error) => Err(error).context("delete protected credential"),
    }
}

#[cfg(not(windows))]
mod posix_credentials {
    use super::*;
    use std::collections::HashMap;
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::path::{Path, PathBuf};

    pub(super) fn ensure_dir_permissions(dir: &Path) -> Result<()> {
        fs::create_dir_all(dir)?;
        // SECURITY: Enforce restricted 0o700 permissions on the credentials directory
        // on POSIX/Unix so other local users on a multi-user system cannot list or
        // access secret files stored within.
        #[cfg(unix)]
        {
            let mut perms = fs::metadata(dir)?.permissions();
            if perms.mode() & 0o777 != 0o700 {
                perms.set_mode(0o700);
                fs::set_permissions(dir, perms)?;
            }
        }
        Ok(())
    }

    fn credentials_path() -> Result<PathBuf> {
        let dir = dirs::config_dir()
            .ok_or_else(|| anyhow!("could not resolve user config dir"))?
            .join("suflyor");
        ensure_dir_permissions(&dir)?;
        Ok(dir.join("credentials.json"))
    }

    pub(super) fn read_map_from_path(path: &Path) -> Result<HashMap<String, String>> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(HashMap::new()),
            Err(err) => return Err(err.into()),
        };
        serde_json::from_slice(&bytes).map_err(|err| anyhow!("parse credentials store: {err}"))
    }

    fn read_map() -> Result<HashMap<String, String>> {
        let path = credentials_path()?;
        read_map_from_path(&path)
    }

    pub(super) fn write_to_path(path: &Path, bytes: &[u8]) -> Result<()> {
        // SECURITY: Atomic write via temp file prevents truncating or corrupting
        // credentials.json on write/flush failure or process crash.
        let tmp = path.with_extension("tmp");
        #[cfg(unix)]
        {
            use std::io::Write;

            let res = (|| -> Result<()> {
                let mut file = fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .mode(0o600)
                    .open(&tmp)?;
                file.set_permissions(fs::Permissions::from_mode(0o600))?;
                file.write_all(bytes)?;
                file.flush()?;
                fs::rename(&tmp, path)?;
                Ok(())
            })();
            if res.is_err() {
                let _ = fs::remove_file(&tmp);
            }
            res
        }
        #[cfg(not(unix))]
        {
            fs::write(&tmp, bytes)?;
            if let Err(e) = fs::rename(&tmp, path) {
                let _ = fs::remove_file(&tmp);
                return Err(e.into());
            }
            Ok(())
        }
    }

    pub(super) fn write_slot_to_path(path: &Path, slot: SecretSlot, secret: &str) -> Result<()> {
        let trimmed = secret.trim();
        let mut map = read_map_from_path(path)?;
        if trimmed.is_empty() {
            map.remove(slot.target());
        } else {
            map.insert(slot.target().to_string(), trimmed.to_string());
        }
        let bytes = serde_json::to_vec_pretty(&map)?;
        write_to_path(path, &bytes)
    }

    pub fn write(slot: SecretSlot, secret: &str) -> Result<()> {
        let path = credentials_path()?;
        write_slot_to_path(&path, slot, secret)
    }

    pub fn read(slot: SecretSlot) -> Result<Option<String>> {
        let map = read_map()?;
        Ok(map.get(slot.target()).cloned())
    }

    pub fn delete(slot: SecretSlot) -> Result<()> {
        let path = credentials_path()?;
        let mut map = read_map_from_path(&path)?;
        map.remove(slot.target());
        let bytes = serde_json::to_vec_pretty(&map)?;
        write_to_path(&path, &bytes)
    }
}

#[cfg(not(windows))]
pub use posix_credentials::*;

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn secret_slots_are_stable_and_distinct() {
        assert_eq!(SecretSlot::OpenAi.target(), "suflyor/ai/openai/v1");
        assert_eq!(SecretSlot::Anthropic.target(), "suflyor/ai/anthropic/v1");
        assert_eq!(
            SecretSlot::Subscription.target(),
            "suflyor/assistant/subscription/v1"
        );
        let targets = [
            SecretSlot::OpenAi.target(),
            SecretSlot::Anthropic.target(),
            SecretSlot::Subscription.target(),
        ];
        for (index, target) in targets.iter().enumerate() {
            assert!(
                !targets[..index].contains(target),
                "credential targets must be distinct"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn posix_credentials_are_written_with_mode_0600() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().expect("create temp directory");
        let path = temp.path().join("credentials.json");
        posix_credentials::write_to_path(&path, b"secret").expect("create credentials file");
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        posix_credentials::write_to_path(&path, b"updated").expect("update credentials file");
        assert_eq!(std::fs::read(&path).unwrap(), b"updated");
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(
            !path.with_extension("tmp").exists(),
            "temporary file must be cleaned up on completion"
        );
    }

    #[cfg(unix)]
    #[test]
    fn posix_credentials_directory_has_mode_0700() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().expect("create temp directory");
        let dir = temp.path().join("suflyor");
        std::fs::create_dir_all(&dir).expect("create test dir");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();

        posix_credentials::ensure_dir_permissions(&dir).expect("ensure dir permissions");
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn posix_credentials_refuse_to_clobber_corrupt_or_unreadable_store() {
        let temp = tempfile::tempdir().expect("create temp directory");
        let missing = temp.path().join("missing.json");
        assert!(posix_credentials::read_map_from_path(&missing)
            .expect("missing store is empty")
            .is_empty());

        let path = temp.path().join("credentials.json");
        posix_credentials::write_slot_to_path(&path, SecretSlot::Anthropic, "anth-secret")
            .expect("write initial key");
        posix_credentials::write_slot_to_path(&path, SecretSlot::OpenAi, "openai-secret")
            .expect("write second key");
        let map = posix_credentials::read_map_from_path(&path).expect("read valid store");
        assert_eq!(
            map.get(SecretSlot::Anthropic.target()).map(String::as_str),
            Some("anth-secret")
        );
        assert_eq!(
            map.get(SecretSlot::OpenAi.target()).map(String::as_str),
            Some("openai-secret")
        );

        // Corrupt JSON MUST return Err on read AND refuse to overwrite on write.
        std::fs::write(&path, b"{not valid json").expect("corrupt store");
        assert!(posix_credentials::read_map_from_path(&path).is_err());
        assert!(posix_credentials::write_slot_to_path(&path, SecretSlot::OpenAi, "new").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"{not valid json");
    }
}
