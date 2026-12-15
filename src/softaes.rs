//! TLS 1.3 AES-128-GCM for the tunnel on MIPS routers, built from OpenSSL's MIPS code.
//!
//! The Cloudflare edge only accepts TLS 1.3 with AES-GCM (h2 and QUIC alike), so the cipher cannot
//! be avoided. ring has no MIPS assembly; its portable AES-GCM does about 10 Mbit/s on a Xiaomi R3
//! (MT7620A), and RustCrypto's (also constant-time) not much more. OpenSSL's AES for MIPS
//! (T-table assembly, vendor/openssl/aes-mips.S) plus its 4-bit-table GHASH (vendor/openssl/
//! ghash-4bit.c) is about 4-7x faster there. Both use tables indexed by secret data, i.e. they are
//! not constant-time; that is what OpenSSL itself does on these CPUs (and what OpenWrt ships).
//!
//! Only MIPS uses this. Every other target keeps ring, which has assembly for x86, x86_64, ARMv7
//! (NEON) and AArch64. The handshake (key exchange, HKDF, signatures) stays on ring everywhere.
//!
//! GCM itself (counter mode, GHASH over AAD and ciphertext, length block, tag) is assembled here
//! following NIST SP 800-38D for 96-bit nonces; the tests check it byte for byte against ring.

use rustls::crypto::cipher::{
    AeadKey, InboundOpaqueMessage, InboundPlainMessage, Iv, MessageDecrypter, MessageEncrypter, Nonce,
    OutboundOpaqueMessage, OutboundPlainMessage, PrefixedPayload, Tls13AeadAlgorithm, UnsupportedOperationError,
    make_tls13_aad,
};
use rustls::{CipherSuiteCommon, ConnectionTrafficSecrets, ContentType, Error, ProtocolVersion, SupportedCipherSuite};

const TAG_LEN: usize = 16;

/// The AES block function: OpenSSL's MIPS assembly on MIPS. Elsewhere (unit tests on the
/// development machine) RustCrypto's AES stands in, to test the GCM code around it.
#[cfg(target_arch = "mips")]
mod block {
    /// OpenSSL's AES_KEY: round keys, then the round count at byte offset 240.
    #[repr(C)]
    pub struct Aes {
        rd_key: [u32; 60],
        rounds: i32,
    }

    unsafe extern "C" {
        fn camrelay_AES_set_encrypt_key(key: *const u8, bits: i32, out: *mut Aes) -> i32;
        fn camrelay_AES_encrypt(inp: *const u8, out: *mut u8, key: *const Aes);
    }

    impl Aes {
        pub fn new(key: &[u8; 16]) -> Aes {
            let mut k = Aes { rd_key: [0; 60], rounds: 0 };
            // SAFETY: 16 readable key bytes, a writable AES_KEY.
            let r = unsafe { camrelay_AES_set_encrypt_key(key.as_ptr(), 128, &mut k) };
            assert_eq!(r, 0, "AES key setup");
            k
        }

        pub fn encrypt(&self, inp: &[u8; 16]) -> [u8; 16] {
            let mut out = [0u8; 16];
            // SAFETY: one 16-byte block in and out; the key was set up by `new`.
            unsafe { camrelay_AES_encrypt(inp.as_ptr(), out.as_mut_ptr(), self) };
            out
        }

        /// Block function and key pointer for the C counter mode.
        pub fn raw(&self) -> (super::BlockFn, *const core::ffi::c_void) {
            // SAFETY: same C signature; the key argument is this AES_KEY.
            let f = unsafe { std::mem::transmute::<unsafe extern "C" fn(*const u8, *mut u8, *const Aes), super::BlockFn>(camrelay_AES_encrypt) };
            (f, (self as *const Aes).cast())
        }
    }

    impl Drop for Aes {
        fn drop(&mut self) {
            // Round keys are key material.
            for w in &mut self.rd_key {
                unsafe { std::ptr::write_volatile(w, 0) };
            }
        }
    }
}

#[cfg(not(target_arch = "mips"))]
mod block {
    use aes::cipher::{BlockEncrypt, KeyInit};

    pub struct Aes(aes::Aes128);

    impl Aes {
        pub fn new(key: &[u8; 16]) -> Aes {
            Aes(aes::Aes128::new(key.into()))
        }

