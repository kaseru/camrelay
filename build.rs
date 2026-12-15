//! Builds OpenSSL's AES-GCM pieces used by the tunnel on MIPS (see src/softaes.rs and
//! vendor/openssl). GHASH is portable C and is also built elsewhere so the unit tests can check
//! the GCM code on the development machine (with csrc/gcm_ctr.c, camrelay's counter mode); it is
//! only linked where it is used.

fn main() {
    println!("cargo:rerun-if-changed=vendor/openssl");
    println!("cargo:rerun-if-changed=csrc");
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();

    let mut ghash = cc::Build::new();
    ghash.file("vendor/openssl/ghash-4bit.c").file("csrc/gcm_ctr.c").opt_level(3).warnings(false);
    if arch == "mips" {
        // Non-PIC like OpenSSL's own build: on MIPS o32, PIC sends every table access and call
        // through the GOT and made this code 2-3x slower. The release binary is static, not PIE.
        ghash.flag("-march=mips32r2").pic(false);
    }
    ghash.compile("camrelay_ghash");

    if arch == "mips" {
        let mut aes = cc::Build::new();
        aes.file("vendor/openssl/aes-mips.S")
            .include("vendor/openssl")
            // Same baseline as Rust's mipsel target; selects the asm's MIPS32R2 code paths.
            .flag("-march=mips32r2")
            .pic(false)
            .define("AES_encrypt", "camrelay_AES_encrypt")
            .define("AES_decrypt", "camrelay_AES_decrypt")
            .define("AES_set_encrypt_key", "camrelay_AES_set_encrypt_key")
            .define("AES_set_decrypt_key", "camrelay_AES_set_decrypt_key");
        aes.compile("camrelay_aes_mips");
    }
}
