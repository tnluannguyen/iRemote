//! Pure-Rust implementation of `moonlight-common-c`'s `PlatformCrypto.h` C ABI.
//! Eliminates OpenSSL / mbedTLS cross-compilation for Android while preserving
//! exact AES-128-GCM (12B & 16B IV + 512-bit replay window), AES-128-CBC (streaming + PKCS7),
//! and CSPRNG semantics.

use aes::cipher::{consts::{U12, U16}, BlockDecrypt, BlockEncrypt, KeyInit};
use aes::{Aes128, Block};
use aes_gcm::{AeadInPlace, AesGcm, Tag};
use rand::RngCore;
use std::os::raw::{c_int, c_uchar, c_uint};

const ALGORITHM_AES_CBC: c_int = 1;
const ALGORITHM_AES_GCM: c_int = 2;

const CIPHER_FLAG_RESET_IV: c_int = 0x01;
const CIPHER_FLAG_FINISH: c_int = 0x02;
const CIPHER_FLAG_PAD_TO_BLOCK_SIZE: c_int = 0x04;
const CIPHER_FLAG_NO_REPLAY_CHECK: c_int = 0x08;

const REPLAY_WINDOW_SIZE: u32 = 512;
const REPLAY_WINDOW_WORDS: usize = (REPLAY_WINDOW_SIZE as usize) / 64;

#[derive(Default)]
struct ReplayWindow {
    decrypted_authed_message: bool,
    last_decrypted_authed_seq_num: u32,
    replay_window: [u64; REPLAY_WINDOW_WORDS],
}

pub struct PltCryptoContext {
    initialized: bool,
    key: [u8; 16],
    cbc_iv: [u8; 16],
    replay_windows: Vec<ReplayWindow>,
}

fn is_replayed_message(
    ctx: &PltCryptoContext,
    algorithm: c_int,
    flags: c_int,
    replay_window_index: u8,
    sequence_number: u32,
) -> bool {
    if algorithm == ALGORITHM_AES_CBC || (flags & CIPHER_FLAG_NO_REPLAY_CHECK) != 0 {
        return false;
    }
    let idx = replay_window_index as usize;
    if idx >= ctx.replay_windows.len() {
        return true;
    }
    let win = &ctx.replay_windows[idx];
    if !win.decrypted_authed_message {
        return false;
    }
    let diff = sequence_number.wrapping_sub(win.last_decrypted_authed_seq_num);
    if diff > 0 && diff < 0x8000_0000 {
        return false;
    }
    if diff == 0 {
        return true;
    }
    let offset = win.last_decrypted_authed_seq_num.wrapping_sub(sequence_number);
    if offset >= REPLAY_WINDOW_SIZE {
        return true;
    }
    let word_idx = (offset / 64) as usize;
    let bit_idx = offset % 64;
    (win.replay_window[word_idx] & (1u64 << bit_idx)) != 0
}

fn shift_replay_window(win: &mut ReplayWindow, shift: u32) {
    if shift >= REPLAY_WINDOW_SIZE {
        win.replay_window = [0u64; REPLAY_WINDOW_WORDS];
        win.replay_window[0] = 1;
        return;
    }
    let word_shift = (shift / 64) as usize;
    let bit_shift = shift % 64;
    for i in (0..REPLAY_WINDOW_WORDS).rev() {
        let mut val = 0u64;
        if i >= word_shift {
            val = win.replay_window[i - word_shift] << bit_shift;
            if bit_shift > 0 && i > word_shift {
                val |= win.replay_window[i - word_shift - 1] >> (64 - bit_shift);
            }
        }
        win.replay_window[i] = val;
    }
    win.replay_window[0] |= 1;
}