        pub fn encrypt(&self, inp: &[u8; 16]) -> [u8; 16] {
            let mut b = aes::Block::clone_from_slice(inp);
            self.0.encrypt_block(&mut b);
            b.into()
        }

        pub fn raw(&self) -> (super::BlockFn, *const core::ffi::c_void) {
            unsafe extern "C" fn block(inp: *const u8, out: *mut u8, key: *const core::ffi::c_void) {
                // SAFETY: called by camrelay_gcm_ctr32 with 16-byte blocks and the key from `raw`.
                unsafe {
                    let aes = &*key.cast::<Aes>();
                    let o = aes.encrypt(&*inp.cast::<[u8; 16]>());
                    out.copy_from_nonoverlapping(o.as_ptr(), 16);
                }
            }
            (block, (self as *const Aes).cast())
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct U128 {
    hi: u64,
    lo: u64,
}

/// GHASH state as OpenSSL keeps it: 16 bytes in memory order, 8-byte aligned.
#[repr(C, align(8))]
#[derive(Clone, Copy)]
struct Xi([u8; 16]);

type BlockFn = unsafe extern "C" fn(*const u8, *mut u8, *const core::ffi::c_void);

unsafe extern "C" {
    fn camrelay_gcm_ctr32(
        buf: *mut u8,
        len: usize,
        nonce: *const u8,
        ctr: u32,
        key: *const core::ffi::c_void,
        block: BlockFn,
    );
    fn camrelay_gcm_init_4bit(htable: *mut U128, h: *const u64);
    fn camrelay_gcm_ghash_4bit(xi: *mut Xi, htable: *const U128, inp: *const u8, len: usize);
}

/// AES-128-GCM with 96-bit nonces and 16-byte tags.
pub struct Gcm {
    aes: block::Aes,
    htable: [U128; 16],
}

struct Ghash<'a> {
    htable: &'a [U128; 16],
    xi: Xi,
}

impl Ghash<'_> {
    /// Absorb `data`, zero-padded to a whole number of blocks.
    fn update(&mut self, data: &[u8]) {
        let full = data.len() & !15;
        if full > 0 {
            // SAFETY: `full` (a non-zero multiple of 16) readable bytes; Xi and the table are ours.
            unsafe { camrelay_gcm_ghash_4bit(&mut self.xi, self.htable.as_ptr(), data.as_ptr(), full) };
        }
        let rest = &data[full..];
        if !rest.is_empty() {
            let mut last = [0u8; 16];
            last[..rest.len()].copy_from_slice(rest);
            // SAFETY: one 16-byte block.
            unsafe { camrelay_gcm_ghash_4bit(&mut self.xi, self.htable.as_ptr(), last.as_ptr(), 16) };
        }
    }
}

impl Gcm {
    pub fn new(key: &[u8; 16]) -> Gcm {
        let aes = block::Aes::new(key);
        let h = aes.encrypt(&[0; 16]);
        let h = [u64::from_be_bytes(h[..8].try_into().unwrap()), u64::from_be_bytes(h[8..].try_into().unwrap())];
        let mut htable = [U128 { hi: 0, lo: 0 }; 16];
        // SAFETY: a 16-entry table and the two halves of H.
        unsafe { camrelay_gcm_init_4bit(htable.as_mut_ptr(), h.as_ptr()) };
        Gcm { aes, htable }
    }

    fn counter_block(nonce: &[u8; 12], ctr: u32) -> [u8; 16] {
        let mut b = [0u8; 16];
        b[..12].copy_from_slice(nonce);
        b[12..].copy_from_slice(&ctr.to_be_bytes());
        b
    }

    /// XOR `buf` with the key stream that starts at counter 2 (counter 1 masks the tag).
    fn ctr(&self, nonce: &[u8; 12], buf: &mut [u8]) {
        let (block, key) = self.aes.raw();
        // SAFETY: `buf` is writable for its length; nonce is 12 bytes; key and block match.
        unsafe { camrelay_gcm_ctr32(buf.as_mut_ptr(), buf.len(), nonce.as_ptr(), 2, key, block) };
    }

