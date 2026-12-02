use alloc::vec;
use alloc::vec::Vec;
use core::mem::size_of;
use core::ptr;
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_ALG_HANDLE, BCRYPT_AES_GCM_ALG_HANDLE, BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO,
    BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO_VERSION, BCRYPT_ECCKEY_BLOB, BCRYPT_ECCPRIVATE_BLOB,
    BCRYPT_ECCPUBLIC_BLOB, BCRYPT_ECC_CURVE_25519, BCRYPT_ECC_CURVE_NAME, BCRYPT_ECDH_ALGORITHM,
    BCRYPT_ECDH_PRIVATE_GENERIC_MAGIC, BCRYPT_ECDH_PUBLIC_GENERIC_MAGIC, BCRYPT_HASH_HANDLE,
    BCRYPT_HMAC_SHA256_ALG_HANDLE, BCRYPT_KDF_RAW_SECRET, BCRYPT_KEY_HANDLE,
    BCRYPT_SECRET_HANDLE, BCRYPT_SHA1_ALG_HANDLE, BCRYPT_SHA256_ALG_HANDLE,
    BCRYPT_USE_SYSTEM_PREFERRED_RNG,
    BCryptCloseAlgorithmProvider, BCryptCreateHash, BCryptDecrypt, BCryptDeriveKey,
    BCryptDestroyHash, BCryptDestroyKey, BCryptDestroySecret, BCryptEncrypt, BCryptExportKey,
    BCryptFinalizeKeyPair, BCryptFinishHash, BCryptGenRandom, BCryptGenerateKeyPair,
    BCryptGenerateSymmetricKey, BCryptHashData, BCryptImportKeyPair, BCryptOpenAlgorithmProvider,
    BCryptSecretAgreement, BCryptSetProperty,
};

use crate::config::NodeId;

