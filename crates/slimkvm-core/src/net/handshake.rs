use alloc::string::String;
use alloc::vec::Vec;

use crate::config::NodeId;
use crate::net::crypto::{
    Aes256Gcm, X25519KeyPair, hkdf_extract, hkdf_expand, hkdf_sha256, node_id_from_pubkey,
    sha256_two,
};
use crate::net::frame::FrameCipher;
use crate::sys::net::TcpStream;

const PROTOCOL_NAME: &[u8] = b"SlimKVM_Noise_XX_25519_AESGCM_SHA256_v1";

pub const HANDSHAKE_PURPOSE_CTRL: u8 = 0x01;
pub const HANDSHAKE_PURPOSE_DATA: u8 = 0x02;
pub const HANDSHAKE_PURPOSE_PAIR: u8 = 0x03;

pub struct SessionKeys {
    pub tx: FrameCipher,
    pub rx: FrameCipher,
    pub remote_pubkey: [u8; 32],
    pub remote_node_id: NodeId,
    pub sas_code: u32, // 000000..999999
    pub purpose: u8,
    pub remote_name: String,
}

#[derive(Copy, Clone, PartialEq, Eq)]
pub enum HandshakeError {
    Io,
    Crypto,
    UnpairedPeer([u8; 32]),
    PairingRejected,
    Protocol,
}

struct NoiseState {
    ck: [u8; 32],
    h: [u8; 32],
    k: Option<[u8; 32]>,
    n: u64,
}

impl NoiseState {
    fn new() -> Self {
        let h = crate::net::crypto::sha256(PROTOCOL_NAME);
        Self {
            ck: h,
            h,
            k: None,
            n: 0,
        }
    }

    fn mix_hash(&mut self, data: &[u8]) {
        self.h = sha256_two(&self.h, data);
    }

    fn mix_key(&mut self, ikm: &[u8]) {
        let prk = hkdf_extract(&self.ck, ikm);
        let mut out = [0u8; 64];
        hkdf_expand(&prk, b"mix", &mut out);
        self.ck.copy_from_slice(&out[..32]);
        let mut key = [0u8; 32];
        key.copy_from_slice(&out[32..64]);
        self.k = Some(key);
        self.n = 0;
    }

    fn nonce(&mut self) -> [u8; 12] {
        let mut nonce = [0u8; 12];
        nonce[4..12].copy_from_slice(&self.n.to_le_bytes());
        self.n += 1;
        nonce
    }

    fn encrypt_and_hash(&mut self, pt: &[u8]) -> Option<Vec<u8>> {
        let out = if let Some(key) = self.k {
            let aead = Aes256Gcm::new(&key)?;
            let nonce = self.nonce();
            aead.seal(&nonce, &self.h, pt)?
        } else {
            pt.to_vec()
        };
        self.mix_hash(&out);
        Some(out)
    }

    fn decrypt_and_hash(&mut self, ct: &[u8]) -> Option<Vec<u8>> {
        let pt = if let Some(key) = self.k {
            let aead = Aes256Gcm::new(&key)?;
            let nonce = self.nonce();
            aead.open(&nonce, &self.h, ct)?
        } else {
            ct.to_vec()
        };
        self.mix_hash(ct);
        Some(pt)
    }

    fn split(&self) -> ([u8; 32], [u8; 32]) {
        let mut out = [0u8; 64];
        hkdf_sha256(&self.ck, &[], b"split", &mut out);
        let mut k_i2r = [0u8; 32];
        let mut k_r2i = [0u8; 32];
        k_i2r.copy_from_slice(&out[..32]);
        k_r2i.copy_from_slice(&out[32..64]);
        (k_i2r, k_r2i)
    }
}

