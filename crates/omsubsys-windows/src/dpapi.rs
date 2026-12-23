//! Per-user DPAPI wrappers with UI suppressed.

use crate::secret::Secret;
use crate::sys::last_error;
use std::io;
use std::ptr;
use std::slice;
use windows_sys::Win32::Foundation::{HLOCAL, LocalFree};
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use zeroize::Zeroize;

fn blob_for(data: &[u8]) -> io::Result<CRYPT_INTEGER_BLOB> {
    let length = u32::try_from(data.len()).map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidInput, "secret is too large for DPAPI")
    })?;
    Ok(CRYPT_INTEGER_BLOB {
        cbData: length,
        // DPAPI only reads the input buffer; the API type is non-const.
        pbData: data.as_ptr().cast_mut(),
    })
}

/// Take ownership of a DPAPI-allocated output blob, copy it, zero it and free it.
fn take_blob(blob: CRYPT_INTEGER_BLOB) -> io::Result<Vec<u8>> {
    if blob.pbData.is_null() {
        return Err(io::Error::other("DPAPI returned a null buffer"));
    }
    // SAFETY: On success DPAPI returns `cbData` bytes in a LocalAlloc buffer.
    let output = unsafe { slice::from_raw_parts(blob.pbData, blob.cbData as usize) }.to_vec();
    // SAFETY: Same live buffer; zero it before returning it to the allocator.
    unsafe { slice::from_raw_parts_mut(blob.pbData, blob.cbData as usize) }.zeroize();
    // SAFETY: Buffer was allocated by DPAPI using LocalAlloc.
    unsafe {
        LocalFree(blob.pbData as HLOCAL);
    }
    Ok(output)
}

pub(crate) fn protect(plaintext: &[u8]) -> io::Result<Vec<u8>> {
    let input = blob_for(plaintext)?;
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: Input and output pointers are valid. Per-user scope is selected
    // by omitting CRYPTPROTECT_LOCAL_MACHINE; UI_FORBIDDEN prevents prompts.
    let ok = unsafe {
        CryptProtectData(
            &input,
            ptr::null(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        return Err(last_error());
    }
    take_blob(output)
}

pub(crate) fn unprotect(ciphertext: &[u8]) -> io::Result<Secret> {
    let input = blob_for(ciphertext)?;
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: Input and output pointers are valid and UI is suppressed.
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            ptr::null_mut(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        return Err(last_error());
    }
    Ok(Secret::new(take_blob(output)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secret::{read_protected_secret, write_protected_secret};

    #[test]
    fn dpapi_round_trip_hides_plaintext_and_rejects_tampering() {
        let plaintext = b"correct horse battery staple";
        let ciphertext = crate::secret::protect_secret(plaintext).unwrap();
        assert_ne!(ciphertext, plaintext);
        assert!(!ciphertext.windows(plaintext.len()).any(|w| w == plaintext));

        let secret = crate::secret::unprotect_secret(&ciphertext).unwrap();
        assert_eq!(secret.expose_secret(), plaintext);
        assert_eq!(format!("{secret:?}"), "Secret(<redacted>)");

        let mut tampered = ciphertext.clone();
        tampered[0] ^= 0xff;
        assert!(crate::secret::unprotect_secret(&tampered).is_err());
    }

    #[test]
    fn protected_secret_file_round_trips_without_plaintext() {
        struct RemoveFileOnDrop(std::path::PathBuf);
        impl Drop for RemoveFileOnDrop {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }

        let name = crate::random_token().unwrap();
        let path =
            std::env::temp_dir().join(format!("omsubsys-dpapi-test-{}.bin", name.expose_secret()));
        let _cleanup = RemoveFileOnDrop(path.clone());
        let secret = Secret::new(b"sudo-password-for-vm".to_vec());
        write_protected_secret(&path, &secret).unwrap();

        let on_disk = std::fs::read(&path).unwrap();
        assert!(
            !on_disk
                .windows(secret.len())
                .any(|w| w == secret.expose_secret())
        );

        let restored = read_protected_secret(&path).unwrap();
        assert_eq!(restored.expose_secret(), secret.expose_secret());
    }
}
