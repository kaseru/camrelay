//! TLS 1.3 AES-128-GCM for the tunnel on CPUs without AES instructions (MIPS and 32-bit ARM routers).
//!
//! The Cloudflare edge only accepts TLS 1.3 with AES-GCM, so the cipher cannot be avoided. ring's
//! portable AES-GCM is slow on these CPUs: about 10 Mbit/s on a Xiaomi R3, where three main streams
//! through the tunnel took most of the CPU. RustCrypto's `aes-gcm` (also constant-time) is about
//! 1.8x faster there. Everything else in the handshake (key exchange, HKDF, signatures) stays on ring.

use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{Aes128Gcm, Tag};
use rustls::crypto::cipher::{
    AeadKey, InboundOpaqueMessage, InboundPlainMessage, Iv, MessageDecrypter, MessageEncrypter, Nonce,
    OutboundOpaqueMessage, OutboundPlainMessage, PrefixedPayload, Tls13AeadAlgorithm, UnsupportedOperationError,
    make_tls13_aad,
};
use rustls::{CipherSuiteCommon, ConnectionTrafficSecrets, ContentType, Error, ProtocolVersion, SupportedCipherSuite};

const TAG_LEN: usize = 16;

/// TLS13_AES_128_GCM_SHA256 with ring's hash and HKDF but RustCrypto's AES-GCM.
pub fn tls13_aes_128_gcm() -> SupportedCipherSuite {
    let SupportedCipherSuite::Tls13(base) = rustls::crypto::ring::cipher_suite::TLS13_AES_128_GCM_SHA256 else {
        unreachable!("TLS 1.3 suite")
    };
    let suite: &'static rustls::Tls13CipherSuite = Box::leak(Box::new(rustls::Tls13CipherSuite {
        common: CipherSuiteCommon {
            suite: base.common.suite,
            hash_provider: base.common.hash_provider,
            confidentiality_limit: base.common.confidentiality_limit,
        },
        hkdf_provider: base.hkdf_provider,
        aead_alg: &SoftAes128Gcm,
        quic: None,
    }));
    SupportedCipherSuite::Tls13(suite)
}

struct SoftAes128Gcm;

fn cipher(key: &AeadKey) -> Aes128Gcm {
    // rustls hands us exactly key_len() bytes.
    Aes128Gcm::new_from_slice(key.as_ref()).expect("16-byte key")
}

impl Tls13AeadAlgorithm for SoftAes128Gcm {
    fn encrypter(&self, key: AeadKey, iv: Iv) -> Box<dyn MessageEncrypter> {
        Box::new(Encrypter { c: cipher(&key), iv })
    }

    fn decrypter(&self, key: AeadKey, iv: Iv) -> Box<dyn MessageDecrypter> {
        Box::new(Decrypter { c: cipher(&key), iv })
    }

    fn key_len(&self) -> usize {
        16
    }

    fn extract_keys(&self, key: AeadKey, iv: Iv) -> Result<ConnectionTrafficSecrets, UnsupportedOperationError> {
        Ok(ConnectionTrafficSecrets::Aes128Gcm { key, iv })
    }
}

struct Encrypter {
    c: Aes128Gcm,
    iv: Iv,
}

impl MessageEncrypter for Encrypter {
    fn encrypt(&mut self, msg: OutboundPlainMessage<'_>, seq: u64) -> Result<OutboundOpaqueMessage, Error> {
        let total_len = self.encrypted_payload_len(msg.payload.len());
        let mut payload = PrefixedPayload::with_capacity(total_len);
        payload.extend_from_chunks(&msg.payload);
        payload.extend_from_slice(&msg.typ.to_array());
        let nonce = Nonce::new(&self.iv, seq).0;
        let tag = self
            .c
            .encrypt_in_place_detached(&nonce.into(), &make_tls13_aad(total_len), payload.as_mut())
            .map_err(|_| Error::EncryptError)?;
        payload.extend_from_slice(&tag);
        // TLS 1.3 application data records carry the TLS 1.2 legacy version (RFC 8446 §5.1).
        Ok(OutboundOpaqueMessage::new(ContentType::ApplicationData, ProtocolVersion::TLSv1_2, payload))
    }

