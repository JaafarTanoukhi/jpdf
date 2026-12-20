//! Windows cryptography glue for the AI feature: OS random bytes, DPAPI secret
//! protection and RS256 signature verification through CNG (`bcrypt.dll`).
//!
//! Like `http.rs` and the updater, the AI providers are Windows-first and call
//! the OS primitives directly instead of linking a crypto crate.

use std::ffi::c_void;

/// Generate cryptographically secure random bytes.
#[cfg(target_os = "windows")]
pub fn random_bytes(len: usize) -> Result<Vec<u8>, String> {
    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(
            algorithm: *mut c_void,
            buffer: *mut u8,
            len: u32,
            flags: u32,
        ) -> i32;
    }
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    let len_u32 = u32::try_from(len).map_err(|_| "Random buffer is too large.".to_string())?;
    let mut out = vec![0u8; len];
    if len_u32 > 0 {
        // SAFETY: the buffer is valid for `len_u32` bytes; the null algorithm
        // handle is required when using the system-preferred RNG flag.
        let status = unsafe {
            BCryptGenRandom(
                std::ptr::null_mut(),
                out.as_mut_ptr(),
                len_u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status != 0 {
            return Err(nt_error("Couldn't generate random bytes", status));
        }
    }
    Ok(out)
}

#[cfg(not(target_os = "windows"))]
pub fn random_bytes(_len: usize) -> Result<Vec<u8>, String> {
    Err("AI features are only supported on Windows.".to_string())
}

#[cfg(target_os = "windows")]
fn nt_error(context: &str, status: i32) -> String {
    format!("{context} (Windows status 0x{:08X}).", status as u32)
}

#[cfg(target_os = "windows")]
fn wide(text: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(text)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Encrypt bytes for the current Windows user with DPAPI.
#[cfg(target_os = "windows")]
pub fn dpapi_protect(plaintext: &[u8]) -> Result<Vec<u8>, String> {
    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }
    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(
            data_in: *const DataBlob,
            description: *const u16,
            entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt: *const c_void,
            flags: u32,
            data_out: *mut DataBlob,
        ) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }
    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;
    let len = u32::try_from(plaintext.len()).map_err(|_| "Secret is too large.".to_string())?;
    if len == 0 {
        return Err("Refusing to protect an empty secret.".to_string());
    }
    let input = DataBlob {
        cb_data: len,
        pb_data: plaintext.as_ptr() as *mut u8,
    };
    let description = wide("jpdf AI credentials");
    let mut output = DataBlob {
        cb_data: 0,
        pb_data: std::ptr::null_mut(),
    };
    // SAFETY: input points to a live slice for the duration of the call, the
    // description is NUL-terminated UTF-16, and output is a valid out-pointer.
    let ok = unsafe {
        CryptProtectData(
            &input,
            description.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        let code = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        return Err(format!(
            "Couldn't encrypt saved credentials for this Windows user (error {code})."
        ));
    }
    // SAFETY: on success DPAPI allocated output.pb_data with LocalAlloc-compatible memory.
    let bytes = unsafe {
        let slice = if output.pb_data.is_null() || output.cb_data == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(output.pb_data, output.cb_data as usize).to_vec()
        };
        LocalFree(output.pb_data.cast::<c_void>());
        slice
    };
    Ok(bytes)
}

#[cfg(target_os = "windows")]
pub fn dpapi_unprotect(ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }
    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptUnprotectData(
            data_in: *const DataBlob,
            description: *mut *const u16,
            entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt: *const c_void,
            flags: u32,
            data_out: *mut DataBlob,
        ) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }
    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;
    let len =
        u32::try_from(ciphertext.len()).map_err(|_| "Encrypted secret is too large.".to_string())?;
    if len == 0 {
        return Err("Saved credentials are empty.".to_string());
    }
    let input = DataBlob {
        cb_data: len,
        pb_data: ciphertext.as_ptr() as *mut u8,
    };
    let mut output = DataBlob {
        cb_data: 0,
        pb_data: std::ptr::null_mut(),
    };
    // SAFETY: input points to a live slice; output is a valid out-pointer.
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        let code = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        return Err(format!(
            "Saved credentials couldn't be decrypted for this Windows user (error {code})."
        ));
    }
    // SAFETY: output buffer was allocated by DPAPI and is copied before LocalFree.
    let bytes = unsafe {
        let slice = if output.pb_data.is_null() || output.cb_data == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(output.pb_data, output.cb_data as usize).to_vec()
        };
        LocalFree(output.pb_data.cast::<c_void>());
        slice
    };
    Ok(bytes)
}

