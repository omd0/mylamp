//! Compact, pure-Rust `no_std`, zero-heap RFC 8446 TLS 1.3 server engine.
//!
//! Cipher suite: `TLS_AES_128_GCM_SHA256` (`0x1301`)
//! Key exchange: `X25519` (`0x001d`) and `secp256r1` (`0x0017`)
//! Signature:    `ecdsa_secp256r1_sha256` (`0x0403`)

use aes_gcm::{
    Aes128Gcm, KeyInit, Nonce, Tag,
    aead::AeadInPlace,
};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use p256::{
    EncodedPoint, PublicKey as P256PublicKey, SecretKey as P256SecretKey,
    ecdh::diffie_hellman as p256_ecdh,
    ecdsa::{Signature as P256Signature, SigningKey as P256SigningKey, signature::Signer},
};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use x25519_dalek::{PublicKey as X25519Public, StaticSecret as X25519Secret};

type HmacSha256 = Hmac<Sha256>;

const TLS_AES_128_GCM_SHA256: u16 = 0x1301;
const GROUP_X25519: u16 = 0x001d;
const GROUP_SECP256R1: u16 = 0x0017;
const SIG_ECDSA_SECP256R1_SHA256: u16 = 0x0403;

/// Traffic cipher state (AES-128-GCM key + 12-byte IV + 64-bit sequence counter).
pub struct TrafficCipher {
    cipher: Aes128Gcm,
    iv: [u8; 12],
    seq: u64,
}

impl TrafficCipher {
    fn from_traffic_secret(secret: &[u8; 32]) -> Option<Self> {
        let mut key = [0_u8; 16];
        let mut iv = [0_u8; 12];
        hkdf_expand_label(secret, b"key", b"", &mut key)?;
        hkdf_expand_label(secret, b"iv", b"", &mut iv)?;
        let cipher = Aes128Gcm::new_from_slice(&key).ok()?;
        Some(Self { cipher, iv, seq: 0 })
    }

    fn next_nonce(&mut self) -> [u8; 12] {
        let mut nonce = self.iv;
        let seq_bytes = self.seq.to_be_bytes();
        for i in 0..8 {
            nonce[4 + i] ^= seq_bytes[i];
        }
        self.seq = self.seq.wrapping_add(1);
        nonce
    }

    /// Encrypt `plaintext` with `inner_type` (`0x16`, `0x17`, `0x15`) into `out` as a TLS 1.3 record.
    /// Returns total record length written (`5 + plaintext.len() + 1 + 16`).
    pub fn encrypt_record(&mut self, inner_type: u8, plaintext: &[u8], out: &mut [u8]) -> Option<usize> {
        let inner_len = plaintext.len().checked_add(1)?;
        let cipher_len = inner_len.checked_add(16)?;
        let total_len = cipher_len.checked_add(5)?;
        if total_len > out.len() || cipher_len > usize::from(u16::MAX) {
            return None;
        }
        let len_u16 = u16::try_from(cipher_len).ok()?;
        let aad = [0x17, 0x03, 0x03, (len_u16 >> 8) as u8, (len_u16 & 0xFF) as u8];
        out[..5].copy_from_slice(&aad);
        out[5..5 + plaintext.len()].copy_from_slice(plaintext);
        out[5 + plaintext.len()] = inner_type;

        let nonce = self.next_nonce();
        let tag = self
            .cipher
            .encrypt_in_place_detached(Nonce::from_slice(&nonce), &aad, &mut out[5..5 + inner_len])
            .ok()?;
        out[5 + inner_len..total_len].copy_from_slice(&tag);
        Some(total_len)
    }

    /// Decrypt one `0x17` TLS 1.3 record in place (`record` includes the 5-byte TLS header).
    /// Returns `(inner_content_type, plaintext_slice)`.
    pub fn decrypt_record_in_place<'a>(&mut self, record: &'a mut [u8]) -> Option<(u8, &'a [u8])> {
        if record.len() < 5 + 17 || record[0] != 0x17 {
            return None;
        }
        let declared_len = usize::from(u16::from_be_bytes([record[3], record[4]]));
        if 5 + declared_len != record.len() {
            return None;
        }
        let aad = [record[0], record[1], record[2], record[3], record[4]];
        let inner_len = declared_len - 16;
        let (header_and_body, tag_bytes) = record.split_at_mut(5 + inner_len);
        let body = &mut header_and_body[5..];
        let nonce = self.next_nonce();
        let tag = Tag::from_slice(tag_bytes);
        self.cipher
            .decrypt_in_place_detached(Nonce::from_slice(&nonce), &aad, body, tag)
            .ok()?;

        // Strip trailing zero padding to find the real inner ContentType byte.
        let pos = body.iter().rposition(|&b| b != 0)?;
        let content_type = body[pos];
        Some((content_type, &body[..pos]))
    }
}