/// Compute 6-digit Numeric Comparison SAS from Noise chaining key + sorted static public keys (Section 9.1).
pub fn compute_sas_6digit(chaining_key: &[u8; 32], pub_a: &[u8; 32], pub_b: &[u8; 32]) -> u32 {
    let mut ikm = [0u8; 96];
    ikm[..32].copy_from_slice(chaining_key);
    if pub_a <= pub_b {
        ikm[32..64].copy_from_slice(pub_a);
        ikm[64..96].copy_from_slice(pub_b);
    } else {
        ikm[32..64].copy_from_slice(pub_b);
        ikm[64..96].copy_from_slice(pub_a);
    }
    let mut out = [0u8; 4];
    hkdf_sha256(&[], &ikm, b"slimkvm-sas-v1", &mut out);
    // Take first 20 bits -> 0..1_048_575 mod 1_000_000 -> 6 decimal digits.
    let val = (u32::from_be_bytes(out) >> 12) % 1_000_000;
    val
}

fn write_hs_packet(stream: &TcpStream, data: &[u8]) -> bool {
    if data.len() > 4096 {
        return false;
    }
    let len = (data.len() as u16).to_le_bytes();
    stream.write_all(&len) && stream.write_all(data)
}

fn read_hs_packet(stream: &TcpStream) -> Option<Vec<u8>> {
    let mut len_b = [0u8; 2];
    if !stream.read_exact(&mut len_b) {
        return None;
    }
    let len = u16::from_le_bytes(len_b) as usize;
    if len == 0 || len > 4096 {
        return None;
    }
    let mut buf = alloc::vec![0u8; len];
    if !stream.read_exact(&mut buf) {
        return None;
    }
    Some(buf)
}