fn record_successful_auth_decryption(
    ctx: &mut PltCryptoContext,
    flags: c_int,
    replay_window_index: u8,
    sequence_number: u32,
) {
    if (flags & CIPHER_FLAG_NO_REPLAY_CHECK) != 0 {
        return;
    }
    let idx = replay_window_index as usize;
    if idx >= ctx.replay_windows.len() {
        return;
    }
    let win = &mut ctx.replay_windows[idx];
    if !win.decrypted_authed_message {
        win.decrypted_authed_message = true;
        win.last_decrypted_authed_seq_num = sequence_number;
        win.replay_window = [0u64; REPLAY_WINDOW_WORDS];
        win.replay_window[0] = 1;
        return;
    }
    let diff = sequence_number.wrapping_sub(win.last_decrypted_authed_seq_num);
    if diff > 0 && diff < 0x8000_0000 {
        shift_replay_window(win, diff);
        win.last_decrypted_authed_seq_num = sequence_number;
    } else if diff >= 0x8000_0000 {
        let offset = win.last_decrypted_authed_seq_num.wrapping_sub(sequence_number);
        if offset < REPLAY_WINDOW_SIZE {
            let word_idx = (offset / 64) as usize;
            let bit_idx = offset % 64;
            win.replay_window[word_idx] |= 1u64 << bit_idx;
        }
    }
}

/// # Safety
/// Caller must eventually destroy the returned pointer with `PltDestroyCryptoContext`.
#[no_mangle]
pub unsafe extern "C" fn PltCreateCryptoContext(
    replay_window_count: c_uchar,
) -> *mut PltCryptoContext {
    let mut windows = Vec::with_capacity(replay_window_count as usize);
    for _ in 0..replay_window_count {
        windows.push(ReplayWindow::default());
    }
    let ctx = Box::new(PltCryptoContext {
        initialized: false,
        key: [0u8; 16],
        cbc_iv: [0u8; 16],
        replay_windows: windows,
    });
    Box::into_raw(ctx)
}

/// # Safety
/// `ctx` must be null or a valid pointer previously allocated by `PltCreateCryptoContext` and not freed.
#[no_mangle]
pub unsafe extern "C" fn PltDestroyCryptoContext(ctx: *mut PltCryptoContext) {
    if !ctx.is_null() {
        drop(Box::from_raw(ctx));
    }
}

/// # Safety
/// `data` must point to a valid writable buffer of at least `length` bytes when `length > 0`.
#[no_mangle]
pub unsafe extern "C" fn PltGenerateRandomData(data: *mut c_uchar, length: c_int) {
    if data.is_null() || length <= 0 {
        return;
    }
    let slice = std::slice::from_raw_parts_mut(data, length as usize);
    rand::thread_rng().fill_bytes(slice);
}