/// Active TLS 1.3 session keys after handshake completion.
pub struct Tls13Session {
    pub client_hs: TrafficCipher,
    pub client_finished_key: [u8; 32],
    pub expected_client_finished: [u8; 32],
    pub client_app: TrafficCipher,
    pub server_app: TrafficCipher,
}

impl Tls13Session {
    /// Verify the client's encrypted `Finished` handshake record (`0x17`).
    pub fn verify_client_finished(&mut self, record: &mut [u8]) -> bool {
        let Some((0x16, hs_msg)) = self.client_hs.decrypt_record_in_place(record) else {
            return false;
        };
        if hs_msg.len() != 36 || hs_msg[0] != 20 || hs_msg[1..4] != [0, 0, 32] {
            return false;
        }
        bool::from(hs_msg[4..36].ct_eq(&self.expected_client_finished))
    }
}

enum ClientKeyShare<'a> {
    X25519(&'a [u8; 32]),
    P256(&'a [u8]),
}

struct ParsedClientHello<'a> {
    session_id: &'a [u8],
    key_share: ClientKeyShare<'a>,
    offers_http11_alpn: bool,
}

/// Process a complete `ClientHello` TLS record (`record` includes the 5-byte `0x16` header),
/// write the entire server flight (`ServerHello` + `ChangeCipherSpec` + encrypted
/// `EncryptedExtensions`, `Certificate`, `CertificateVerify`, `Finished`) into `out`,
/// and return `(bytes_written, Tls13Session)`.
#[allow(clippy::too_many_lines)]
#[must_use]
pub fn accept_client_hello(
    client_hello_record: &[u8],
    random_64: [u8; 64],
    cert_chain_der: &[&[u8]],
    key_raw_32: &[u8; 32],
    out: &mut [u8],
) -> Option<(usize, Tls13Session)> {
    if client_hello_record.len() < 9 || client_hello_record[0] != 0x16 {
        return None;
    }
    let rec_len = usize::from(u16::from_be_bytes([
        client_hello_record[3],
        client_hello_record[4],
    ]));
    if 5 + rec_len != client_hello_record.len() {
        return None;
    }
    let ch_msg = &client_hello_record[5..];
    let parsed = parse_client_hello(ch_msg)?;

    let mut server_random = [0_u8; 32];
    let mut eph_seed = [0_u8; 32];
    server_random.copy_from_slice(&random_64[..32]);
    eph_seed.copy_from_slice(&random_64[32..64]);

    // Perform ECDHE key exchange (X25519 or P-256).
    let mut server_pub_buf = [0_u8; 65];
    let (selected_group, server_pub_len, shared_secret): (u16, usize, [u8; 32]) =
        match parsed.key_share {
            ClientKeyShare::X25519(peer_bytes) => {
                let secret = X25519Secret::from(eph_seed);
                let public = X25519Public::from(&secret);
                let peer = X25519Public::from(*peer_bytes);
                let shared = secret.diffie_hellman(&peer);
                server_pub_buf[..32].copy_from_slice(public.as_bytes());
                (GROUP_X25519, 32, shared.to_bytes())
            }
            ClientKeyShare::P256(peer_sec1) => {
                let secret = P256SecretKey::from_bytes((&eph_seed).into()).ok()?;
                let public = secret.public_key();
                let encoded = EncodedPoint::from(public);
                let pub_bytes = encoded.as_bytes();
                let peer_point = EncodedPoint::from_bytes(peer_sec1).ok()?;
                let peer_pub_key = P256PublicKey::from_sec1_bytes(peer_point.as_bytes()).ok()?;
                let shared = p256_ecdh(secret.to_nonzero_scalar(), peer_pub_key.as_affine());
                let mut ss = [0_u8; 32];
                ss.copy_from_slice(shared.raw_secret_bytes());
                server_pub_buf[..pub_bytes.len()].copy_from_slice(pub_bytes);
                (GROUP_SECP256R1, pub_bytes.len(), ss)
            }
        };

    // Reject accidental all-zero X25519 shared secret.
    if shared_secret == [0_u8; 32] {
        return None;
    }

    let mut transcript = Sha256::new();
    transcript.update(ch_msg);

    // 1. Build ServerHello record in `out`.
    let mut out_pos = 0_usize;
    let sh_len = write_server_hello(
        &server_random,
        parsed.session_id,
        selected_group,
        &server_pub_buf[..server_pub_len],
        &mut out[out_pos..],
    )?;
    transcript.update(&out[out_pos + 5..out_pos + sh_len]);
    out_pos += sh_len;

    // 2. Append middlebox-compatibility ChangeCipherSpec record.
    let ccs = [0x14, 0x03, 0x03, 0x00, 0x01, 0x01];
    if out_pos + ccs.len() > out.len() {
        return None;
    }
    out[out_pos..out_pos + ccs.len()].copy_from_slice(&ccs);
    out_pos += ccs.len();

    // 3. RFC 8446 Key Schedule: Handshake Traffic Secrets.
    let empty_hash: [u8; 32] = Sha256::digest(b"").into();
    let (_, early_hk) = Hkdf::<Sha256>::extract(Some(&[0_u8; 32]), &[0_u8; 32]);
    let mut derived_1 = [0_u8; 32];
    hkdf_expand_label_prk(&early_hk, b"derived", &empty_hash, &mut derived_1)?;

    let (_, hs_secret_hk) = Hkdf::<Sha256>::extract(Some(&derived_1), &shared_secret);
    let h_sh: [u8; 32] = transcript.clone().finalize().into();

    let mut c_hs_traffic = [0_u8; 32];
    let mut s_hs_traffic = [0_u8; 32];
    hkdf_expand_label_prk(&hs_secret_hk, b"c hs traffic", &h_sh, &mut c_hs_traffic)?;
    hkdf_expand_label_prk(&hs_secret_hk, b"s hs traffic", &h_sh, &mut s_hs_traffic)?;

    let client_hs = TrafficCipher::from_traffic_secret(&c_hs_traffic)?;
    let mut server_hs = TrafficCipher::from_traffic_secret(&s_hs_traffic)?;

    // 4. EncryptedExtensions (HandshakeType = 8).
    let mut hs_plain = [0_u8; 3600];
    let ee_len = if parsed.offers_http11_alpn {
        // Extension 0x0010 (ALPN) selecting "http/1.1"
        let ee = [
            8, 0, 0, 16, // HandshakeType=8, len=16
            0, 14, // extensions_len=14
            0x00, 0x10, 0, 10, // ext=ALPN, ext_len=10
            0, 8, // protocol_name_list_len=8
            7, b'h', b't', b't', b'p', b'/', b'1', b'.', b'1',
        ];
        // Wait: 7 bytes is "http/1.", "http/1.1" is 8 bytes! Let's encode exact lengths:
        let _ = ee;
        let alpn_ee = [
            8, 0, 0, 17, // HandshakeType=8, len=17
            0, 15, // extensions_len=15
            0x00, 0x10, 0, 11, // ext=ALPN (0x0010), ext_len=11
            0, 9, // list_len=9
            8, b'h', b't', b't', b'p', b'/', b'1', b'.', b'1',
        ];
        hs_plain[..alpn_ee.len()].copy_from_slice(&alpn_ee);
        alpn_ee.len()
    } else {
        let ee = [8, 0, 0, 2, 0, 0];
        hs_plain[..ee.len()].copy_from_slice(&ee);
        ee.len()
    };
    transcript.update(&hs_plain[..ee_len]);
    out_pos += server_hs.encrypt_record(0x16, &hs_plain[..ee_len], &mut out[out_pos..])?;

    // 5. Certificate (HandshakeType = 11) — supports full chain (e.g. Leaf + Let's Encrypt Intermediate).
    if cert_chain_der.is_empty() {
        return None;
    }
    let mut entries_len = 0_usize;
    for cert in cert_chain_der {
        entries_len = entries_len.checked_add(3 + cert.len() + 2)?;
    }
    let cert_body_len = 1 + 3 + entries_len;
    if 4 + cert_body_len > hs_plain.len() {
        return None;
    }
    hs_plain[0] = 11;
    put_u24(&mut hs_plain[1..4], cert_body_len)?;
    hs_plain[4] = 0; // certificate_request_context = ""
    put_u24(&mut hs_plain[5..8], entries_len)?;
    let mut cpos = 8_usize;
    for cert in cert_chain_der {
        put_u24(&mut hs_plain[cpos..cpos + 3], cert.len())?;
        cpos += 3;
        hs_plain[cpos..cpos + cert.len()].copy_from_slice(cert);
        cpos += cert.len();
        hs_plain[cpos] = 0;
        hs_plain[cpos + 1] = 0;
        cpos += 2;
    }
    let cert_msg_len = cpos;
    transcript.update(&hs_plain[..cert_msg_len]);
    out_pos += server_hs.encrypt_record(0x16, &hs_plain[..cert_msg_len], &mut out[out_pos..])?;

    // 6. CertificateVerify (HandshakeType = 15, ecdsa_secp256r1_sha256).
    let h_cv: [u8; 32] = transcript.clone().finalize().into();
    let mut to_sign = [0x20_u8; 64 + 33 + 1 + 32];
    to_sign[64..97].copy_from_slice(b"TLS 1.3, server CertificateVerify");
    to_sign[97] = 0;
    to_sign[98..130].copy_from_slice(&h_cv);

    let signing_key = P256SigningKey::from_bytes(key_raw_32.into()).ok()?;
    let sig: P256Signature = signing_key.sign(&to_sign);
    let sig_der = sig.to_der();
    let sig_bytes = sig_der.as_bytes();
    let cv_body_len = 4 + sig_bytes.len();
    hs_plain[0] = 15;
    put_u24(&mut hs_plain[1..4], cv_body_len)?;
    hs_plain[4..6].copy_from_slice(&SIG_ECDSA_SECP256R1_SHA256.to_be_bytes());
    hs_plain[6..8].copy_from_slice(&u16::try_from(sig_bytes.len()).ok()?.to_be_bytes());
    hs_plain[8..8 + sig_bytes.len()].copy_from_slice(sig_bytes);
    let cv_msg_len = 8 + sig_bytes.len();
    transcript.update(&hs_plain[..cv_msg_len]);
    out_pos += server_hs.encrypt_record(0x16, &hs_plain[..cv_msg_len], &mut out[out_pos..])?;

    // 7. Server Finished (HandshakeType = 20).
    let mut s_fin_key = [0_u8; 32];
    hkdf_expand_label(&s_hs_traffic, b"finished", b"", &mut s_fin_key)?;
    let h_before_sfin: [u8; 32] = transcript.clone().finalize().into();
    let s_verify = hmac_sha256(&s_fin_key, &h_before_sfin)?;
    hs_plain[0] = 20;
    hs_plain[1..4].copy_from_slice(&[0, 0, 32]);
    hs_plain[4..36].copy_from_slice(&s_verify);
    transcript.update(&hs_plain[..36]);
    out_pos += server_hs.encrypt_record(0x16, &hs_plain[..36], &mut out[out_pos..])?;

    // 8. Derive Application Traffic Secrets & Expected Client Finished.
    let h_after_sfin: [u8; 32] = transcript.finalize().into();
    let mut client_finished_key = [0_u8; 32];
    hkdf_expand_label(&c_hs_traffic, b"finished", b"", &mut client_finished_key)?;
    let expected_client_finished = hmac_sha256(&client_finished_key, &h_after_sfin)?;

    let mut derived_2 = [0_u8; 32];
    hkdf_expand_label_prk(&hs_secret_hk, b"derived", &empty_hash, &mut derived_2)?;
    let (_, master_hk) = Hkdf::<Sha256>::extract(Some(&derived_2), &[0_u8; 32]);

    let mut c_ap_traffic = [0_u8; 32];
    let mut s_ap_traffic = [0_u8; 32];
    hkdf_expand_label_prk(&master_hk, b"c ap traffic", &h_after_sfin, &mut c_ap_traffic)?;
    hkdf_expand_label_prk(&master_hk, b"s ap traffic", &h_after_sfin, &mut s_ap_traffic)?;

    let client_app = TrafficCipher::from_traffic_secret(&c_ap_traffic)?;
    let server_app = TrafficCipher::from_traffic_secret(&s_ap_traffic)?;

    Some((
        out_pos,
        Tls13Session {
            client_hs,
            client_finished_key,
            expected_client_finished,
            client_app,
            server_app,
        },
    ))
}

