// Local secret storage abstraction backed by Windows Credential Manager on Windows
// and an in-memory map for tests or non-default data directories.
use std::{collections::BTreeMap, sync::Mutex};
pub use zeroize::Zeroizing;

pub const MAX_SECRET_BYTES: usize = 2400;
pub const DEFAULT_TARGET_PREFIX: &str = "Open-Delay:";
pub const LAN_SECRET_ACCOUNT: &str = "lan-secret-v1";

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("Invalid secret account name")]
    InvalidAccount,
    #[error("Secret exceeds the maximum allowed size ({MAX_SECRET_BYTES} bytes)")]
    TooLarge,
    #[error("Secret store is unavailable: {0}")]
    Unavailable(String),
    #[error("OS credential store error (code {0})")]
    Os(u32),
}

pub trait SecretStore: Send + Sync {
    fn get_secret(&self, account: &str) -> Result<Option<Zeroizing<String>>, SecretError>;
    fn set_secret(&self, account: &str, value: &str) -> Result<(), SecretError>;
    fn delete_secret(&self, account: &str) -> Result<(), SecretError>;
    fn clear_all(&self) -> Result<usize, SecretError>;
    fn is_persistent(&self) -> bool;
}

fn validate_account(account: &str) -> Result<(), SecretError> {
    if account.is_empty()
        || account.len() > 128
        || !account
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
    {
        return Err(SecretError::InvalidAccount);
    }
    Ok(())
}

fn validate_secret(value: &str) -> Result<(), SecretError> {
    if value.len() > MAX_SECRET_BYTES {
        return Err(SecretError::TooLarge);
    }
    Ok(())
}

#[derive(Default)]
pub struct MemorySecretStore {
    entries: Mutex<BTreeMap<String, Zeroizing<String>>>,
}

impl SecretStore for MemorySecretStore {
    fn get_secret(&self, account: &str) -> Result<Option<Zeroizing<String>>, SecretError> {
        validate_account(account)?;
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(entries.get(account).cloned())
    }

    fn set_secret(&self, account: &str, value: &str) -> Result<(), SecretError> {
        validate_account(account)?;
        validate_secret(value)?;
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        entries.insert(account.to_owned(), Zeroizing::new(value.to_owned()));
        Ok(())
    }

    fn delete_secret(&self, account: &str) -> Result<(), SecretError> {
        validate_account(account)?;
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        entries.remove(account);
        Ok(())
    }

    fn clear_all(&self) -> Result<usize, SecretError> {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let count = entries.len();
        entries.clear();
        Ok(count)
    }

    fn is_persistent(&self) -> bool {
        false
    }
}

#[cfg(windows)]
#[derive(Debug, Clone)]
pub struct WindowsCredentialStore {
    prefix: String,
}

#[cfg(windows)]
impl Default for WindowsCredentialStore {
    fn default() -> Self {
        Self::new(DEFAULT_TARGET_PREFIX)
    }
}

#[cfg(windows)]
impl WindowsCredentialStore {
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    fn encode_wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn target_name(&self, account: &str) -> Result<Vec<u16>, SecretError> {
        validate_account(account)?;
        Ok(Self::encode_wide(&format!("{}{account}", self.prefix)))
    }
}

#[cfg(windows)]
struct CredGuard(*mut core::ffi::c_void);

#[cfg(windows)]
impl Drop for CredGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                windows_sys::Win32::Security::Credentials::CredFree(self.0);
            }
        }
    }
}