    fn tag(&self, nonce: &[u8; 12], aad: &[u8], ciphertext: &[u8]) -> [u8; 16] {
        let mut g = Ghash { htable: &self.htable, xi: Xi([0; 16]) };
        g.update(aad);
        g.update(ciphertext);
        let mut lens = [0u8; 16];
        lens[..8].copy_from_slice(&(aad.len() as u64 * 8).to_be_bytes());
        lens[8..].copy_from_slice(&(ciphertext.len() as u64 * 8).to_be_bytes());
        g.update(&lens);
        let mask = self.aes.encrypt(&Self::counter_block(nonce, 1));
        let mut tag = g.xi.0;
        for (t, m) in tag.iter_mut().zip(mask) {
            *t ^= m;
        }
        tag
    }

    /// Encrypt `buf` in place; returns the tag.
    pub fn seal(&self, nonce: &[u8; 12], aad: &[u8], buf: &mut [u8]) -> [u8; 16] {
        self.ctr(nonce, buf);
        self.tag(nonce, aad, buf)
    }

    /// Check the tag, then decrypt `buf` in place. On failure `buf` is left as it was.
    pub fn open(&self, nonce: &[u8; 12], aad: &[u8], buf: &mut [u8], tag: &[u8]) -> Result<(), ()> {
        let want = self.tag(nonce, aad, buf);
        // Constant-time comparison.
        let diff = want.iter().zip(tag).fold(0u8, |d, (a, b)| d | (a ^ b));
        if tag.len() != TAG_LEN || diff != 0 {
            return Err(());
        }
        self.ctr(nonce, buf);
        Ok(())
    }
}

/// TLS13_AES_128_GCM_SHA256 with ring's hash and HKDF but the AES-GCM above.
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
        aead_alg: &Aes128Gcm,
        quic: None,
    }));
    SupportedCipherSuite::Tls13(suite)
}

struct Aes128Gcm;

fn gcm(key: &AeadKey) -> Gcm {
    // rustls hands us exactly key_len() bytes.
    Gcm::new(key.as_ref().try_into().expect("16-byte key"))
}

impl Tls13AeadAlgorithm for Aes128Gcm {
    fn encrypter(&self, key: AeadKey, iv: Iv) -> Box<dyn MessageEncrypter> {
        Box::new(Encrypter { gcm: gcm(&key), iv })
    }

    fn decrypter(&self, key: AeadKey, iv: Iv) -> Box<dyn MessageDecrypter> {
        Box::new(Decrypter { gcm: gcm(&key), iv })
    }

    fn key_len(&self) -> usize {
        16
    }

    fn extract_keys(&self, key: AeadKey, iv: Iv) -> Result<ConnectionTrafficSecrets, UnsupportedOperationError> {
        Ok(ConnectionTrafficSecrets::Aes128Gcm { key, iv })
    }
}

struct Encrypter {
    gcm: Gcm,
    iv: Iv,
}

impl MessageEncrypter for Encrypter {
    fn encrypt(&mut self, msg: OutboundPlainMessage<'_>, seq: u64) -> Result<OutboundOpaqueMessage, Error> {
        let total_len = self.encrypted_payload_len(msg.payload.len());
        let mut payload = PrefixedPayload::with_capacity(total_len);
        payload.extend_from_chunks(&msg.payload);
        payload.extend_from_slice(&msg.typ.to_array());
        let nonce = Nonce::new(&self.iv, seq).0;
        let tag = self.gcm.seal(&nonce, &make_tls13_aad(total_len), payload.as_mut());
        payload.extend_from_slice(&tag);
        // TLS 1.3 application data records carry the TLS 1.2 legacy version (RFC 8446 §5.1).
        Ok(OutboundOpaqueMessage::new(ContentType::ApplicationData, ProtocolVersion::TLSv1_2, payload))
    }

    fn encrypted_payload_len(&self, payload_len: usize) -> usize {
        payload_len + 1 + TAG_LEN
    }
}

struct Decrypter {
    gcm: Gcm,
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
        self.gcm.open(&nonce, &aad, data, tag).map_err(|_| Error::DecryptError)?;
        payload.truncate(plain_len);
        msg.into_tls13_unpadded_message()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::aead::{AES_128_GCM, Aad, LessSafeKey, Nonce as RNonce, UnboundKey};
    use rustls::crypto::cipher::OutboundChunks;