/// Initiator Noise-XX handshake (`-> e`, `<- e, ee, s, es`, `-> s, se`).
/// For normal connections, `verify_peer` checks whether `remote_pubkey` is pinned.
/// For `HANDSHAKE_PURPOSE_PAIR`, `confirm_pair` displays the 6-digit SAS and returns user's choice.
pub fn handshake_initiator<FVerify, FPair>(
    stream: &TcpStream,
    local_static: &X25519KeyPair,
    local_name: &str,
    purpose: u8,
    verify_peer: FVerify,
    confirm_pair: FPair,
) -> Result<SessionKeys, HandshakeError>
where
    FVerify: Fn(&[u8; 32]) -> bool,
    FPair: FnOnce(u32, &str, &[u8; 32]) -> bool,
{
    let mut st = NoiseState::new();
    let eph = X25519KeyPair::generate().ok_or(HandshakeError::Crypto)?;

    // Msg 1: -> purpose(1) || e(32)
    let mut m1 = Vec::with_capacity(33);
    m1.push(purpose);
    m1.extend_from_slice(&eph.pubkey);
    st.mix_hash(&m1);
    if !write_hs_packet(stream, &m1) {
        return Err(HandshakeError::Io);
    }

    // Msg 2: <- re(32) || enc(rs(32)) || enc(responder_name)
    let m2 = read_hs_packet(stream).ok_or(HandshakeError::Io)?;
    if m2.len() < 32 + 48 + 16 {
        return Err(HandshakeError::Protocol);
    }
    let mut re = [0u8; 32];
    re.copy_from_slice(&m2[..32]);
    st.mix_hash(&re);
    let ee = eph.diffie_hellman(&re).ok_or(HandshakeError::Crypto)?;
    st.mix_key(&ee);

    let rs_ct = &m2[32..32 + 48];
    let rs_pt = st.decrypt_and_hash(rs_ct).ok_or(HandshakeError::Crypto)?;
    if rs_pt.len() != 32 {
        return Err(HandshakeError::Protocol);
    }
    let mut rs = [0u8; 32];
    rs.copy_from_slice(&rs_pt);
    let es = eph.diffie_hellman(&rs).ok_or(HandshakeError::Crypto)?;
    st.mix_key(&es);

    let name_pt = st
        .decrypt_and_hash(&m2[80..])
        .ok_or(HandshakeError::Crypto)?;
    let remote_name = String::from_utf8_lossy(&name_pt).into_owned();

    if purpose != HANDSHAKE_PURPOSE_PAIR && !verify_peer(&rs) {
        return Err(HandshakeError::UnpairedPeer(rs));
    }

    // Msg 3: -> enc(s(32)) || enc(local_name)
    let s_ct = st
        .encrypt_and_hash(&local_static.pubkey)
        .ok_or(HandshakeError::Crypto)?;
    let se = local_static
        .diffie_hellman(&re)
        .ok_or(HandshakeError::Crypto)?;
    st.mix_key(&se);
    let name_ct = st
        .encrypt_and_hash(local_name.as_bytes())
        .ok_or(HandshakeError::Crypto)?;

    let mut m3 = Vec::with_capacity(s_ct.len() + name_ct.len());
    m3.extend_from_slice(&s_ct);
    m3.extend_from_slice(&name_ct);
    if !write_hs_packet(stream, &m3) {
        return Err(HandshakeError::Io);
    }

    let sas_code = compute_sas_6digit(&st.ck, &local_static.pubkey, &rs);
    let (k_i2r, k_r2i) = st.split();
    let mut tx = FrameCipher::new(k_i2r, *b"I->R").ok_or(HandshakeError::Crypto)?;
    let mut rx = FrameCipher::new(k_r2i, *b"R->I").ok_or(HandshakeError::Crypto)?;

    // Pairing confirmation exchange over encrypted channel
    if purpose == HANDSHAKE_PURPOSE_PAIR {
        let accepted = confirm_pair(sas_code, &remote_name, &rs);
        let vote = [if accepted { 1u8 } else { 0u8 }];
        let frame = tx.encrypt_frame(&vote).ok_or(HandshakeError::Crypto)?;
        if !stream.write_all(&frame) {
            return Err(HandshakeError::Io);
        }
        if !accepted {
            return Err(HandshakeError::PairingRejected);
        }
        let mut len_b = [0u8; 4];
        if !stream.read_exact(&mut len_b) {
            return Err(HandshakeError::Io);
        }
        let ct_len = u32::from_le_bytes(len_b) as usize;
        if ct_len != 17 {
            return Err(HandshakeError::Protocol);
        }
        let mut ct = [0u8; 17];
        if !stream.read_exact(&mut ct) {
            return Err(HandshakeError::Io);
        }
        let peer_vote = rx
            .decrypt_frame(len_b, &ct)
            .ok_or(HandshakeError::Crypto)?;
        if peer_vote.first().copied() != Some(1) {
            return Err(HandshakeError::PairingRejected);
        }
    }

    Ok(SessionKeys {
        tx,
        rx,
        remote_pubkey: rs,
        remote_node_id: node_id_from_pubkey(&rs),
        sas_code,
        purpose,
        remote_name,
    })
}

