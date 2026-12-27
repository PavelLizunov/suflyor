//! Windows process-lifecycle primitives.
//!
//! Emergency relaunch starts the replacement process before the old one exits.
//! The named mutex makes the child wait before registering hotkeys or showing a
//! second overlay bar.

/// Owns the single-instance named mutex for this process's lifetime; releasing
/// it (drop / process exit) lets a waiting relaunch child proceed. Keep the
/// returned guard alive in `main` (e.g. `let _singleton = ...;`).
pub struct SingletonGuard {
    handle: windows::Win32::Foundation::HANDLE,
}

impl Drop for SingletonGuard {
    fn drop(&mut self) {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::ReleaseMutex;
        unsafe {
            let _ = ReleaseMutex(self.handle);
            let _ = CloseHandle(self.handle);
        }
    }
}

const SINGLETON_MUTEX_NAME: windows::core::PCWSTR =
    windows::core::w!("Global\\suflyor-overlay-singleton");

/// A timeout is an ordinary second launch. OS errors must reach the caller.
pub fn acquire_singleton(
    wait_ms: u32,
) -> Result<Option<SingletonGuard>, Box<dyn std::error::Error>> {
    use windows::Win32::Foundation::{CloseHandle, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};
    unsafe {
        // CreateMutexW returns a handle to the existing mutex if one exists
        // (initial-owner=false: we don't own it until WaitForSingleObject).
        let handle = CreateMutexW(None, false, SINGLETON_MUTEX_NAME)?;
        if handle.is_invalid() {
            return Err("CreateMutexW returned invalid handle".into());
        }
        let wait = WaitForSingleObject(handle, wait_ms);
        if wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED {
            return Ok(Some(SingletonGuard { handle }));
        }
        let error = std::io::Error::last_os_error();
        let _ = CloseHandle(handle);
        if wait == WAIT_TIMEOUT {
            Ok(None)
        } else {
            Err(error.into())
        }
    }
}
