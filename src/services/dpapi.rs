use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use std::ptr;
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

/// Encrypts UTF-8 plaintext with Windows DPAPI (`CurrentUser` scope, no entropy) and returns Base64.
/// 100% compatible with .NET `ProtectedData.Protect(utf8Bytes, null, DataProtectionScope.CurrentUser)`.
pub fn protect_string(plain_text: &str) -> Result<String, String> {
    if plain_text.is_empty() {
        return Ok(String::new());
    }
    let bytes = plain_text.as_bytes();
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };

    unsafe {
        CryptProtectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(|e| format!("DPAPI CryptProtectData failed: {e}"))?;

        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let encoded = BASE64.encode(slice);
        let _ = LocalFree(HLOCAL(output.pbData as *mut _));
        Ok(encoded)
    }
}

/// Decrypts a Base64-encoded DPAPI blob (`CurrentUser` scope, no entropy) into UTF-8 plaintext.
/// Returns empty string on failure, matching C# `SettingsService.UnprotectString`.
pub fn unprotect_string(protected_b64: &str) -> String {
    if protected_b64.trim().is_empty() {
        return String::new();
    }
    let Ok(mut encrypted) = BASE64.decode(protected_b64.trim()) else {
        return String::new();
    };
    if encrypted.is_empty() {
        return String::new();
    }
    let input = CRYPT_INTEGER_BLOB {
        cbData: encrypted.len() as u32,
        pbData: encrypted.as_mut_ptr(),
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };

    unsafe {
        if CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .is_err()
        {
            return String::new();
        }
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let decoded = String::from_utf8_lossy(slice).into_owned();
        let _ = LocalFree(HLOCAL(output.pbData as *mut _));
        decoded
    }
}
