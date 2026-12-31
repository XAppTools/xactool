// Adapted for xactool from rules_applecross ba79ad844cd1911e77a94601a31b891289156121 (Apache-2.0). See THIRD-PARTY.txt.
//! LZFSE as libcompression encodes it: the reference implementation with
//! its tunables, buffer and streaming encoders (docs/clean-room/lzfse.md).

use std::ffi::c_void;

unsafe extern "C" {
    fn lzfse_encode_scratch_size() -> usize;
    fn lzfse_encode_buffer(
        dst: *mut u8,
        dst_size: usize,
        src: *const u8,
        src_size: usize,
        scratch: *mut c_void,
    ) -> usize;
    fn lzfse_encode_stream_buffer(
        dst: *mut u8,
        dst_size: usize,
        src: *const u8,
        src_size: usize,
        scratch: *mut c_void,
    ) -> usize;
    fn lzvn_encode_scratch_size() -> usize;
    fn lzvn_encode_buffer(
        dst: *mut u8,
        dst_size: usize,
        src: *const u8,
        src_size: usize,
        scratch: *mut c_void,
    ) -> usize;
}

type Encoder = unsafe extern "C" fn(*mut u8, usize, *const u8, usize, *mut c_void) -> usize;

fn run(encoder: Encoder, src: &[u8], room: usize) -> Vec<u8> {
    // A raw block (12-byte header, the input, a 4-byte end marker) is the
    // largest output either encoder produces.
    let mut dst = vec![0u8; src.len() + 16 + room];
    let mut scratch = vec![0u8; unsafe { lzfse_encode_scratch_size() } + 1];
    let n = unsafe {
        encoder(
            dst.as_mut_ptr(),
            dst.len(),
            src.as_ptr(),
            src.len(),
            scratch.as_mut_ptr().cast(),
        )
    };
    assert!(n > 0, "LZFSE refused an input of {} bytes", src.len());
    dst.truncate(n);
    dst
}

/// libcompression's buffer encoder's output for `src`.
pub fn encode(src: &[u8]) -> Vec<u8> {
    run(lzfse_encode_buffer, src, 0)
}

/// LZVN's encoding of `src`, if its encoder fits it into `capacity` bytes.
/// It gives up short of the end of its buffer, so this can be `None` for an
/// output of at most `capacity` bytes.
pub fn encode_lzvn(src: &[u8], capacity: usize) -> Option<Vec<u8>> {
    let mut dst = vec![0u8; capacity];
    let mut scratch = vec![0u8; unsafe { lzvn_encode_scratch_size() } + 1];
    let n = unsafe {
        lzvn_encode_buffer(
            dst.as_mut_ptr(),
            dst.len(),
            src.as_ptr(),
            src.len(),
            scratch.as_mut_ptr().cast(),
        )
    };
    (n > 0).then(|| {
        dst.truncate(n);
        dst
    })
}

/// LZFSE's encoding of `src`, if the buffer encoder fits it into `capacity`
/// bytes: it gives up where its output would pass its buffer, which can be
/// short of the end (a block that won't fit), so this can be `None` for an
/// output of at most `capacity` bytes.
pub fn encode_within(src: &[u8], capacity: usize) -> Option<Vec<u8>> {
    let mut dst = vec![0u8; capacity];
    let mut scratch = vec![0u8; unsafe { lzfse_encode_scratch_size() } + 1];
    let n = unsafe {
        lzfse_encode_buffer(
            dst.as_mut_ptr(),
            dst.len(),
            src.as_ptr(),
            src.len(),
            scratch.as_mut_ptr().cast(),
        )
    };
    (n > 0).then(|| {
        dst.truncate(n);
        dst
    })
}

/// libcompression's streaming encoder's output for `src` given in one piece.
pub fn encode_stream(src: &[u8]) -> Vec<u8> {
    // The streaming encoder has more room than a raw block takes: a row of
    // 352 bytes is stored in 361 as LZVN, which gives up short of the end of
    // its buffer, and 8,064 bytes in 8,096 as LZFSE.
    run(lzfse_encode_stream_buffer, src, 4096)
}