pub fn random_bytes(buf: &mut [u8]) -> bool {
    if buf.is_empty() {
        return true;
    }
    let st = unsafe {
        BCryptGenRandom(
            ptr::null_mut(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    st == 0
}

pub struct Sha256 {
    h: BCRYPT_HASH_HANDLE,
}

impl Sha256 {
    pub fn new() -> Option<Self> {
        let mut h: BCRYPT_HASH_HANDLE = ptr::null_mut();
        let st = unsafe {
            BCryptCreateHash(
                BCRYPT_SHA256_ALG_HANDLE,
                &mut h,
                ptr::null_mut(),
                0,
                ptr::null(),
                0,
                0,
            )
        };
        if st == 0 { Some(Self { h }) } else { None }
    }

    pub fn update(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        unsafe {
            BCryptHashData(self.h, data.as_ptr(), data.len() as u32, 0);
        }
    }

    pub fn finalize(mut self) -> [u8; 32] {
        let mut out = [0u8; 32];
        unsafe {
            BCryptFinishHash(self.h, out.as_mut_ptr(), 32, 0);
            BCryptDestroyHash(self.h);
        }
        self.h = ptr::null_mut();
        out
    }
}

impl Drop for Sha256 {
    fn drop(&mut self) {
        if !self.h.is_null() {
            unsafe { BCryptDestroyHash(self.h) };
        }
    }
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new().expect("CNG SHA-256 unavailable");
    h.update(data);
    h.finalize()
}

/// Windows CNG SHA-1 (used strictly for RFC 6455 WebSocket `Sec-WebSocket-Accept`).
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: BCRYPT_HASH_HANDLE = ptr::null_mut();
    let mut out = [0u8; 20];
    unsafe {
        if BCryptCreateHash(
            BCRYPT_SHA1_ALG_HANDLE,
            &mut h,
            ptr::null_mut(),
            0,
            ptr::null(),
            0,
            0,
        ) == 0
        {
            if !data.is_empty() {
                BCryptHashData(h, data.as_ptr(), data.len() as u32, 0);
            }
            BCryptFinishHash(h, out.as_mut_ptr(), 20, 0);
            BCryptDestroyHash(h);
        }
    }
    out
}

pub fn sha256_two(a: &[u8], b: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new().expect("CNG SHA-256 unavailable");
    h.update(a);
    h.update(b);
    h.finalize()
}

pub fn node_id_from_pubkey(pubkey: &[u8; 32]) -> NodeId {
    let digest = sha256(pubkey);
    let mut id = [0u8; 8];
    id.copy_from_slice(&digest[..8]);
    NodeId(id)
}

pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    hmac_sha256_parts(key, &[data])
}

pub fn hmac_sha256_parts(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut h: BCRYPT_HASH_HANDLE = ptr::null_mut();
    let dummy = [0u8; 1];
    let (kptr, klen) = if key.is_empty() {
        (dummy.as_ptr(), 0u32)
    } else {
        (key.as_ptr(), key.len() as u32)
    };
    let st = unsafe {
        BCryptCreateHash(
            BCRYPT_HMAC_SHA256_ALG_HANDLE,
            &mut h,
            ptr::null_mut(),
            0,
            kptr,
            klen,
            0,
        )
    };
    assert!(st == 0, "CNG HMAC-SHA256 create failed");
    for p in parts {
        if !p.is_empty() {
            unsafe {
                BCryptHashData(h, p.as_ptr(), p.len() as u32, 0);
            }
        }
    }
    let mut out = [0u8; 32];
    unsafe {
        BCryptFinishHash(h, out.as_mut_ptr(), 32, 0);
        BCryptDestroyHash(h);
    }
    out
}

/// RFC 5869 HKDF-Extract using SHA-256.
pub fn hkdf_extract(salt: &[u8], ikm: &[u8]) -> [u8; 32] {
    let zero_salt = [0u8; 32];
    let s = if salt.is_empty() { &zero_salt[..] } else { salt };
    hmac_sha256(s, ikm)
}

/// RFC 5869 HKDF-Expand using SHA-256.
pub fn hkdf_expand(prk: &[u8; 32], info: &[u8], out: &mut [u8]) {
    let mut prev = [0u8; 32];
    let mut prev_len = 0usize;
    let mut pos = 0usize;
    let mut counter: u8 = 1;
    while pos < out.len() {
        let ctr = [counter];
        let t = hmac_sha256_parts(prk, &[&prev[..prev_len], info, &ctr]);
        let take = (out.len() - pos).min(32);
        out[pos..pos + take].copy_from_slice(&t[..take]);
        prev = t;
        prev_len = 32;
        pos += take;
        counter = counter.wrapping_add(1);
    }
}

pub fn hkdf_sha256(salt: &[u8], ikm: &[u8], info: &[u8], out: &mut [u8]) {
    let prk = hkdf_extract(salt, ikm);
    hkdf_expand(&prk, info, out);
}

/// Open CNG ECDH algorithm provider configured for curve25519 (Win10 1809+).
fn open_x25519_alg() -> Option<BCRYPT_ALG_HANDLE> {
    let mut alg: BCRYPT_ALG_HANDLE = ptr::null_mut();
    let st = unsafe { BCryptOpenAlgorithmProvider(&mut alg, BCRYPT_ECDH_ALGORITHM, ptr::null(), 0) };
    if st != 0 {
        return None;
    }
    // "curve25519\0" = 11 u16 = 22 bytes
    let curve_bytes = 22u32;
    let st = unsafe {
        BCryptSetProperty(
            alg,
            BCRYPT_ECC_CURVE_NAME,
            BCRYPT_ECC_CURVE_25519 as *const u8,
            curve_bytes,
            0,
        )
    };
    if st != 0 {
        unsafe { BCryptCloseAlgorithmProvider(alg, 0) };
        return None;
    }
    Some(alg)
}

/// X25519 keypair stored as raw 32-byte private key + 32-byte public key.
/// Wire format matches RFC 7748 (little-endian 32-byte u-coordinate).
#[derive(Clone)]
pub struct X25519KeyPair {
    pub privkey: [u8; 32],
    pub pubkey: [u8; 32],
}

impl X25519KeyPair {
    pub fn generate() -> Option<Self> {
        let alg = open_x25519_alg()?;
        let mut hkey: BCRYPT_KEY_HANDLE = ptr::null_mut();
        let st = unsafe { BCryptGenerateKeyPair(alg, &mut hkey, 255, 0) };
        if st != 0 {
            unsafe { BCryptCloseAlgorithmProvider(alg, 0) };
            return None;
        }
        let st = unsafe { BCryptFinalizeKeyPair(hkey, 0) };
        if st != 0 {
            unsafe {
                BCryptDestroyKey(hkey);
                BCryptCloseAlgorithmProvider(alg, 0);
            }
            return None;
        }

        // Export BCRYPT_ECCPRIVATE_BLOB: header(8) + X(32) + Y(32) + d(32) = 104 bytes
        let mut cb: u32 = 0;
        let st = unsafe {
            BCryptExportKey(
                hkey,
                ptr::null_mut(),
                BCRYPT_ECCPRIVATE_BLOB,
                ptr::null_mut(),
                0,
                &mut cb,
                0,
            )
        };
        if st != 0 || cb < (size_of::<BCRYPT_ECCKEY_BLOB>() + 96) as u32 {
            unsafe {
                BCryptDestroyKey(hkey);
                BCryptCloseAlgorithmProvider(alg, 0);
            }
            return None;
        }
        let mut blob = vec![0u8; cb as usize];
        let st = unsafe {
            BCryptExportKey(
                hkey,
                ptr::null_mut(),
                BCRYPT_ECCPRIVATE_BLOB,
                blob.as_mut_ptr(),
                cb,
                &mut cb,
                0,
            )
        };
        unsafe {
            BCryptDestroyKey(hkey);
            BCryptCloseAlgorithmProvider(alg, 0);
        }
        if st != 0 {
            return None;
        }

        let hdr = size_of::<BCRYPT_ECCKEY_BLOB>();
        // CNG stores X in ECCPUBLICBLOB/ECCPRIVATEBLOB in little-endian for curve25519.
        // We keep raw 32-byte X as pubkey and raw 32-byte d as privkey (verified against RFC 7748 in tests).
        let mut pubkey = [0u8; 32];
        let mut privkey = [0u8; 32];
        pubkey.copy_from_slice(&blob[hdr..hdr + 32]);
        privkey.copy_from_slice(&blob[hdr + 64..hdr + 96]);
        Some(Self { privkey, pubkey })
    }

    pub fn from_raw(raw: &[u8; 64]) -> Self {
        let mut privkey = [0u8; 32];
        let mut pubkey = [0u8; 32];
        privkey.copy_from_slice(&raw[..32]);
        pubkey.copy_from_slice(&raw[32..64]);
        Self { privkey, pubkey }
    }

    pub fn to_raw(&self) -> [u8; 64] {
        let mut raw = [0u8; 64];
        raw[..32].copy_from_slice(&self.privkey);
        raw[32..64].copy_from_slice(&self.pubkey);
        raw
    }

    pub fn node_id(&self) -> NodeId {
        node_id_from_pubkey(&self.pubkey)
    }

    /// Perform X25519 Diffie-Hellman shared secret derivation with `peer_pub`.
    pub fn diffie_hellman(&self, peer_pub: &[u8; 32]) -> Option<[u8; 32]> {
        x25519_dh(&self.privkey, &self.pubkey, peer_pub)
    }
}

/// Compute X25519 shared secret via Windows CNG.
/// `priv_d` and `peer_pub` are 32-byte RFC 7748 keys.
pub fn x25519_dh(priv_d: &[u8; 32], own_pub: &[u8; 32], peer_pub: &[u8; 32]) -> Option<[u8; 32]> {
    let alg = open_x25519_alg()?;

    // Build ECCPRIVATEBLOB for our private key
    let hdr_sz = size_of::<BCRYPT_ECCKEY_BLOB>();
    let mut priv_blob = [0u8; 8 + 96];
    let priv_hdr = BCRYPT_ECCKEY_BLOB {
        dwMagic: BCRYPT_ECDH_PRIVATE_GENERIC_MAGIC,
        cbKey: 32,
    };
    unsafe {
        ptr::copy_nonoverlapping(
            &priv_hdr as *const BCRYPT_ECCKEY_BLOB as *const u8,
            priv_blob.as_mut_ptr(),
            hdr_sz,
        );
    }
    priv_blob[hdr_sz..hdr_sz + 32].copy_from_slice(own_pub);
    // Y = 0 for curve25519; clamp scalar per RFC 7748 for CNG ECCPRIVATEBLOB
    let mut clamped = *priv_d;
    clamped[0] &= 248;
    clamped[31] &= 127;
    clamped[31] |= 64;
    priv_blob[hdr_sz + 64..hdr_sz + 96].copy_from_slice(&clamped);

    let mut h_priv: BCRYPT_KEY_HANDLE = ptr::null_mut();
    let st = unsafe {
        BCryptImportKeyPair(
            alg,
            ptr::null_mut(),
            BCRYPT_ECCPRIVATE_BLOB,
            &mut h_priv,
            priv_blob.as_mut_ptr(),
            priv_blob.len() as u32,
            0,
        )
    };
    if st != 0 {
        unsafe { BCryptCloseAlgorithmProvider(alg, 0) };
        return None;
    }

    // Build ECCPUBLICBLOB for peer public key
    let mut pub_blob = [0u8; 8 + 64];
    let pub_hdr = BCRYPT_ECCKEY_BLOB {
        dwMagic: BCRYPT_ECDH_PUBLIC_GENERIC_MAGIC,
        cbKey: 32,
    };
    unsafe {
        ptr::copy_nonoverlapping(
            &pub_hdr as *const BCRYPT_ECCKEY_BLOB as *const u8,
            pub_blob.as_mut_ptr(),
            hdr_sz,
        );
    }
    pub_blob[hdr_sz..hdr_sz + 32].copy_from_slice(peer_pub);

    let mut h_pub: BCRYPT_KEY_HANDLE = ptr::null_mut();
    let st = unsafe {
        BCryptImportKeyPair(
            alg,
            ptr::null_mut(),
            BCRYPT_ECCPUBLIC_BLOB,
            &mut h_pub,
            pub_blob.as_mut_ptr(),
            pub_blob.len() as u32,
            0,
        )
    };
    if st != 0 {
        unsafe {
            BCryptDestroyKey(h_priv);
            BCryptCloseAlgorithmProvider(alg, 0);
        }
        return None;
    }

    let mut h_secret: BCRYPT_SECRET_HANDLE = ptr::null_mut();
    let st = unsafe { BCryptSecretAgreement(h_priv, h_pub, &mut h_secret, 0) };
    if st != 0 {
        unsafe {
            BCryptDestroyKey(h_pub);
            BCryptDestroyKey(h_priv);
            BCryptCloseAlgorithmProvider(alg, 0);
        }
        return None;
    }

    let mut shared = [0u8; 32];
    let mut got: u32 = 0;
    let st = unsafe {
        BCryptDeriveKey(
            h_secret,
            BCRYPT_KDF_RAW_SECRET,
            ptr::null(),
            shared.as_mut_ptr(),
            32,
            &mut got,
            0,
        )
    };

    unsafe {
        BCryptDestroySecret(h_secret);
        BCryptDestroyKey(h_pub);
        BCryptDestroyKey(h_priv);
        BCryptCloseAlgorithmProvider(alg, 0);
    }

    if st != 0 || got != 32 {
        return None;
    }
    // CNG BCRYPT_KDF_RAW_SECRET reverses byte order for curve25519; reverse back to RFC 7748 wire order.
    shared.reverse();
    // Reject all-zero low-order shared secret (RFC 7748 section 6.1)
    let mut acc = 0u8;
    for &b in &shared {
        acc |= b;
    }
    if acc == 0 {
        return None;
    }
    Some(shared)
}

/// AES-256-GCM symmetric key backed by Windows CNG (AES-NI hardware accelerated).
pub struct Aes256Gcm {
    hkey: BCRYPT_KEY_HANDLE,
}

unsafe impl Send for Aes256Gcm {}
unsafe impl Sync for Aes256Gcm {}

impl Aes256Gcm {
    pub fn new(key: &[u8; 32]) -> Option<Self> {
        let mut hkey: BCRYPT_KEY_HANDLE = ptr::null_mut();
        let st = unsafe {
            BCryptGenerateSymmetricKey(
                BCRYPT_AES_GCM_ALG_HANDLE,
                &mut hkey,
                ptr::null_mut(),
                0,
                key.as_ptr(),
                32,
                0,
            )
        };
        if st == 0 { Some(Self { hkey }) } else { None }
    }

    /// Encrypt `plaintext` with 12-byte `nonce` and optional `aad`.
    /// Appends 16-byte authentication tag to ciphertext.
    pub fn seal(&self, nonce: &[u8; 12], aad: &[u8], plaintext: &[u8]) -> Option<Vec<u8>> {
        let mut out = vec![0u8; plaintext.len() + 16];
        let mut tag = [0u8; 16];
        let dummy = [0u8; 1];

        let mut info: BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO = unsafe { core::mem::zeroed() };
        info.cbSize = size_of::<BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO>() as u32;
        info.dwInfoVersion = BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO_VERSION;
        info.pbNonce = nonce.as_ptr() as *mut u8;
        info.cbNonce = 12;
        if !aad.is_empty() {
            info.pbAuthData = aad.as_ptr() as *mut u8;
            info.cbAuthData = aad.len() as u32;
        }
        info.pbTag = tag.as_mut_ptr();
        info.cbTag = 16;

        let (in_ptr, out_ptr) = if plaintext.is_empty() {
            (dummy.as_ptr(), out.as_mut_ptr())
        } else {
            (plaintext.as_ptr(), out.as_mut_ptr())
        };
        let mut written: u32 = 0;
        let st = unsafe {
            BCryptEncrypt(
                self.hkey,
                in_ptr,
                plaintext.len() as u32,
                &mut info as *mut _ as *const core::ffi::c_void,
                ptr::null_mut(),
                0,
                out_ptr,
                plaintext.len() as u32,
                &mut written,
                0,
            )
        };
        if st != 0 || written as usize != plaintext.len() {
            return None;
        }
        out[plaintext.len()..].copy_from_slice(&tag);
        Some(out)
    }

    /// Decrypt `ciphertext_and_tag` (last 16 bytes are tag) with 12-byte `nonce` and optional `aad`.
    pub fn open(&self, nonce: &[u8; 12], aad: &[u8], ciphertext_and_tag: &[u8]) -> Option<Vec<u8>> {
        if ciphertext_and_tag.len() < 16 {
            return None;
        }
        let ct_len = ciphertext_and_tag.len() - 16;
        let ct = &ciphertext_and_tag[..ct_len];
        let tag = &ciphertext_and_tag[ct_len..];
        let mut out = vec![0u8; ct_len];
        let dummy = [0u8; 1];

        let mut info: BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO = unsafe { core::mem::zeroed() };
        info.cbSize = size_of::<BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO>() as u32;
        info.dwInfoVersion = BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO_VERSION;
        info.pbNonce = nonce.as_ptr() as *mut u8;
        info.cbNonce = 12;
        if !aad.is_empty() {
            info.pbAuthData = aad.as_ptr() as *mut u8;
            info.cbAuthData = aad.len() as u32;
        }
        info.pbTag = tag.as_ptr() as *mut u8;
        info.cbTag = 16;

        let (in_ptr, out_ptr) = if ct_len == 0 {
            (dummy.as_ptr(), dummy.as_ptr() as *mut u8)
        } else {
            (ct.as_ptr(), out.as_mut_ptr())
        };
        let mut written: u32 = 0;
        let st = unsafe {
            BCryptDecrypt(
                self.hkey,
                in_ptr,
                ct_len as u32,
                &mut info as *mut _ as *const core::ffi::c_void,
                ptr::null_mut(),
                0,
                out_ptr,
                ct_len as u32,
                &mut written,
                0,
            )
        };
        if st != 0 || written as usize != ct_len {
            return None;
        }
        Some(out)
    }
}

impl Drop for Aes256Gcm {
    fn drop(&mut self) {
        if !self.hkey.is_null() {
            unsafe { BCryptDestroyKey(self.hkey) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::encoding::{hex_decode, hex_encode};

    #[test]
    fn test_hkdf_sha256_rfc5869_case1() {
        // RFC 5869 Appendix A.1
        let ikm = [0x0bu8; 22];
        let salt = hex_decode("000102030405060708090a0b0c").unwrap();
        let info = hex_decode("f0f1f2f3f4f5f6f7f8f9").unwrap();
        let prk = hkdf_extract(&salt, &ikm);
        assert_eq!(
            hex_encode(&prk),
            "077709362c2e32df0ddc3f0dc47bba6390b6c73bb50f9c3122ec844ad7c2b3e5"
        );
        let mut okm = [0u8; 42];
        hkdf_expand(&prk, &info, &mut okm);
        assert_eq!(
            hex_encode(&okm),
            "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"
        );
    }

    #[test]
    fn test_aes256_gcm_nist_vector() {
        // NIST SP 800-38D GCM Test Case 14 (256-bit key, 96-bit IV, 0 AAD, 16B PT)
        let key: [u8; 32] = [0u8; 32];
        let nonce: [u8; 12] = [0u8; 12];
        let pt = [0u8; 16];
        let cipher = Aes256Gcm::new(&key).unwrap();
        let ct_tag = cipher.seal(&nonce, &[], &pt).unwrap();
        assert_eq!(
            hex_encode(&ct_tag[..16]),
            "cea7403d4d606b6e074ec5d3baf39d18"
        );
        assert_eq!(
            hex_encode(&ct_tag[16..]),
            "d0d1c8a799996bf0265b98b5d48ab919"
        );
        let dec = cipher.open(&nonce, &[], &ct_tag).unwrap();
        assert_eq!(dec, pt);

        // Tamper detection
        let mut bad = ct_tag.clone();
        bad[0] ^= 1;
        assert!(cipher.open(&nonce, &[], &bad).is_none());
    }

    #[test]
    fn test_x25519_keypair_and_rfc7748() {
        // Random keypair agreement
        let a = X25519KeyPair::generate().expect("CNG curve25519 generate A");
        let b = X25519KeyPair::generate().expect("CNG curve25519 generate B");
        let s1 = a.diffie_hellman(&b.pubkey).expect("DH A->B");
        let s2 = b.diffie_hellman(&a.pubkey).expect("DH B->A");
        assert_eq!(s1, s2);
        // RFC 7748 Section 6.1 test vector
        let alice_priv: [u8; 32] = hex_decode("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a")
            .unwrap()
            .try_into()
            .unwrap();
        let alice_pub: [u8; 32] = hex_decode("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a")
            .unwrap()
            .try_into()
            .unwrap();
        let bob_pub: [u8; 32] = hex_decode("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f")
            .unwrap()
            .try_into()
            .unwrap();
        let expected_shared = "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742";
        let shared = x25519_dh(&alice_priv, &alice_pub, &bob_pub).expect("RFC 7748 DH");
        assert_eq!(hex_encode(&shared), expected_shared);
    }
}

