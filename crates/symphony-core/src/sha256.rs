//! Pure-Rust FIPS 180-4 SHA-256 hashing with zero external dependencies.

#![deny(clippy::arithmetic_side_effects)]

use std::fmt::Write as _;

const INITIAL_STATE: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

const ROUND_CONSTANTS: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

/// Computes the raw 32-byte SHA-256 digest of `input`.
pub fn sha256_bytes(input: &[u8]) -> [u8; 32] {
    let mut state = INITIAL_STATE;
    let bit_len = u64::try_from(input.len())
        .unwrap_or(u64::MAX)
        .wrapping_mul(8);

    let (blocks, rem) = input.as_chunks::<64>();
    for block in blocks {
        compress_block(&mut state, block);
    }
    let mut pad = [0u8; 128];
    if let Some(dst) = pad.get_mut(..rem.len()) {
        dst.copy_from_slice(rem);
    }
    if let Some(slot) = pad.get_mut(rem.len()) {
        *slot = 0x80;
    }

    let padded_len: usize = if rem.len() < 56 { 64 } else { 128 };
    let len_start = padded_len.saturating_sub(8);
    if let Some(dst) = pad.get_mut(len_start..padded_len) {
        dst.copy_from_slice(&bit_len.to_be_bytes());
    }

    if let Some(first) = pad.get(..64)
        && let Ok(arr) = <[u8; 64]>::try_from(first)
    {
        compress_block(&mut state, &arr);
    }
    if padded_len == 128
        && let Some(second) = pad.get(64..128)
        && let Ok(arr) = <[u8; 64]>::try_from(second)
    {
        compress_block(&mut state, &arr);
    }

    let mut out = [0u8; 32];
    for (idx, word) in state.iter().enumerate() {
        let start = idx.saturating_mul(4);
        let end = start.saturating_add(4);
        if let Some(dst) = out.get_mut(start..end) {
            dst.copy_from_slice(&word.to_be_bytes());
        }
    }
    out
}

/// Computes the lowercase 64-character hexadecimal SHA-256 digest of `input`.
pub fn sha256_hex(input: &[u8]) -> String {
    let digest = sha256_bytes(input);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// Computes SHA-256 over `text` followed by a single `\n`, matching Bash `sha256_text`
/// (`printf '%s\n' "$text" | shasum -a 256`).
pub fn sha256_text_line(text: &str) -> String {
    let mut buf = Vec::with_capacity(text.len().saturating_add(1));
    buf.extend_from_slice(text.as_bytes());
    buf.push(b'\n');
    sha256_hex(&buf)
}

fn compress_block(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut schedule = [0u32; 64];
    let (words, _) = block.as_chunks::<4>();
    for (idx, word) in words.iter().enumerate() {
        if let Some(slot) = schedule.get_mut(idx) {
            *slot = u32::from_be_bytes(*word);
        }
    }
    for idx in 16usize..64 {
        let w_m15 = schedule.get(idx.saturating_sub(15)).copied().unwrap_or(0);
        let w_m2 = schedule.get(idx.saturating_sub(2)).copied().unwrap_or(0);
        let w_m16 = schedule.get(idx.saturating_sub(16)).copied().unwrap_or(0);
        let w_m7 = schedule.get(idx.saturating_sub(7)).copied().unwrap_or(0);
        let s0 = w_m15.rotate_right(7) ^ w_m15.rotate_right(18) ^ (w_m15 >> 3);
        let s1 = w_m2.rotate_right(17) ^ w_m2.rotate_right(19) ^ (w_m2 >> 10);
        let val = w_m16.wrapping_add(s0).wrapping_add(w_m7).wrapping_add(s1);
        if let Some(slot) = schedule.get_mut(idx) {
            *slot = val;
        }
    }

    let [
        mut ha,
        mut hb,
        mut hc,
        mut hd,
        mut he,
        mut hf,
        mut hg,
        mut hh,
    ] = *state;

    for (round_k, round_w) in ROUND_CONSTANTS.iter().zip(schedule.iter()) {
        let s1 = he.rotate_right(6) ^ he.rotate_right(11) ^ he.rotate_right(25);
        let ch = (he & hf) ^ ((!he) & hg);
        let temp1 = hh
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(*round_k)
            .wrapping_add(*round_w);
        let s0 = ha.rotate_right(2) ^ ha.rotate_right(13) ^ ha.rotate_right(22);
        let maj = (ha & hb) ^ (ha & hc) ^ (hb & hc);
        let temp2 = s0.wrapping_add(maj);

        hh = hg;
        hg = hf;
        hf = he;
        he = hd.wrapping_add(temp1);
        hd = hc;
        hc = hb;
        hb = ha;
        ha = temp1.wrapping_add(temp2);
    }

    let [s0, s1, s2, s3, s4, s5, s6, s7] = *state;
    *state = [
        s0.wrapping_add(ha),
        s1.wrapping_add(hb),
        s2.wrapping_add(hc),
        s3.wrapping_add(hd),
        s4.wrapping_add(he),
        s5.wrapping_add(hf),
        s6.wrapping_add(hg),
        s7.wrapping_add(hh),
    ];
}

#[cfg(test)]
mod tests {
    use super::{sha256_hex, sha256_text_line};

    #[test]
    fn matches_fips_180_4_standard_test_vectors() {
        // Oracle: NIST FIPS 180-4 / RFC 6234 SHA-256 test vectors
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        // Oracle: printf '%s\n' '{}' | shasum -a 256
        assert_eq!(
            sha256_text_line("{}"),
            "ca3d163bab055381827226140568f3bef7eaac187cebd76878e0b63e9e442356"
        );
    }
}