    fn encrypted_payload_len(&self, payload_len: usize) -> usize {
        payload_len + 1 + TAG_LEN
    }
}

struct Decrypter {
    c: Aes128Gcm,
    iv: Iv,
}

impl MessageDecrypter for Decrypter {
    fn decrypt<'a>(&mut self, mut msg: InboundOpaqueMessage<'a>, seq: u64) -> Result<InboundPlainMessage<'a>, Error> {
        let payload = &mut msg.payload;
        let Some(plain_len) = payload.len().checked_sub(TAG_LEN) else {
            return Err(Error::DecryptError);
        };
        let aad = make_tls13_aad(payload.len());
        let nonce = Nonce::new(&self.iv, seq).0;
        let (data, tag) = payload.split_at_mut(plain_len);
        let tag = Tag::clone_from_slice(tag);
        self.c.decrypt_in_place_detached(&nonce.into(), &aad, data, &tag).map_err(|_| Error::DecryptError)?;
        payload.truncate(plain_len);
        msg.into_tls13_unpadded_message()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::crypto::cipher::OutboundChunks;

    const KEY: [u8; 16] = [1, 8, 15, 22, 29, 36, 43, 50, 57, 64, 71, 78, 85, 92, 99, 106];
    const IV: [u8; 12] = [9, 8, 7, 6, 5, 4, 3, 2, 1, 0, 11, 12];

    fn seal(data: &[u8], seq: u64) -> Vec<u8> {
        let mut enc = Encrypter { c: Aes128Gcm::new_from_slice(&KEY).unwrap(), iv: Iv::new(IV) };
        let msg = OutboundPlainMessage {
            typ: ContentType::ApplicationData,
            version: ProtocolVersion::TLSv1_2,
            payload: OutboundChunks::Single(data),
        };
        enc.encrypt(msg, seq).unwrap().encode()
    }

    /// The record ring would produce for the same key, nonce and AAD.
    fn ring_seal(data: &[u8], seq: u64) -> Vec<u8> {
        use ring::aead::{AES_128_GCM, Aad, LessSafeKey, Nonce as RNonce, UnboundKey};
        let k = LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &KEY).unwrap());
        let mut body = data.to_vec();
        body.push(ContentType::ApplicationData.into());
        let aad = make_tls13_aad(body.len() + TAG_LEN);
        let nonce = RNonce::assume_unique_for_key(Nonce::new(&Iv::new(IV), seq).0);
        k.seal_in_place_append_tag(nonce, Aad::from(aad), &mut body).unwrap();
        let mut rec = aad.to_vec();
        rec.extend_from_slice(&body);
        rec
    }

    fn open(rec: &mut [u8], seq: u64) -> Result<Vec<u8>, Error> {
        let mut dec = Decrypter { c: Aes128Gcm::new_from_slice(&KEY).unwrap(), iv: Iv::new(IV) };
        let msg = InboundOpaqueMessage::new(ContentType::ApplicationData, ProtocolVersion::TLSv1_2, &mut rec[5..]);
        dec.decrypt(msg, seq).map(|m| m.payload.to_vec())
    }

    #[test]
    fn matches_ring_and_round_trips() {
        let data: Vec<u8> = (0..5000u32).map(|i| (i * 31 % 251) as u8).collect();
        for (len, seq) in [(0, 0), (1, 1), (15, 2), (16, 3), (17, 99), (5000, 1 << 40)] {
            let mut rec = seal(&data[..len], seq);
            assert_eq!(rec, ring_seal(&data[..len], seq), "len {len}");
            assert_eq!(open(&mut rec, seq).unwrap(), &data[..len]);
        }
    }

    #[test]
    fn rejects_tampering() {
        let mut rec = seal(b"hello camera", 5);
        let n = rec.len();
        rec[n - 1] ^= 1;
        assert!(open(&mut rec, 5).is_err());
        let mut rec = seal(b"hello camera", 5);
        assert!(open(&mut rec, 6).is_err(), "wrong sequence number");
        assert!(open(&mut [23, 3, 3, 0, 4, 1, 2, 3, 4], 0).is_err(), "shorter than a tag");
    }
}