/// # Safety
/// All non-null pointers and lengths must conform to the `PlatformCrypto.h` C ABI contract.
#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub unsafe extern "C" fn PltEncryptMessage(
    ctx_ptr: *mut PltCryptoContext,
    algorithm: c_int,
    flags: c_int,
    key: *mut c_uchar,
    key_length: c_int,
    iv: *mut c_uchar,
    iv_length: c_int,
    tag: *mut c_uchar,
    tag_length: c_int,
    input_data: *mut c_uchar,
    input_data_length: c_int,
    output_data: *mut c_uchar,
    output_data_length: *mut c_int,
) -> bool {
    if ctx_ptr.is_null()
        || key.is_null()
        || iv.is_null()
        || input_data.is_null()
        || output_data.is_null()
        || output_data_length.is_null()
        || key_length != 16
        || input_data_length < 0
    {
        return false;
    }

    let ctx = &mut *ctx_ptr;
    let key_slice = std::slice::from_raw_parts(key, 16);
    let in_len = input_data_length as usize;

    if algorithm == ALGORITHM_AES_GCM {
        if tag.is_null() || tag_length != 16 || (iv_length != 12 && iv_length != 16) {
            return false;
        }
        if !ctx.initialized {
            ctx.key.copy_from_slice(key_slice);
            ctx.initialized = true;
        }
        let in_slice = std::slice::from_raw_parts(input_data, in_len);
        let out_slice = std::slice::from_raw_parts_mut(output_data, in_len);
        out_slice.copy_from_slice(in_slice);
        let iv_slice = std::slice::from_raw_parts(iv, iv_length as usize);

        let tag_res = if iv_length == 12 {
            let cipher = AesGcm::<Aes128, U12>::new_from_slice(&ctx.key).ok();
            let Some(c) = cipher else { return false };
            c.encrypt_in_place_detached(iv_slice.into(), b"", out_slice)
        } else {
            let cipher = AesGcm::<Aes128, U16>::new_from_slice(&ctx.key).ok();
            let Some(c) = cipher else { return false };
            c.encrypt_in_place_detached(iv_slice.into(), b"", out_slice)
        };

        let Ok(computed_tag) = tag_res else {
            return false;
        };
        std::ptr::copy_nonoverlapping(computed_tag.as_ptr(), tag, 16);
        *output_data_length = input_data_length;
        true
    } else if algorithm == ALGORITHM_AES_CBC {
        if iv_length != 16 {
            return false;
        }
        let iv_slice = std::slice::from_raw_parts(iv, 16);
        if !ctx.initialized {
            ctx.key.copy_from_slice(key_slice);
            ctx.cbc_iv.copy_from_slice(iv_slice);
            ctx.initialized = true;
        } else if (flags & CIPHER_FLAG_RESET_IV) != 0 {
            ctx.cbc_iv.copy_from_slice(iv_slice);
        }

        let pad_to_block = (flags & CIPHER_FLAG_PAD_TO_BLOCK_SIZE) != 0;
        let finish = (flags & CIPHER_FLAG_FINISH) != 0;

        let mut buf = if pad_to_block || finish {
            let padded_len = ((in_len / 16) + 1) * 16;
            let pad_byte = (padded_len - in_len) as u8;
            let mut v = Vec::with_capacity(padded_len);
            v.extend_from_slice(std::slice::from_raw_parts(input_data, in_len));
            v.resize(padded_len, pad_byte);
            if pad_to_block {
                // Keep exact C behavior: also write PKCS7 bytes in-place to inputData
                std::ptr::copy_nonoverlapping(
                    v.as_ptr().add(in_len),
                    input_data.add(in_len),
                    padded_len - in_len,
                );
            }
            v
        } else {
            if !in_len.is_multiple_of(16) {
                return false;
            }
            std::slice::from_raw_parts(input_data, in_len).to_vec()
        };

        let cipher = Aes128::new_from_slice(&ctx.key).unwrap();
        let (chunks, _) = buf.as_chunks_mut::<16>();
        for chunk in chunks {
            for i in 0..16 {
                chunk[i] ^= ctx.cbc_iv[i];
            }
            let block = Block::from_mut_slice(chunk.as_mut_slice());
            cipher.encrypt_block(block);
            ctx.cbc_iv.copy_from_slice(chunk);
        }

        std::ptr::copy_nonoverlapping(buf.as_ptr(), output_data, buf.len());
        *output_data_length = buf.len() as c_int;
        true
    } else {
        false
    }
}