#[allow(clippy::too_many_lines)]
fn parse_client_hello(msg: &[u8]) -> Option<ParsedClientHello<'_>> {
    if msg.len() < 42 || msg[0] != 1 {
        return None;
    }
    let body_len = (usize::from(msg[1]) << 16) | (usize::from(msg[2]) << 8) | usize::from(msg[3]);
    if 4 + body_len != msg.len() {
        return None;
    }
    let body = &msg[4..];
    // legacy_version (2) + random (32)
    let mut pos = 34_usize;
    let sid_len = usize::from(*body.get(pos)?);
    pos += 1;
    if sid_len > 32 || pos + sid_len > body.len() {
        return None;
    }
    let session_id = &body[pos..pos + sid_len];
    pos += sid_len;

    let cs_len = usize::from(read_u16(body, pos)?);
    pos += 2;
    if cs_len < 2 || !cs_len.is_multiple_of(2) || pos + cs_len > body.len() {
        return None;
    }
    let cs_bytes = &body[pos..pos + cs_len];
    let mut has_aes128_gcm = false;
    for chunk in cs_bytes.as_chunks::<2>().0 {
        if u16::from_be_bytes(*chunk) == TLS_AES_128_GCM_SHA256 {
            has_aes128_gcm = true;
        }
    }
    if !has_aes128_gcm {
        return None;
    }
    pos += cs_len;

    let comp_len = usize::from(*body.get(pos)?);
    pos += 1 + comp_len;
    let ext_total = usize::from(read_u16(body, pos)?);
    pos += 2;
    if pos + ext_total != body.len() {
        return None;
    }

    let mut ext_pos = pos;
    let mut supports_tls13 = false;
    let mut x25519_share: Option<&[u8; 32]> = None;
    let mut p256_share: Option<&[u8]> = None;
    let mut offers_http11_alpn = false;

    while ext_pos < body.len() {
        let ext_type = read_u16(body, ext_pos)?;
        let ext_len = usize::from(read_u16(body, ext_pos + 2)?);
        ext_pos += 4;
        if ext_pos + ext_len > body.len() {
            return None;
        }
        let ext_data = &body[ext_pos..ext_pos + ext_len];
        ext_pos += ext_len;

        match ext_type {
            0x002b => {
                // supported_versions
                let list_len = usize::from(*ext_data.first()?);
                if 1 + list_len == ext_data.len() && list_len.is_multiple_of(2) {
                    for v in ext_data[1..].as_chunks::<2>().0 {
                        if *v == [0x03, 0x04] {
                            supports_tls13 = true;
                        }
                    }
                }
            }
            0x0033 => {
                // key_share
                let shares_len = usize::from(read_u16(ext_data, 0)?);
                if 2 + shares_len != ext_data.len() {
                    return None;
                }
                let mut sp = 2_usize;
                while sp < ext_data.len() {
                    let group = read_u16(ext_data, sp)?;
                    let klen = usize::from(read_u16(ext_data, sp + 2)?);
                    sp += 4;
                    if sp + klen > ext_data.len() {
                        return None;
                    }
                    let kbytes = &ext_data[sp..sp + klen];
                    sp += klen;
                    if group == GROUP_X25519 && klen == 32 && x25519_share.is_none() {
                        x25519_share = kbytes.try_into().ok();
                    } else if group == GROUP_SECP256R1 && klen == 65 && p256_share.is_none() {
                        p256_share = Some(kbytes);
                    }
                }
            }
            0x0010 => {
                // ALPN
                if ext_data.len() >= 3 {
                    let list_len = usize::from(read_u16(ext_data, 0)?);
                    if 2 + list_len == ext_data.len() {
                        let mut ap = 2_usize;
                        while ap < ext_data.len() {
                            let plen = usize::from(*ext_data.get(ap)?);
                            ap += 1;
                            if ap + plen > ext_data.len() {
                                break;
                            }
                            if &ext_data[ap..ap + plen] == b"http/1.1" {
                                offers_http11_alpn = true;
                            }
                            ap += plen;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    if !supports_tls13 {
        return None;
    }
    let key_share = if let Some(x) = x25519_share {
        ClientKeyShare::X25519(x)
    } else {
        ClientKeyShare::P256(p256_share?)
    };

    Some(ParsedClientHello {
        session_id,
        key_share,
        offers_http11_alpn,
    })
}

fn write_server_hello(
    server_random: &[u8; 32],
    session_id: &[u8],
    group: u16,
    server_pub: &[u8],
    out: &mut [u8],
) -> Option<usize> {
    // Extensions: supported_versions (6 bytes) + key_share (4 + 4 + server_pub.len())
    let ks_ext_len = 4 + server_pub.len();
    let exts_len = 6 + 4 + ks_ext_len;
    let sh_body_len = 2 + 32 + 1 + session_id.len() + 2 + 1 + 2 + exts_len;
    let hs_len = 4 + sh_body_len;
    let rec_len = 5 + hs_len;
    if rec_len > out.len() {
        return None;
    }

    out[0] = 0x16;
    out[1] = 0x03;
    out[2] = 0x03;
    out[3..5].copy_from_slice(&u16::try_from(hs_len).ok()?.to_be_bytes());

    out[5] = 2; // ServerHello
    put_u24(&mut out[6..9], sh_body_len)?;
    out[9..11].copy_from_slice(&[0x03, 0x03]); // legacy_version
    out[11..43].copy_from_slice(server_random);
    out[43] = u8::try_from(session_id.len()).ok()?;
    let mut pos = 44;
    out[pos..pos + session_id.len()].copy_from_slice(session_id);
    pos += session_id.len();

    out[pos..pos + 2].copy_from_slice(&TLS_AES_128_GCM_SHA256.to_be_bytes());
    pos += 2;
    out[pos] = 0; // legacy_compression_method
    pos += 1;

    out[pos..pos + 2].copy_from_slice(&u16::try_from(exts_len).ok()?.to_be_bytes());
    pos += 2;

    // Extension: supported_versions (0x002b) -> TLS 1.3 (0x0304)
    out[pos..pos + 6].copy_from_slice(&[0x00, 0x2b, 0x00, 0x02, 0x03, 0x04]);
    pos += 6;

    // Extension: key_share (0x0033)
    out[pos..pos + 2].copy_from_slice(&0x0033_u16.to_be_bytes());
    out[pos + 2..pos + 4].copy_from_slice(&u16::try_from(ks_ext_len).ok()?.to_be_bytes());
    out[pos + 4..pos + 6].copy_from_slice(&group.to_be_bytes());
    out[pos + 6..pos + 8].copy_from_slice(&u16::try_from(server_pub.len()).ok()?.to_be_bytes());
    pos += 8;
    out[pos..pos + server_pub.len()].copy_from_slice(server_pub);
    pos += server_pub.len();

    Some(pos)
}

fn hkdf_expand_label(prk_bytes: &[u8; 32], label: &[u8], context: &[u8], out: &mut [u8]) -> Option<()> {
    let hk = Hkdf::<Sha256>::from_prk(prk_bytes).ok()?;
    hkdf_expand_label_prk(&hk, label, context, out)
}

fn hkdf_expand_label_prk(
    hk: &Hkdf<Sha256>,
    label: &[u8],
    context: &[u8],
    out: &mut [u8],
) -> Option<()> {
    let full_label_len = 6 + label.len();
    let out_len = u16::try_from(out.len()).ok()?.to_be_bytes();
    let lbl_len = u8::try_from(full_label_len).ok()?;
    let ctx_len = u8::try_from(context.len()).ok()?;

    let info: [&[u8]; 5] = [
        &out_len,
        core::slice::from_ref(&lbl_len),
        b"tls13 ",
        label,
        &[],
    ];
    let _ = info;
    let mut info_buf = [0_u8; 128];
    let total = 2 + 1 + full_label_len + 1 + context.len();
    if total > info_buf.len() {
        return None;
    }
    info_buf[0..2].copy_from_slice(&out_len);
    info_buf[2] = lbl_len;
    info_buf[3..9].copy_from_slice(b"tls13 ");
    info_buf[9..9 + label.len()].copy_from_slice(label);
    let cpos = 9 + label.len();
    info_buf[cpos] = ctx_len;
    info_buf[cpos + 1..cpos + 1 + context.len()].copy_from_slice(context);

    hk.expand(&info_buf[..total], out).ok()
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Option<[u8; 32]> {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(key).ok()?;
    mac.update(data);
    Some(mac.finalize().into_bytes().into())
}

fn read_u16(buf: &[u8], pos: usize) -> Option<u16> {
    let b0 = *buf.get(pos)?;
    let b1 = *buf.get(pos + 1)?;
    Some(u16::from_be_bytes([b0, b1]))
}

fn put_u24(dst: &mut [u8], val: usize) -> Option<()> {
    let bytes = u32::try_from(val).ok()?.to_be_bytes();
    if bytes[0] != 0 || dst.len() < 3 {
        return None;
    }
    dst[..3].copy_from_slice(&bytes[1..4]);
    Some(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    extern crate std;

    use std::{
        format,
        io::{Read, Write},
        net::{TcpListener, TcpStream},
        process::Command,
        string::String,
        thread,
    };

    use super::accept_client_hello;

    static CERT_0: &[u8] = include_bytes!("../../../keys/tls/le-cert-0.der");
    static CERT_1: &[u8] = include_bytes!("../../../keys/tls/le-cert-1.der");
    static CERT_2: &[u8] = include_bytes!("../../../keys/tls/le-cert-2.der");
    static CERT_3: &[u8] = include_bytes!("../../../keys/tls/le-cert-3.der");
    static KEY_RAW: &[u8; 32] = include_bytes!("../../../keys/tls/le-server.key.raw");

    fn read_tls_record(stream: &mut TcpStream, buf: &mut [u8; 4096], used: &mut usize) -> usize {
        loop {
            if *used >= 5 {
                let len = usize::from(u16::from_be_bytes([buf[3], buf[4]]));
                let total = 5 + len;
                if *used >= total {
                    return total;
                }
            }
            let n = stream.read(&mut buf[*used..]).unwrap();
            assert!(n > 0, "unexpected EOF reading TLS record");
            *used += n;
        }
    }

    #[test]
    fn real_curl_tls13_https_handshake_and_ca_verification() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut incoming = [0_u8; 4096];
            let mut outgoing = [0_u8; 4096];
            let mut used = 0;

            let ch_len = read_tls_record(&mut stream, &mut incoming, &mut used);
            let (flight_len, mut session) = accept_client_hello(
                &incoming[..ch_len],
                [0x42; 64],
                &[CERT_0, CERT_1, CERT_2, CERT_3],
                KEY_RAW,
                &mut outgoing,
            )
            .expect("ClientHello rejected");
            incoming.copy_within(ch_len..used, 0);
            used -= ch_len;

            stream.write_all(&outgoing[..flight_len]).unwrap();
            stream.flush().unwrap();

            loop {
                let rec_len = read_tls_record(&mut stream, &mut incoming, &mut used);
                if incoming[0] == 0x14 {
                    incoming.copy_within(rec_len..used, 0);
                    used -= rec_len;
                    continue;
                }
                assert!(
                    session.verify_client_finished(&mut incoming[..rec_len]),
                    "client Finished verification failed"
                );
                incoming.copy_within(rec_len..used, 0);
                used -= rec_len;
                break;
            }

            let rec_len = read_tls_record(&mut stream, &mut incoming, &mut used);
            let (ctype, plain) = session
                .client_app
                .decrypt_record_in_place(&mut incoming[..rec_len])
                .expect("decrypt app data failed");
            assert_eq!(ctype, 0x17);
            let req = core::str::from_utf8(plain).unwrap();
            assert!(req.starts_with("GET /hello HTTP/1.1"));

            let resp = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 14\r\nConnection: close\r\n\r\nTLS13_WORKS_OK";
            let enc_len = session
                .server_app
                .encrypt_record(0x17, resp, &mut outgoing)
                .unwrap();
            stream.write_all(&outgoing[..enc_len]).unwrap();
            let close_len = session
                .server_app
                .encrypt_record(0x15, &[0x01, 0x00], &mut outgoing)
                .unwrap();
            stream.write_all(&outgoing[..close_len]).unwrap();
            stream.flush().unwrap();
        });

        // Verify using the OS's real system trust store (no --cacert needed for Let's Encrypt!).
        let out = Command::new("curl")
            .args([
                "-sS",
                "--fail",
                "--tlsv1.3",
                "--resolve",
                &format!("lan.mylamp.omd0.dev:{port}:127.0.0.1"),
                &format!("https://lan.mylamp.omd0.dev:{port}/hello"),
            ])
            .output()
            .expect("failed to execute curl");

        server.join().unwrap();
        assert!(
            out.status.success(),
            "curl failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stdout, b"TLS13_WORKS_OK");
    }
}
