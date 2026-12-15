/*
 * GCM counter mode for src/softaes.rs (camrelay, MIT): XOR buf with AES(nonce || ctr), ctr
 * counting up from `ctr` (big-endian, 32-bit, as GCM's inc32). Lives in C so it is built at -O3
 * and XORs whole 32-bit words; unaligned access goes through memcpy (lwl/lwr on MIPS).
 */
#include <stddef.h>
#include <stdint.h>
#include <string.h>

typedef void (*block_f)(const uint8_t in[16], uint8_t out[16], const void *key);

void camrelay_gcm_ctr32(uint8_t *buf, size_t len, const uint8_t nonce[12], uint32_t ctr,
    const void *key, block_f block)
{
    uint8_t cb[16], ks[16];
    memcpy(cb, nonce, 12);
    while (len) {
        cb[12] = (uint8_t)(ctr >> 24);
        cb[13] = (uint8_t)(ctr >> 16);
        cb[14] = (uint8_t)(ctr >> 8);
        cb[15] = (uint8_t)ctr;
        block(cb, ks, key);
        if (len >= 16) {
            for (int i = 0; i < 16; i += 4) {
                uint32_t a, b;
                memcpy(&a, buf + i, 4);
                memcpy(&b, ks + i, 4);
                a ^= b;
                memcpy(buf + i, &a, 4);
            }
            buf += 16;
            len -= 16;
        } else {
            for (size_t i = 0; i < len; i++)
                buf[i] ^= ks[i];
            len = 0;
        }
        ctr++;
    }
}