/// # Safety
/// All non-null pointers and lengths must conform to the `PlatformCrypto.h` C ABI contract.
#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub unsafe extern "C" fn PltDecryptMessage(
    ctx_ptr: *mut PltCryptoContext,
    algorithm: c_int,
    flags: c_int,
    replay_window_index: c_uchar,
    sequence_number: c_uint,
    key: *mut c_uchar,
    key_length: c_int,
    iv: *mut c_uchar,
    iv_length: c_int,
    tag: *mut c_uchar,
    tag_length: c_int,
    input_data: *mut c_uchar,
    input_data_length: c_int,
    output_data: *mut c_uchar,
    output_data_length: *mut c_int,
) -> bool {
    if ctx_ptr.is_null()
        || key.is_null()
        || iv.is_null()
        || input_data.is_null()
        || output_data.is_null()
        || output_data_length.is_null()
        || key_length != 16
        || input_data_length < 0
    {
        return false;
    }

    let ctx = &mut *ctx_ptr;
    if is_replayed_message(ctx, algorithm, flags, replay_window_index, sequence_number) {
        return false;
    }

    let key_slice = std::slice::from_raw_parts(key, 16);
    let in_len = input_data_length as usize;

    if algorithm == ALGORITHM_AES_GCM {
        if tag.is_null() || tag_length != 16 || (iv_length != 12 && iv_length != 16) {
            return false;
        }
        if !ctx.initialized {
            ctx.key.copy_from_slice(key_slice);
            ctx.initialized = true;
        }
        let in_slice = std::slice::from_raw_parts(input_data, in_len);
        let out_slice = std::slice::from_raw_parts_mut(output_data, in_len);
        out_slice.copy_from_slice(in_slice);
        let iv_slice = std::slice::from_raw_parts(iv, iv_length as usize);
        let tag_slice = std::slice::from_raw_parts(tag, 16);
        let gcm_tag = Tag::from_slice(tag_slice);

        let dec_res = if iv_length == 12 {
            let cipher = AesGcm::<Aes128, U12>::new_from_slice(&ctx.key).ok();
            let Some(c) = cipher else { return false };
            c.decrypt_in_place_detached(iv_slice.into(), b"", out_slice, gcm_tag)
        } else {
            let cipher = AesGcm::<Aes128, U16>::new_from_slice(&ctx.key).ok();
            let Some(c) = cipher else { return false };
            c.decrypt_in_place_detached(iv_slice.into(), b"", out_slice, gcm_tag)
        };

        if dec_res.is_err() {
            return false;
        }
        record_successful_auth_decryption(ctx, flags, replay_window_index, sequence_number);
        *output_data_length = input_data_length;
        true
    } else if algorithm == ALGORITHM_AES_CBC {
        if iv_length != 16 || in_len == 0 || !in_len.is_multiple_of(16) {
            return false;
        }
        let iv_slice = std::slice::from_raw_parts(iv, 16);
        if !ctx.initialized {
            ctx.key.copy_from_slice(key_slice);
            ctx.cbc_iv.copy_from_slice(iv_slice);
            ctx.initialized = true;
        } else if (flags & CIPHER_FLAG_RESET_IV) != 0 {
            ctx.cbc_iv.copy_from_slice(iv_slice);
        }

        let in_slice = std::slice::from_raw_parts(input_data, in_len);
        let out_slice = std::slice::from_raw_parts_mut(output_data, in_len);
        let cipher = Aes128::new_from_slice(&ctx.key).unwrap();

        let (src_chunks, _) = in_slice.as_chunks::<16>();
        let (dst_chunks, _) = out_slice.as_chunks_mut::<16>();
        for (src_chunk, dst_chunk) in src_chunks.iter().zip(dst_chunks.iter_mut()) {
            let prev_ct = *src_chunk;
            *dst_chunk = prev_ct;
            let block = Block::from_mut_slice(dst_chunk.as_mut_slice());
            cipher.decrypt_block(block);
            for i in 0..16 {
                dst_chunk[i] ^= ctx.cbc_iv[i];
            }
            ctx.cbc_iv = prev_ct;
        }

        let mut final_len = in_len;
        if (flags & CIPHER_FLAG_FINISH) != 0 {
            let pad = out_slice[in_len - 1] as usize;
            if pad == 0 || pad > 16 || pad > in_len {
                return false;
            }
            for &b in &out_slice[in_len - pad..in_len] {
                if b as usize != pad {
                    return false;
                }
            }
            final_len -= pad;
        }
        *output_data_length = final_len as c_int;
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gcm_12_and_16_roundtrip_and_replay_protection() {
        unsafe {
            let enc_ctx = PltCreateCryptoContext(0);
            let dec_ctx = PltCreateCryptoContext(1);
            let mut key = [0x42u8; 16];
            for iv_len in [12usize, 16usize] {
                let mut iv = [0x11u8; 16];
                let mut plain = *b"Hello iRemote Android Stream!";
                let mut ct = [0u8; 64];
                let mut pt = [0u8; 64];
                let mut tag = [0u8; 16];
                let mut ct_len = 0;
                let mut pt_len = 0;

                assert!(PltEncryptMessage(
                    enc_ctx,
                    ALGORITHM_AES_GCM,
                    0,
                    key.as_mut_ptr(),
                    16,
                    iv.as_mut_ptr(),
                    iv_len as c_int,
                    tag.as_mut_ptr(),
                    16,
                    plain.as_mut_ptr(),
                    plain.len() as c_int,
                    ct.as_mut_ptr(),
                    &mut ct_len,
                ));
                assert_eq!(ct_len as usize, plain.len());

                let seq = if iv_len == 12 { 10 } else { 11 };
                assert!(PltDecryptMessage(
                    dec_ctx,
                    ALGORITHM_AES_GCM,
                    0,
                    0,
                    seq,
                    key.as_mut_ptr(),
                    16,
                    iv.as_mut_ptr(),
                    iv_len as c_int,
                    tag.as_mut_ptr(),
                    16,
                    ct.as_mut_ptr(),
                    ct_len,
                    pt.as_mut_ptr(),
                    &mut pt_len,
                ));
                assert_eq!(&pt[..pt_len as usize], &plain);

                // Replay of same seq must be rejected
                assert!(!PltDecryptMessage(
                    dec_ctx,
                    ALGORITHM_AES_GCM,
                    0,
                    0,
                    seq,
                    key.as_mut_ptr(),
                    16,
                    iv.as_mut_ptr(),
                    iv_len as c_int,
                    tag.as_mut_ptr(),
                    16,
                    ct.as_mut_ptr(),
                    ct_len,
                    pt.as_mut_ptr(),
                    &mut pt_len,
                ));
            }
            PltDestroyCryptoContext(enc_ctx);
            PltDestroyCryptoContext(dec_ctx);
        }
    }

    #[test]
    fn cbc_pkcs7_roundtrip() {
        unsafe {
            let enc_ctx = PltCreateCryptoContext(0);
            let dec_ctx = PltCreateCryptoContext(0);
            let mut key = [0x99u8; 16];
            let mut iv = [0x01u8; 16];
            let mut plain = [0u8; 48];
            let msg = b"OpusAudioFramePayload";
            plain[..msg.len()].copy_from_slice(msg);
            let mut ct = [0u8; 64];
            let mut pt = [0u8; 64];
            let mut ct_len = 0;
            let mut pt_len = 0;

            assert!(PltEncryptMessage(
                enc_ctx,
                ALGORITHM_AES_CBC,
                CIPHER_FLAG_RESET_IV | CIPHER_FLAG_FINISH,
                key.as_mut_ptr(),
                16,
                iv.as_mut_ptr(),
                16,
                std::ptr::null_mut(),
                0,
                plain.as_mut_ptr(),
                msg.len() as c_int,
                ct.as_mut_ptr(),
                &mut ct_len,
            ));
            assert_eq!(ct_len, 32);

            assert!(PltDecryptMessage(
                dec_ctx,
                ALGORITHM_AES_CBC,
                CIPHER_FLAG_RESET_IV | CIPHER_FLAG_FINISH,
                0,
                0,
                key.as_mut_ptr(),
                16,
                iv.as_mut_ptr(),
                16,
                std::ptr::null_mut(),
                0,
                ct.as_mut_ptr(),
                ct_len,
                pt.as_mut_ptr(),
                &mut pt_len,
            ));
            assert_eq!(&pt[..pt_len as usize], msg);

            PltDestroyCryptoContext(enc_ctx);
            PltDestroyCryptoContext(dec_ctx);
        }
    }
}