#[cfg(windows)]
impl SecretStore for WindowsCredentialStore {
    fn get_secret(&self, account: &str) -> Result<Option<Zeroizing<String>>, SecretError> {
        use windows_sys::Win32::{
            Foundation::{GetLastError, ERROR_NOT_FOUND},
            Security::Credentials::{CredReadW, CREDENTIALW, CRED_TYPE_GENERIC},
        };
        let target = self.target_name(account)?;
        let mut cred_ptr: *mut CREDENTIALW = std::ptr::null_mut();
        let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred_ptr) };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            if code == ERROR_NOT_FOUND {
                return Ok(None);
            }
            return Err(SecretError::Os(code));
        }
        let _guard = CredGuard(cred_ptr.cast());
        if cred_ptr.is_null() {
            return Ok(None);
        }
        let cred = unsafe { &*cred_ptr };
        if cred.CredentialBlobSize == 0 || cred.CredentialBlob.is_null() {
            return Ok(Some(Zeroizing::new(String::new())));
        }
        let raw_slice = unsafe {
            std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize)
        };
        let raw = Zeroizing::new(raw_slice.to_vec());
        // Validate UTF-8 without copying secret bytes into an error value.
        std::str::from_utf8(&raw)
            .map(|text| Some(Zeroizing::new(text.to_owned())))
            .map_err(|_| SecretError::Unavailable("Stored secret is not valid UTF-8".into()))
    }

    fn set_secret(&self, account: &str, value: &str) -> Result<(), SecretError> {
        use windows_sys::Win32::{
            Foundation::{GetLastError, FILETIME},
            Security::Credentials::{
                CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
            },
        };
        let mut target = self.target_name(account)?;
        validate_secret(value)?;
        let mut blob = Zeroizing::new(value.as_bytes().to_vec());
        let blob_ptr = if blob.is_empty() {
            std::ptr::null_mut()
        } else {
            blob.as_mut_ptr()
        };
        let credential = CREDENTIALW {
            Flags: 0,
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_mut_ptr(),
            Comment: std::ptr::null_mut(),
            LastWritten: FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            },
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob_ptr,
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            AttributeCount: 0,
            Attributes: std::ptr::null_mut(),
            TargetAlias: std::ptr::null_mut(),
            UserName: std::ptr::null_mut(),
        };
        let ok = unsafe { CredWriteW(&credential, 0) };
        if ok == 0 {
            return Err(SecretError::Os(unsafe { GetLastError() }));
        }
        Ok(())
    }

    fn delete_secret(&self, account: &str) -> Result<(), SecretError> {
        use windows_sys::Win32::{
            Foundation::{GetLastError, ERROR_NOT_FOUND},
            Security::Credentials::{CredDeleteW, CRED_TYPE_GENERIC},
        };
        let target = self.target_name(account)?;
        let ok = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            if code != ERROR_NOT_FOUND {
                return Err(SecretError::Os(code));
            }
        }
        Ok(())
    }

    fn clear_all(&self) -> Result<usize, SecretError> {
        use windows_sys::Win32::{
            Foundation::{GetLastError, ERROR_NOT_FOUND},
            Security::Credentials::{CredDeleteW, CredEnumerateW, CREDENTIALW, CRED_TYPE_GENERIC},
        };
        let filter = Self::encode_wide(&format!("{}*", self.prefix));
        let mut count: u32 = 0;
        let mut creds_ptr: *mut *mut CREDENTIALW = std::ptr::null_mut();
        let ok = unsafe { CredEnumerateW(filter.as_ptr(), 0, &mut count, &mut creds_ptr) };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            if code == ERROR_NOT_FOUND {
                return Ok(0);
            }
            return Err(SecretError::Os(code));
        }
        let _guard = CredGuard(creds_ptr.cast());
        if creds_ptr.is_null() {
            return Ok(0);
        }
        let entries = unsafe { std::slice::from_raw_parts(creds_ptr, count as usize) };
        let mut removed = 0usize;
        for &entry in entries {
            if entry.is_null() {
                continue;
            }
            let cred = unsafe { &*entry };
            if cred.Type != CRED_TYPE_GENERIC || cred.TargetName.is_null() {
                continue;
            }
            let ok = unsafe { CredDeleteW(cred.TargetName, CRED_TYPE_GENERIC, 0) };
            if ok == 0 {
                let code = unsafe { GetLastError() };
                if code != ERROR_NOT_FOUND {
                    return Err(SecretError::Os(code));
                }
            } else {
                removed += 1;
            }
        }
        Ok(removed)
    }

    fn is_persistent(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_secret_store_crud_and_clear() {
        let store = MemorySecretStore::default();
        assert!(!store.is_persistent());
        assert!(store.get_secret(LAN_SECRET_ACCOUNT).unwrap().is_none());
        store
            .set_secret(LAN_SECRET_ACCOUNT, "first-secret")
            .unwrap();
        assert_eq!(
            store
                .get_secret(LAN_SECRET_ACCOUNT)
                .unwrap()
                .unwrap()
                .as_str(),
            "first-secret"
        );
        store
            .set_secret(LAN_SECRET_ACCOUNT, "second-secret")
            .unwrap();
        assert_eq!(
            store
                .get_secret(LAN_SECRET_ACCOUNT)
                .unwrap()
                .unwrap()
                .as_str(),
            "second-secret"
        );
        store.set_secret("extra.key:1_a-b", "value-2").unwrap();
        store.delete_secret(LAN_SECRET_ACCOUNT).unwrap();
        assert!(store.get_secret(LAN_SECRET_ACCOUNT).unwrap().is_none());
        store.delete_secret(LAN_SECRET_ACCOUNT).unwrap();
        assert_eq!(store.clear_all().unwrap(), 1);
        assert_eq!(store.clear_all().unwrap(), 0);
        assert!(store.get_secret("extra.key:1_a-b").unwrap().is_none());
    }

    #[test]
    fn invalid_accounts_and_oversized_secrets_are_rejected() {
        let store = MemorySecretStore::default();
        let too_long_account = "a".repeat(129);
        for bad in [
            "",
            too_long_account.as_str(),
            "bad space",
            "bad/slash",
            "bad\\slash",
            "café",
            "line\nbreak",
        ] {
            assert!(matches!(
                store.get_secret(bad),
                Err(SecretError::InvalidAccount)
            ));
            assert!(matches!(
                store.set_secret(bad, "ok"),
                Err(SecretError::InvalidAccount)
            ));
            assert!(matches!(
                store.delete_secret(bad),
                Err(SecretError::InvalidAccount)
            ));
        }
        let max_value = "x".repeat(MAX_SECRET_BYTES);
        store.set_secret(LAN_SECRET_ACCOUNT, &max_value).unwrap();
        assert_eq!(
            store
                .get_secret(LAN_SECRET_ACCOUNT)
                .unwrap()
                .unwrap()
                .as_str(),
            max_value
        );
        let too_big = "x".repeat(MAX_SECRET_BYTES + 1);
        assert!(matches!(
            store.set_secret(LAN_SECRET_ACCOUNT, &too_big),
            Err(SecretError::TooLarge)
        ));
    }

    #[test]
    fn secret_error_display_and_debug_never_leak() {
        let sentinel = "super-sensitive-token-987654321";
        let store = MemorySecretStore::default();
        let oversized = format!("{sentinel}{}", "x".repeat(MAX_SECRET_BYTES));
        let err = store
            .set_secret(LAN_SECRET_ACCOUNT, &oversized)
            .unwrap_err();
        let display = format!("{err}");
        let debug = format!("{err:?}");
        assert!(!display.contains(sentinel));
        assert!(!debug.contains(sentinel));

        for variant in [
            SecretError::InvalidAccount,
            SecretError::TooLarge,
            SecretError::Unavailable("credential backend offline".into()),
            SecretError::Os(5),
        ] {
            assert!(!format!("{variant}").contains(sentinel));
            assert!(!format!("{variant:?}").contains(sentinel));
        }
    }

    #[cfg(windows)]
    struct CleanupGuard(WindowsCredentialStore);

    #[cfg(windows)]
    impl Drop for CleanupGuard {
        fn drop(&mut self) {
            let _ = self.0.clear_all();
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_credential_store_roundtrip_and_clear() {
        let prefix = format!("Open-Delay-Test-{}:", uuid::Uuid::new_v4());
        let store = WindowsCredentialStore::new(prefix);
        let _cleanup = CleanupGuard(store.clone());
        assert!(store.is_persistent());
        assert!(store.get_secret(LAN_SECRET_ACCOUNT).unwrap().is_none());
        store.set_secret(LAN_SECRET_ACCOUNT, "secret-v1").unwrap();
        assert_eq!(
            store
                .get_secret(LAN_SECRET_ACCOUNT)
                .unwrap()
                .unwrap()
                .as_str(),
            "secret-v1"
        );
        store.set_secret(LAN_SECRET_ACCOUNT, "secret-v2").unwrap();
        assert_eq!(
            store
                .get_secret(LAN_SECRET_ACCOUNT)
                .unwrap()
                .unwrap()
                .as_str(),
            "secret-v2"
        );
        store.set_secret("secondary-test", "other-value").unwrap();
        assert_eq!(store.clear_all().unwrap(), 2);
        assert!(store.get_secret(LAN_SECRET_ACCOUNT).unwrap().is_none());
        assert!(store.get_secret("secondary-test").unwrap().is_none());
        assert_eq!(store.clear_all().unwrap(), 0);
    }
}