    const KEY: [u8; 16] = [1, 8, 15, 22, 29, 36, 43, 50, 57, 64, 71, 78, 85, 92, 99, 106];
    const IV: [u8; 12] = [9, 8, 7, 6, 5, 4, 3, 2, 1, 0, 11, 12];

    fn ring_key() -> LessSafeKey {
        LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &KEY).unwrap())
    }

    fn data(len: usize) -> Vec<u8> {
        (0..len as u32).map(|i| (i * 31 % 251) as u8).collect()
    }

    /// NIST GCM test case 4 (AES-128, 60-byte plaintext, 20-byte AAD).
    #[test]
    fn nist_vector() {
        let hex = |s: &str| (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect::<Vec<u8>>();
        let key: [u8; 16] = hex("feffe9928665731c6d6a8f9467308308").try_into().unwrap();
        let nonce: [u8; 12] = hex("cafebabefacedbaddecaf888").try_into().unwrap();
        let aad = hex("feedfacedeadbeeffeedfacedeadbeefabaddad2");
        let mut buf = hex("d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39");
        let tag = Gcm::new(&key).seal(&nonce, &aad, &mut buf);
        assert_eq!(buf, hex("42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e091"));
        assert_eq!(tag.to_vec(), hex("5bc94fbc3221a5db94fae95ae7121a47"));
    }

    /// Same output as ring for many lengths (partial blocks, AAD), and each opens the other's.
    #[test]
    fn matches_ring() {
        let gcm = Gcm::new(&KEY);
        for len in [0, 1, 15, 16, 17, 31, 32, 33, 100, 1000, 16385] {
            for aad_len in [0, 5, 13, 16, 40] {
                let aad = data(aad_len);
                let nonce = Nonce::new(&Iv::new(IV), len as u64 * 7 + aad_len as u64).0;
                let mut ours = data(len);
                let tag = gcm.seal(&nonce, &aad, &mut ours);
                let mut theirs = data(len);
                let rtag = ring_key()
                    .seal_in_place_separate_tag(RNonce::assume_unique_for_key(nonce), Aad::from(&aad), &mut theirs)
                    .unwrap();
                assert_eq!(ours, theirs, "len {len} aad {aad_len}");
                assert_eq!(&tag[..], rtag.as_ref(), "len {len} aad {aad_len}");
                gcm.open(&nonce, &aad, &mut theirs, rtag.as_ref()).unwrap();
                assert_eq!(theirs, data(len));
            }
        }
    }

    fn seal_record(data: &[u8], seq: u64) -> Vec<u8> {
        let mut enc = Encrypter { gcm: Gcm::new(&KEY), iv: Iv::new(IV) };
        let msg = OutboundPlainMessage {
            typ: ContentType::ApplicationData,
            version: ProtocolVersion::TLSv1_2,
            payload: OutboundChunks::Single(data),
        };
        enc.encrypt(msg, seq).unwrap().encode()
    }

    fn open_record(rec: &mut [u8], seq: u64) -> Result<Vec<u8>, Error> {
        let mut dec = Decrypter { gcm: Gcm::new(&KEY), iv: Iv::new(IV) };
        let msg = InboundOpaqueMessage::new(ContentType::ApplicationData, ProtocolVersion::TLSv1_2, &mut rec[5..]);
        dec.decrypt(msg, seq).map(|m| m.payload.to_vec())
    }

    #[test]
    fn tls_records_round_trip() {
        for (len, seq) in [(0, 0), (1, 1), (5000, 1 << 40)] {
            let mut rec = seal_record(&data(len), seq);
            assert_eq!(open_record(&mut rec, seq).unwrap(), data(len));
        }
    }

    #[test]
    fn rejects_tampering() {
        let mut rec = seal_record(b"hello camera", 5);
        let n = rec.len();
        rec[n - 1] ^= 1;
        assert!(open_record(&mut rec, 5).is_err());
        let mut rec = seal_record(b"hello camera", 5);
        rec[6] ^= 1;
        assert!(open_record(&mut rec, 5).is_err(), "changed ciphertext");
        let mut rec = seal_record(b"hello camera", 5);
        assert!(open_record(&mut rec, 6).is_err(), "wrong sequence number");
        assert!(open_record(&mut [23, 3, 3, 0, 4, 1, 2, 3, 4], 0).is_err(), "shorter than a tag");
    }
}