#[cfg(not(target_os = "windows"))]
pub fn dpapi_protect(_plaintext: &[u8]) -> Result<Vec<u8>, String> {
    Err("AI features are only supported on Windows.".to_string())
}

#[cfg(not(target_os = "windows"))]
pub fn dpapi_unprotect(_ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    Err("AI features are only supported on Windows.".to_string())
}

/// Verify an RS256 JWT signature against a JWK's base64url modulus/exponent.
/// Returns `Ok(false)` when the signature does not match.
#[cfg(target_os = "windows")]
pub fn verify_rs256(
    jwk_n: &str,
    jwk_e: &str,
    signing_input: &[u8],
    signature: &[u8],
) -> Result<bool, String> {
    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptOpenAlgorithmProvider(
            algorithm: *mut *mut c_void,
            alg_id: *const u16,
            implementation: *const u16,
            flags: u32,
        ) -> i32;
        fn BCryptCloseAlgorithmProvider(algorithm: *mut c_void, flags: u32) -> i32;
        fn BCryptImportKeyPair(
            algorithm: *mut c_void,
            import_key: *mut c_void,
            blob_type: *const u16,
            key: *mut *mut c_void,
            input: *const u8,
            input_len: u32,
            flags: u32,
        ) -> i32;
        fn BCryptDestroyKey(key: *mut c_void) -> i32;
        fn BCryptVerifySignature(
            key: *mut c_void,
            padding_info: *const c_void,
            hash: *const u8,
            hash_len: u32,
            signature: *const u8,
            signature_len: u32,
            flags: u32,
        ) -> i32;
        fn BCryptCreateHash(
            algorithm: *mut c_void,
            hash: *mut *mut c_void,
            hash_object: *mut u8,
            hash_object_len: u32,
            secret: *const u8,
            secret_len: u32,
            flags: u32,
        ) -> i32;
        fn BCryptHashData(hash: *mut c_void, input: *const u8, input_len: u32, flags: u32) -> i32;
        fn BCryptFinishHash(
            hash: *mut c_void,
            output: *mut u8,
            output_len: u32,
            flags: u32,
        ) -> i32;
        fn BCryptDestroyHash(hash: *mut c_void) -> i32;
    }

    struct Alg(*mut c_void);
    impl Drop for Alg {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    BCryptCloseAlgorithmProvider(self.0, 0);
                }
            }
        }
    }
    struct Key(*mut c_void);
    impl Drop for Key {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    BCryptDestroyKey(self.0);
                }
            }
        }
    }
    struct Hash(*mut c_void);
    impl Drop for Hash {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    BCryptDestroyHash(self.0);
                }
            }
        }
    }

    let modulus_raw =
        super::util::base64url_decode(jwk_n).map_err(|_| "Invalid JWK modulus.".to_string())?;
    let exponent_raw =
        super::util::base64url_decode(jwk_e).map_err(|_| "Invalid JWK exponent.".to_string())?;
    fn trim(bytes: &[u8]) -> &[u8] {
        let first = bytes.iter().position(|byte| *byte != 0).unwrap_or(bytes.len());
        &bytes[first..]
    }
    let modulus = trim(&modulus_raw);
    let exponent = trim(&exponent_raw);
    if modulus.is_empty() || exponent.is_empty() {
        return Err("Invalid RSA public key.".to_string());
    }
    let modulus_bits = (modulus.len() - 1) * 8 + (8 - modulus[0].leading_zeros() as usize);
    if modulus_bits > 16384 {
        return Err("RSA key is too large.".to_string());
    }

    const BCRYPT_RSAPUBLIC_MAGIC: u32 = 0x3141_5352; // "RSA1"
    let mut blob = Vec::with_capacity(24 + exponent.len() + modulus.len());
    blob.extend_from_slice(&BCRYPT_RSAPUBLIC_MAGIC.to_le_bytes());
    blob.extend_from_slice(&(modulus_bits as u32).to_le_bytes());
    blob.extend_from_slice(&(exponent.len() as u32).to_le_bytes());
    blob.extend_from_slice(&(modulus.len() as u32).to_le_bytes());
    blob.extend_from_slice(&0u32.to_le_bytes()); // cbPrime1
    blob.extend_from_slice(&0u32.to_le_bytes()); // cbPrime2
    blob.extend_from_slice(exponent);
    blob.extend_from_slice(modulus);

    let rsa_alg = wide("RSA");
    let mut rsa_handle = std::ptr::null_mut();
    // SAFETY: rsa_alg is NUL-terminated UTF-16 and rsa_handle is a valid out-pointer.
    let status = unsafe {
        BCryptOpenAlgorithmProvider(&mut rsa_handle, rsa_alg.as_ptr(), std::ptr::null(), 0)
    };
    if status != 0 {
        return Err(nt_error("Couldn't open the Windows RSA provider", status));
    }
    let rsa_alg = Alg(rsa_handle);

    let blob_type = wide("RSAPUBLICBLOB");
    let mut key = std::ptr::null_mut();
    // SAFETY: all pointers are live for the duration of the call.
    let status = unsafe {
        BCryptImportKeyPair(
            rsa_alg.0,
            std::ptr::null_mut(),
            blob_type.as_ptr(),
            &mut key,
            blob.as_ptr(),
            blob.len() as u32,
            0,
        )
    };
    if status != 0 {
        return Err(nt_error("Couldn't import the RSA public key", status));
    }
    let key = Key(key);

    let sha_alg = wide("SHA256");
    let mut hash_alg = std::ptr::null_mut();
    // SAFETY: sha_alg is NUL-terminated UTF-16 and hash_alg is a valid out-pointer.
    let status = unsafe {
        BCryptOpenAlgorithmProvider(&mut hash_alg, sha_alg.as_ptr(), std::ptr::null(), 0)
    };
    if status != 0 {
        return Err(nt_error("Couldn't open the Windows SHA-256 provider", status));
    }
    let hash_alg = Alg(hash_alg);

    let mut hash = std::ptr::null_mut();
    // SAFETY: hash is a valid out-pointer; no hash object buffer is needed.
    let status = unsafe {
        BCryptCreateHash(hash_alg.0, &mut hash, std::ptr::null_mut(), 0, std::ptr::null(), 0, 0)
    };
    if status != 0 {
        return Err(nt_error("Couldn't create the SHA-256 hash", status));
    }
    let hash = Hash(hash);
    // SAFETY: signing_input is a live slice.
    let status = unsafe {
        BCryptHashData(
            hash.0,
            signing_input.as_ptr(),
            signing_input.len() as u32,
            0,
        )
    };
    if status != 0 {
        return Err(nt_error("Couldn't hash the signed data", status));
    }
    let mut digest = [0u8; 32];
    // SAFETY: digest is 32 bytes, matching SHA-256 output.
    let status = unsafe { BCryptFinishHash(hash.0, digest.as_mut_ptr(), digest.len() as u32, 0) };
    if status != 0 {
        return Err(nt_error("Couldn't finish the SHA-256 hash", status));
    }

    #[repr(C)]
    struct Pkcs1PaddingInfo {
        alg_id: *const u16,
    }
    let padding = Pkcs1PaddingInfo {
        alg_id: sha_alg.as_ptr(),
    };
    const BCRYPT_PAD_PKCS1: u32 = 0x0000_0002;
    // SAFETY: key, digest, signature and padding info are live; the signature
    // length is checked by CNG. A non-zero status means verification failed.
    let status = unsafe {
        BCryptVerifySignature(
            key.0,
            (&padding as *const Pkcs1PaddingInfo).cast::<c_void>(),
            digest.as_ptr(),
            digest.len() as u32,
            signature.as_ptr(),
            signature.len() as u32,
            BCRYPT_PAD_PKCS1,
        )
    };
    Ok(status == 0)
}

