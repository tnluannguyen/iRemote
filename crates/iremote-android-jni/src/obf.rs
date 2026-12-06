/// Compile-time XOR string obfuscation so sensitive URLs and endpoint paths
/// never appear as plaintext ASCII literals in the `.rodata` section of `libiremote_android.so`.
#[inline(never)]
pub fn decode_obf(enc: &[u8], seed: u8) -> String {
    let mut out = Vec::with_capacity(enc.len());
    let mut k = seed;
    for (i, &b) in enc.iter().enumerate() {
        k = k.wrapping_mul(31).wrapping_add((i as u8).wrapping_mul(17) ^ 0xA5);
        out.push(b ^ k);
    }
    String::from_utf8(out).unwrap_or_default()
}

pub const fn encode_byte(b: u8, idx: usize, seed: u8) -> u8 {
    let mut k = seed;
    let mut i = 0usize;
    while i <= idx {
        k = k.wrapping_mul(31).wrapping_add((i as u8).wrapping_mul(17) ^ 0xA5);
        i += 1;
    }
    b ^ k
}

#[macro_export]
macro_rules! obf_str {
    ($s:literal, $seed:literal) => {{
        const RAW: &[u8] = $s.as_bytes();
        const LEN: usize = RAW.len();
        const ENC: [u8; LEN] = {
            let mut arr = [0u8; LEN];
            let mut i = 0;
            while i < LEN {
                arr[i] = $crate::obf::encode_byte(RAW[i], i, $seed);
                i += 1;
            }
            arr
        };
        $crate::obf::decode_obf(&ENC, $seed)
    }};
}

#[cfg(test)]
mod tests {
    #[test]
    fn roundtrip_obf_str() {
        let s = obf_str!("https://relay.example.com", 0x5D);
        assert_eq!(s, "https://relay.example.com");
    }
}
