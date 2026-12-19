//! The database key: 32 random bytes, kept hex-encoded in the OS credential
//! store (Windows Credential Manager on Windows, target
//! `tech.softnetics.laab/database-key`).

use anyhow::{Result, bail};

pub const SERVICE: &str = "tech.softnetics.laab";
pub const ACCOUNT: &str = "database-key";
#[cfg(target_os = "windows")]
const TARGET: &str = "tech.softnetics.laab/database-key";

/// Length in bytes of the raw database key.
pub const RAW_KEY_LEN: usize = 32;
/// Length in ASCII characters of the hex-encoded database key.
pub const HEX_KEY_LEN: usize = RAW_KEY_LEN * 2;

/// Hex-encodes a 32-byte raw key into a 64-character lowercase hex string.
pub fn encode_key(raw: &[u8; RAW_KEY_LEN]) -> String {
    hex::encode(raw)
}

/// Validates that `key` is a 64-character ASCII hexadecimal string.
pub fn validate_key(key: &str) -> Result<()> {
    if key.len() != HEX_KEY_LEN || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("the credential item {SERVICE}/{ACCOUNT} is not a valid 64-char hex database key");
    }
    Ok(())
}

/// Generates a new cryptographically random 64-character hex database key.
pub fn generate_key() -> Result<String> {
    let mut raw = [0u8; RAW_KEY_LEN];
    getrandom::getrandom(&mut raw)
        .map_err(|e| anyhow::anyhow!("generate random database key: {e}"))?;
    Ok(encode_key(&raw))
}

/// The stored key, or a newly generated one saved to Windows Credential Manager
/// if none exists yet.
#[cfg(target_os = "windows")]
pub fn database_key() -> Result<String> {
    if let Some(key) = win::read_key(TARGET)? {
        return Ok(key);
    }
    let key = generate_key()?;
    win::write_key(TARGET, ACCOUNT, &key)?;
    Ok(key)
}

#[cfg(not(target_os = "windows"))]
pub fn database_key() -> Result<String> {
    bail!("database encryption needs the Windows Credential Manager")
}

#[cfg(target_os = "windows")]
mod win {
    use std::ptr;

    use anyhow::{Context, Result, bail};
    use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, GetLastError};
    use windows_sys::Win32::Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredFree, CredReadW,
        CredWriteW,
    };

    use super::validate_key;

    fn to_wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn read_key(target: &str) -> Result<Option<String>> {
        let target_w = to_wide_nul(target);
        let mut cred_ptr: *mut CREDENTIALW = ptr::null_mut();

        // SAFETY: `target_w` is NUL-terminated UTF-16 and `cred_ptr` is a valid out-pointer.
        let ok = unsafe { CredReadW(target_w.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred_ptr) };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            if err == ERROR_NOT_FOUND {
                return Ok(None);
            }
            bail!("อ่านกุญแจฐานข้อมูลจาก Windows Credential Manager ไม่ได้ (error {err})");
        }

        // SAFETY: On success `cred_ptr` points to a valid `CREDENTIALW` allocated by CredReadW,
        // and must be released with `CredFree` before any fallible conversion.
        let raw_bytes = unsafe {
            let cred = &*cred_ptr;
            let bytes = if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize)
                    .to_vec()
            };
            CredFree(cred_ptr.cast());
            bytes
        };
        let result = String::from_utf8(raw_bytes).context("credential blob is not valid UTF-8")?;

        validate_key(&result)?;
        Ok(Some(result))
    }

    pub fn write_key(target: &str, account: &str, key: &str) -> Result<()> {
        validate_key(key)?;
        let mut target_w = to_wide_nul(target);
        let mut user_w = to_wide_nul(account);
        let mut blob = key.as_bytes().to_vec();

        let cred = CREDENTIALW {
            Flags: 0,
            Type: CRED_TYPE_GENERIC,
            TargetName: target_w.as_mut_ptr(),
            Comment: ptr::null_mut(),
            LastWritten: windows_sys::Win32::Foundation::FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            },
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            AttributeCount: 0,
            Attributes: ptr::null_mut(),
            TargetAlias: ptr::null_mut(),
            UserName: user_w.as_mut_ptr(),
        };

        // SAFETY: All pointers in `cred` remain valid for the duration of `CredWriteW`.
        let ok = unsafe { CredWriteW(&cred, 0) };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            bail!("บันทึกกุญแจฐานข้อมูลลง Windows Credential Manager ไม่ได้ (error {err})");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_and_validates_64_char_hex_key() {
        let raw = [0xab_u8; RAW_KEY_LEN];
        let encoded = encode_key(&raw);
        assert_eq!(encoded.len(), HEX_KEY_LEN);
        assert!(validate_key(&encoded).is_ok());

        let generated = generate_key().expect("generate random key");
        assert_eq!(generated.len(), HEX_KEY_LEN);
        assert!(validate_key(&generated).is_ok());

        // Uppercase hex is also valid ASCII hex.
        assert!(validate_key(&generated.to_ascii_uppercase()).is_ok());

        // Distinct calls produce distinct keys.
        let another = generate_key().expect("generate second key");
        assert_ne!(generated, another);
    }

    #[test]
    fn rejects_invalid_keys() {
        assert!(validate_key("").is_err());
        assert!(validate_key("abcd").is_err());
        assert!(validate_key(&"0".repeat(63)).is_err());
        assert!(validate_key(&"0".repeat(65)).is_err());
        assert!(validate_key(&format!("{}z", "a".repeat(63))).is_err());
    }
}