#[cfg(not(target_os = "windows"))]
pub fn verify_rs256(
    _jwk_n: &str,
    _jwk_e: &str,
    _signing_input: &[u8],
    _signature: &[u8],
) -> Result<bool, String> {
    Err("AI features are only supported on Windows.".to_string())
}

/// Test-only RSA signing helper: generates an ephemeral CNG key pair so OAuth
/// and ID-token tests can sign real RS256 tokens against a local JWKS server.
#[cfg(all(test, target_os = "windows"))]
pub(crate) mod test_support {
    use std::ffi::c_void;

    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptOpenAlgorithmProvider(
            algorithm: *mut *mut c_void,
            alg_id: *const u16,
            implementation: *const u16,
            flags: u32,
        ) -> i32;
        fn BCryptCloseAlgorithmProvider(algorithm: *mut c_void, flags: u32) -> i32;
        fn BCryptGenerateKeyPair(
            algorithm: *mut c_void,
            key: *mut *mut c_void,
            length: u32,
            flags: u32,
        ) -> i32;
        fn BCryptFinalizeKeyPair(key: *mut c_void, flags: u32) -> i32;
        fn BCryptExportKey(
            key: *mut c_void,
            export_key: *mut c_void,
            blob_type: *const u16,
            output: *mut u8,
            output_len: u32,
            result: *mut u32,
            flags: u32,
        ) -> i32;
        fn BCryptDestroyKey(key: *mut c_void) -> i32;
        fn BCryptCreateHash(
            algorithm: *mut c_void,
            hash: *mut *mut c_void,
            hash_object: *mut u8,
            hash_object_len: u32,
            secret: *const u8,
            secret_len: u32,
            flags: u32,
        ) -> i32;
        fn BCryptHashData(hash: *mut c_void, input: *const u8, input_len: u32, flags: u32) -> i32;
        fn BCryptFinishHash(
            hash: *mut c_void,
            output: *mut u8,
            output_len: u32,
            flags: u32,
        ) -> i32;
        fn BCryptDestroyHash(hash: *mut c_void) -> i32;
        fn BCryptSignHash(
            key: *mut c_void,
            padding_info: *const c_void,
            hash: *const u8,
            hash_len: u32,
            signature: *mut u8,
            signature_len: u32,
            result: *mut u32,
            flags: u32,
        ) -> i32;
    }

    pub(crate) struct SigningKey {
        key: *mut c_void,
        rsa_alg: *mut c_void,
        sha_alg: *mut c_void,
        pub jwk_n: String,
        pub jwk_e: String,
    }

    impl SigningKey {
        pub fn generate() -> Self {
            let rsa = super::wide("RSA");
            let sha = super::wide("SHA256");
            let public_blob = super::wide("RSAPUBLICBLOB");
            let mut rsa_alg = std::ptr::null_mut();
            let mut sha_alg = std::ptr::null_mut();
            assert_eq!(unsafe {
                BCryptOpenAlgorithmProvider(&mut rsa_alg, rsa.as_ptr(), std::ptr::null(), 0)
            }, 0);
            assert_eq!(unsafe {
                BCryptOpenAlgorithmProvider(&mut sha_alg, sha.as_ptr(), std::ptr::null(), 0)
            }, 0);
            let mut key = std::ptr::null_mut();
            assert_eq!(unsafe { BCryptGenerateKeyPair(rsa_alg, &mut key, 2048, 0) }, 0);
            assert_eq!(unsafe { BCryptFinalizeKeyPair(key, 0) }, 0);
            let mut len = 0u32;
            assert_eq!(unsafe {
                BCryptExportKey(
                    key,
                    std::ptr::null_mut(),
                    public_blob.as_ptr(),
                    std::ptr::null_mut(),
                    0,
                    &mut len,
                    0,
                )
            }, 0);
            let mut blob = vec![0u8; len as usize];
            assert_eq!(unsafe {
                BCryptExportKey(
                    key,
                    std::ptr::null_mut(),
                    public_blob.as_ptr(),
                    blob.as_mut_ptr(),
                    len,
                    &mut len,
                    0,
                )
            }, 0);
            let exponent_len = u32::from_le_bytes(blob[8..12].try_into().unwrap()) as usize;
            let modulus_len = u32::from_le_bytes(blob[12..16].try_into().unwrap()) as usize;
            let exponent = &blob[24..24 + exponent_len];
            let modulus = &blob[24 + exponent_len..24 + exponent_len + modulus_len];
            Self {
                key,
                rsa_alg,
                sha_alg,
                jwk_n: super::super::util::base64url_encode(modulus),
                jwk_e: super::super::util::base64url_encode(exponent),
            }
        }

        pub fn sign(&self, input: &[u8]) -> Vec<u8> {
            #[repr(C)]
            struct Pkcs1PaddingInfo {
                alg_id: *const u16,
            }
            let sha = super::wide("SHA256");
            let mut hash = std::ptr::null_mut();
            assert_eq!(unsafe {
                BCryptCreateHash(
                    self.sha_alg,
                    &mut hash,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null(),
                    0,
                    0,
                )
            }, 0);
            assert_eq!(unsafe {
                BCryptHashData(hash, input.as_ptr(), input.len() as u32, 0)
            }, 0);
            let mut digest = [0u8; 32];
            assert_eq!(unsafe {
                BCryptFinishHash(hash, digest.as_mut_ptr(), digest.len() as u32, 0)
            }, 0);
            unsafe {
                BCryptDestroyHash(hash);
            }
            let padding = Pkcs1PaddingInfo {
                alg_id: sha.as_ptr(),
            };
            const BCRYPT_PAD_PKCS1: u32 = 0x0000_0002;
            let mut signature = vec![0u8; 256];
            let mut written = 0u32;
            assert_eq!(unsafe {
                BCryptSignHash(
                    self.key,
                    (&padding as *const Pkcs1PaddingInfo).cast::<c_void>(),
                    digest.as_ptr(),
                    digest.len() as u32,
                    signature.as_mut_ptr(),
                    signature.len() as u32,
                    &mut written,
                    BCRYPT_PAD_PKCS1,
                )
            }, 0);
            signature.truncate(written as usize);
            signature
        }
    }

    impl Drop for SigningKey {
        fn drop(&mut self) {
            unsafe {
                if !self.key.is_null() {
                    BCryptDestroyKey(self.key);
                }
                if !self.rsa_alg.is_null() {
                    BCryptCloseAlgorithmProvider(self.rsa_alg, 0);
                }
                if !self.sha_alg.is_null() {
                    BCryptCloseAlgorithmProvider(self.sha_alg, 0);
                }
            }
        }
    }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;

    #[test]
    fn test_signing_key_signs_tokens_that_verify() {
        let key = test_support::SigningKey::generate();
        let signature = key.sign(b"hello-token");
        assert_eq!(signature.len(), 256);
        assert!(verify_rs256(&key.jwk_n, &key.jwk_e, b"hello-token", &signature).unwrap());
        assert!(!verify_rs256(&key.jwk_n, &key.jwk_e, b"other", &signature).unwrap());
    }

    // A throw-away test key generated for this test only.
    const N: &str = "sq_HWuZMTAXTWvou0YY13jPr1X9I2a2tBqdCv8_KpedIz2-1ESUw28PRWyEklF3BKf2MCsz-9BzH0O6jzJlUily_wNbUT3In_BDuFovT4hjx8eVCnDd5S2E8ASuS9RZuLvbW94EOSuWZ1xMAXO5l4VMKGyAJi0RAw5toWRnLQXohutHtqFlihoFMzpXmFcVZGgPhj5TsbjMoiH7JYTPgm7e2Eia07vCro1ZZIeg59IXNx3aTnfivKP1uPTd_aNYTInIDtI0th-fGNh47PnDa7p08cu_THmSp3VRziqBvRWrjbyaIfIqFiH_N-FFtArTCOOphdq1Tptdey7tUVpbBbQ";
    const E: &str = "AQAB";
    const SIG: &str = "OrgwGdPzf0ftAvXbpDhyf0deEMrqzLPYKXrfI9QEH6hHlCctjsw5qi6dzmCUFxoGoN7kzKy3hBduT4akiJXhTPfpxhVrcqWv00dfy7EbpYQHCvEleEw2Yeo-_q8cMacx8jm_HaUCWa_ceCP2j5M1OTBBOlmDdaUJGJ29noUMuydDZiN-WnXzhxoUloFWwYA0SX8e_QTnSfEIG2PhFnVbJU5sWXbQpLv8Of26hVz0vHSlMM8NmrkT_T_mHdV_w12Ye21BY_ShbyRLaSl38WNCWxkSOBkr9mttAVOR0hmObTiZfnsJpxy6K9-JIAeCAvC0jwB6w7tSN8RQMK4-6w_1mw";

    #[test]
    fn verifies_rs256_and_rejects_tampering() {
        let input = b"jpdf-test-signing-input";
        let sig = super::super::util::base64url_decode(SIG).unwrap();
        assert!(verify_rs256(N, E, input, &sig).unwrap());
        assert!(!verify_rs256(N, E, b"tampered", &sig).unwrap());
        let mut bad = sig.clone();
        bad[0] ^= 0x01;
        assert!(!verify_rs256(N, E, input, &bad).unwrap());
    }

    #[test]
    fn random_bytes_are_not_all_zero() {
        let bytes = random_bytes(64).unwrap();
        assert_eq!(bytes.len(), 64);
        assert!(bytes.iter().any(|byte| *byte != 0));
        assert_ne!(random_bytes(16).unwrap(), random_bytes(16).unwrap());
    }

    #[test]
    fn dpapi_round_trips_and_rejects_corruption() {
        let plaintext = br#"{"provider":"chatgpt","token":"secret"}"#;
        let protected = dpapi_protect(plaintext).unwrap();
        assert_ne!(protected, plaintext);
        assert_eq!(dpapi_unprotect(&protected).unwrap(), plaintext);
        let mut broken = protected.clone();
        let last = broken.len() - 1;
        broken[last] ^= 0xff;
        assert!(dpapi_unprotect(&broken).is_err());
    }
}
