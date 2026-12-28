//! Single-instance application guard using a named Win32 mutex.

use core::ffi::c_void;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, SetLastError, ERROR_ALREADY_EXISTS, HANDLE, WIN32_ERROR,
};
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex};

pub const DEFAULT_MUTEX_NAME: &str = "Local\\GlossaTranslatorMutex_v1";

/// Ensures only one instance of Glossa runs at a time via a named Win32 mutex.
#[derive(Debug)]
pub struct SingleInstanceGuard {
    name: String,
    handle: Option<isize>,
}

impl SingleInstanceGuard {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            handle: None,
        }
    }

    pub fn default_guard() -> Self {
        Self::new(DEFAULT_MUTEX_NAME)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn is_acquired(&self) -> bool {
        self.handle.is_some()
    }

    /// Attempt to acquire the named mutex. Returns `false` if another instance already holds it.
    pub fn acquire(&mut self) -> bool {
        if self.handle.is_some() {
            return true;
        }

        let wide_name: Vec<u16> = self
            .name
            .encode_utf16()
            .chain(core::iter::once(0))
            .collect();

        unsafe {
            SetLastError(WIN32_ERROR(0));
            let created = CreateMutexW(None, false, PCWSTR(wide_name.as_ptr()));
            let last_error = GetLastError();

            let Ok(handle) = created else {
                return false;
            };
            if handle.is_invalid() {
                return false;
            }

            if last_error == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(handle);
                return false;
            }

            self.handle = Some(handle.0 as isize);
            true
        }
    }

    /// Release and close the mutex handle if currently held.
    pub fn release(&mut self) {
        let Some(raw) = self.handle.take() else {
            return;
        };
        let handle = HANDLE(raw as *mut c_void);
        unsafe {
            let _ = ReleaseMutex(handle);
            let _ = CloseHandle(handle);
        }
    }
}

impl Default for SingleInstanceGuard {
    fn default() -> Self {
        Self::default_guard()
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn acquire_conflict_and_reacquire() {
        let mutex_name = format!("Local\\GlossaRsUnitTestMutex_{}", Uuid::new_v4().simple());
        let mut first = SingleInstanceGuard::new(mutex_name.clone());
        let mut second = SingleInstanceGuard::new(mutex_name.clone());

        assert_eq!(first.name(), mutex_name);
        assert!(!first.is_acquired());

        assert!(first.acquire());
        assert!(first.is_acquired());
        // Calling acquire again on the same held guard is idempotent.
        assert!(first.acquire());

        // Second guard for the same name must fail while first holds it.
        assert!(!second.acquire());
        assert!(!second.is_acquired());

        // Releasing first allows second to acquire.
        first.release();
        assert!(!first.is_acquired());

        assert!(second.acquire());
        assert!(second.is_acquired());

        second.release();
        assert!(!second.is_acquired());
    }

    #[test]
    fn drop_releases_mutex() {
        let mutex_name = format!("Local\\GlossaRsDropTestMutex_{}", Uuid::new_v4().simple());
        {
            let mut first = SingleInstanceGuard::new(mutex_name.clone());
            assert!(first.acquire());
        }
        let mut second = SingleInstanceGuard::new(mutex_name);
        assert!(second.acquire());
        second.release();
    }

    #[test]
    fn default_guard_uses_default_name() {
        let guard = SingleInstanceGuard::default_guard();
        assert_eq!(guard.name(), DEFAULT_MUTEX_NAME);
        assert!(!guard.is_acquired());
    }
}