/// Responder Noise-XX handshake.
pub fn handshake_responder<FVerify, FPair>(
    stream: &TcpStream,
    local_static: &X25519KeyPair,
    local_name: &str,
    verify_peer: FVerify,
    confirm_pair: FPair,
) -> Result<SessionKeys, HandshakeError>
where
    FVerify: Fn(&[u8; 32]) -> bool,
    FPair: FnOnce(u32, &str, &[u8; 32]) -> bool,
{
    let mut st = NoiseState::new();
    let eph = X25519KeyPair::generate().ok_or(HandshakeError::Crypto)?;

    // Msg 1: <- purpose(1) || ie(32)
    let m1 = read_hs_packet(stream).ok_or(HandshakeError::Io)?;
    if m1.len() != 33 {
        return Err(HandshakeError::Protocol);
    }
    let purpose = m1[0];
    if purpose != HANDSHAKE_PURPOSE_CTRL
        && purpose != HANDSHAKE_PURPOSE_DATA
        && purpose != HANDSHAKE_PURPOSE_PAIR
    {
        return Err(HandshakeError::Protocol);
    }
    let mut ie = [0u8; 32];
    ie.copy_from_slice(&m1[1..33]);
    st.mix_hash(&m1);

    // Msg 2: -> re(32) || enc(s(32)) || enc(local_name)
    st.mix_hash(&eph.pubkey);
    let ee = eph.diffie_hellman(&ie).ok_or(HandshakeError::Crypto)?;
    st.mix_key(&ee);

    let s_ct = st
        .encrypt_and_hash(&local_static.pubkey)
        .ok_or(HandshakeError::Crypto)?;
    let es = local_static
        .diffie_hellman(&ie)
        .ok_or(HandshakeError::Crypto)?;
    st.mix_key(&es);

    let name_ct = st
        .encrypt_and_hash(local_name.as_bytes())
        .ok_or(HandshakeError::Crypto)?;

    let mut m2 = Vec::with_capacity(32 + s_ct.len() + name_ct.len());
    m2.extend_from_slice(&eph.pubkey);
    m2.extend_from_slice(&s_ct);
    m2.extend_from_slice(&name_ct);
    if !write_hs_packet(stream, &m2) {
        return Err(HandshakeError::Io);
    }

    // Msg 3: <- enc(is(32)) || enc(initiator_name)
    let m3 = read_hs_packet(stream).ok_or(HandshakeError::Io)?;
    if m3.len() < 48 + 16 {
        return Err(HandshakeError::Protocol);
    }
    let is_pt = st
        .decrypt_and_hash(&m3[..48])
        .ok_or(HandshakeError::Crypto)?;
    if is_pt.len() != 32 {
        return Err(HandshakeError::Protocol);
    }
    let mut is_pub = [0u8; 32];
    is_pub.copy_from_slice(&is_pt);
    let se = eph.diffie_hellman(&is_pub).ok_or(HandshakeError::Crypto)?;
    st.mix_key(&se);

    let name_pt = st
        .decrypt_and_hash(&m3[48..])
        .ok_or(HandshakeError::Crypto)?;
    let remote_name = String::from_utf8_lossy(&name_pt).into_owned();

    if purpose != HANDSHAKE_PURPOSE_PAIR && !verify_peer(&is_pub) {
        return Err(HandshakeError::UnpairedPeer(is_pub));
    }

    let sas_code = compute_sas_6digit(&st.ck, &local_static.pubkey, &is_pub);
    let (k_i2r, k_r2i) = st.split();
    let mut tx = FrameCipher::new(k_r2i, *b"R->I").ok_or(HandshakeError::Crypto)?;
    let mut rx = FrameCipher::new(k_i2r, *b"I->R").ok_or(HandshakeError::Crypto)?;

    if purpose == HANDSHAKE_PURPOSE_PAIR {
        let accepted = confirm_pair(sas_code, &remote_name, &is_pub);
        let vote = [if accepted { 1u8 } else { 0u8 }];
        let frame = tx.encrypt_frame(&vote).ok_or(HandshakeError::Crypto)?;
        if !stream.write_all(&frame) {
            return Err(HandshakeError::Io);
        }
        if !accepted {
            return Err(HandshakeError::PairingRejected);
        }
        let mut len_b = [0u8; 4];
        if !stream.read_exact(&mut len_b) {
            return Err(HandshakeError::Io);
        }
        let ct_len = u32::from_le_bytes(len_b) as usize;
        if ct_len != 17 {
            return Err(HandshakeError::Protocol);
        }
        let mut ct = [0u8; 17];
        if !stream.read_exact(&mut ct) {
            return Err(HandshakeError::Io);
        }
        let peer_vote = rx
            .decrypt_frame(len_b, &ct)
            .ok_or(HandshakeError::Crypto)?;
        if peer_vote.first().copied() != Some(1) {
            return Err(HandshakeError::PairingRejected);
        }
    }

    Ok(SessionKeys {
        tx,
        rx,
        remote_pubkey: is_pub,
        remote_node_id: node_id_from_pubkey(&is_pub),
        sas_code,
        purpose,
        remote_name,
    })
}
