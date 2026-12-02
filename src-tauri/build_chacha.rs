// ChaCha20 keystream XOR — shared by build.rs (sealing) and the generated embedded_keys.rs (opening).
#[inline(never)]
fn qr(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]); s[d] ^= s[a]; s[d] = s[d].rotate_left(16);
    s[c] = s[c].wrapping_add(s[d]); s[b] ^= s[c]; s[b] = s[b].rotate_left(12);
    s[a] = s[a].wrapping_add(s[b]); s[d] ^= s[a]; s[d] = s[d].rotate_left(8);
    s[c] = s[c].wrapping_add(s[d]); s[b] ^= s[c]; s[b] = s[b].rotate_left(7);
}

fn chacha_xor(key: &[u8; 32], nonce: &[u8; 12], data: &mut [u8]) {
    for (blk, chunk) in data.chunks_mut(64).enumerate() {
        let mut st = [0u32; 16];
        st[0] = 0x6170_7865; st[1] = 0x3320_646e; st[2] = 0x7962_2d32; st[3] = 0x6b20_6574;
        for i in 0..8 { st[4 + i] = u32::from_le_bytes([key[4*i], key[4*i+1], key[4*i+2], key[4*i+3]]); }
        st[12] = blk as u32 + 1;
        for i in 0..3 { st[13 + i] = u32::from_le_bytes([nonce[4*i], nonce[4*i+1], nonce[4*i+2], nonce[4*i+3]]); }
        let init = st;
        for _ in 0..10 {
            qr(&mut st, 0, 4, 8, 12); qr(&mut st, 1, 5, 9, 13); qr(&mut st, 2, 6, 10, 14); qr(&mut st, 3, 7, 11, 15);
            qr(&mut st, 0, 5, 10, 15); qr(&mut st, 1, 6, 11, 12); qr(&mut st, 2, 7, 8, 13); qr(&mut st, 3, 4, 9, 14);
        }
        for i in 0..16 {
            let w = st[i].wrapping_add(init[i]).to_le_bytes();
            for j in 0..4 {
                if let Some(b) = chunk.get_mut(4 * i + j) { *b ^= w[j]; }
            }
        }
    }
}
