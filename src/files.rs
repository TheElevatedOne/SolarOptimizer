//! `[Fixes] FileReading`: reads the game's files with less work.
//!
//! The game's files are encrypted and compressed, and while an area of the world loads, hundreds of megabytes of them
//! are decrypted, compared with their checksums and unpacked. The engine decrypts with tables, one byte after the
//! other, adds the checksums up with tables too, and unpacks with an old zlib: on four cores a fifth of all processor
//! time while an area loads. Processors have had instructions for this kind of encryption and for checksums since
//! about 2010, and libdeflate unpacks twice as fast as this zlib. The results are the same.
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
};

use aes::{
    Aes256Dec, Block,
    cipher::{BlockCipherDecrypt, KeyInit},
};
use libdeflater::Decompressor;

use crate::{log, ue};

/// FAES::DecryptData for a key object, which only goes on to the function behind it that does the work.
#[rustfmt::skip]
const DECRYPT: &[Option<u8>] = &[
    Some(0x41), Some(0xB9), Some(0x20), Some(0), Some(0), Some(0),               // mov r9d, 32
    Some(0xE9), Some(0x05), Some(0), Some(0), Some(0),                           // jmp the function below
    Some(0xCC), Some(0xCC), Some(0xCC), Some(0xCC), Some(0xCC),
    Some(0x48), Some(0x89), Some(0x5C), Some(0x24), Some(0x10),                  // mov [rsp + 0x10], rbx
    Some(0x55), Some(0x56), Some(0x57),                                          // push rbp, rsi, rdi
    Some(0x48), Some(0x81), Some(0xEC), Some(0x20), Some(0x01), Some(0), Some(0), // sub rsp, 0x120
    Some(0x48), Some(0x8B), Some(0x05), None, None, None, None,                  // mov rax, [cookie]
    Some(0x48), Some(0x33), Some(0xC4),                                          // xor rax, rsp
    Some(0x48), Some(0x89), Some(0x84), Some(0x24), Some(0x10), Some(0x01), Some(0), Some(0), // mov [rsp + 0x110], rax
    Some(0x49), Some(0x8B), Some(0xD8),                                          // mov rbx, r8        the key
    Some(0x8B), Some(0xFA),                                                      // mov edi, edx       how many bytes
    Some(0x48), Some(0x8B), Some(0xF1),                                          // mov rsi, rcx       the data
    Some(0x33), Some(0xD2),                                                      // xor edx, edx
    Some(0x41), Some(0xB8), Some(0xF0), Some(0), Some(0), Some(0),               // mov r8d, 240       60 round keys
    Some(0x48), Some(0x8D), Some(0x4C), Some(0x24), Some(0x20),                  // lea rcx, [rsp + 0x20]
    Some(0xE8), None, None, None, None,                                          // call memset
    Some(0x41), Some(0xB8), Some(0x00), Some(0x01), Some(0), Some(0),            // mov r8d, 256       bits of the key
    Some(0x48), Some(0x8D), Some(0x4C), Some(0x24), Some(0x20),                  // lea rcx, [rsp + 0x20]
    Some(0x48), Some(0x8B), Some(0xD3),                                          // mov rdx, rbx
    Some(0xE8), None, None, None, None,                                          // call rijndaelSetupDecrypt
];
/// Where the function that does the work begins.
const DECRYPT_WORK_AT: usize = 16;

/// The part of FCompression::UncompressMemory for zlib.
#[rustfmt::skip]
const UNCOMPRESS: &[Option<u8>] = &[
    Some(0x44), Some(0x8D), Some(0x4F), Some(0x58),                              // lea r9d, [rdi + 0x58]  sizeof(z_stream)
    Some(0x89), Some(0x6C), Some(0x24), Some(0x48),                              // mov [rsp + 0x48], ebp  avail_out
    Some(0xE8), None, None, None, None,                                          // call inflateInit2_
    Some(0x85), Some(0xC0),                                                      // test eax, eax
    Some(0x0F), Some(0x85), None, None, None, None,                              // jne failed
    Some(0x8D), Some(0x57), Some(0x04),                                          // lea edx, [rdi + 4]     Z_FINISH
    Some(0x48), Some(0x8D), Some(0x4C), Some(0x24), Some(0x30),                  // lea rcx, [rsp + 0x30]  the z_stream
    Some(0xE8), None, None, None, None,                                          // call inflate
    Some(0x48), Some(0x8D), Some(0x4C), Some(0x24), Some(0x30),                  // lea rcx, [rsp + 0x30]
    Some(0x8B), Some(0xD8),                                                      // mov ebx, eax
    Some(0x83), Some(0xF8), Some(0x01),                                          // cmp eax, 1             Z_STREAM_END
    Some(0x75), None,                                                            // jne other
    Some(0x8B), Some(0x74), Some(0x24), Some(0x4C),                              // mov esi, [rsp + 0x4C]  total_out
    Some(0xE8), None, None, None, None,                                          // call inflateEnd
];
const INFLATE_AT: usize = 29;

/// FPakPrecacher::DoSignatureCheck where it adds up the checksum of a chunk to compare it with the one in the .sig file.
#[rustfmt::skip]
const CHECK: &[Option<u8>] = &[
    Some(0x45), Some(0x33), Some(0xC0),                                          // xor r8d, r8d
    Some(0x41), Some(0x8B), Some(0xD6),                                          // mov edx, r14d
    Some(0x49), Some(0x8B), Some(0xCC),                                          // mov rcx, r12
    Some(0xE8), None, None, None, None,                                          // call FCrc::MemCrc32
    Some(0x48), Some(0x8B), Some(0xCE),                                          // mov rcx, rsi
    Some(0x44), Some(0x8B), Some(0xE0),                                          // mov r12d, eax
    Some(0x83), Some(0xE1), Some(0x0F),                                          // and ecx, 15
    Some(0x44), Some(0x8B), Some(0xAC), Some(0x8C), None, None, None, None,      // mov r13d, [rsp + rcx * 4 + ...]
    Some(0x41), Some(0x3B), Some(0xC5),                                          // cmp eax, r13d
];
const CHECKSUM_AT: usize = 9;

/// The beginning of zlib's z_stream.
#[repr(C)]
struct Stream {
    next_in: *const u8,
    avail_in: u32,
    total_in: u32,
    next_out: *mut u8,
    avail_out: u32,
    total_out: u32,
}

const STREAM_END: i32 = 1;

type Decrypt = unsafe extern "system" fn(*mut u8, u32, *const [u8; 32]);
type Inflate = unsafe extern "system" fn(*mut Stream, i32) -> i32;
type Checksum = unsafe extern "system" fn(*const u8, i32, u32) -> u32;

static ENABLED: AtomicBool = AtomicBool::new(true);
static ENGINE_DECRYPT: AtomicUsize = AtomicUsize::new(0);
static ENGINE_INFLATE: AtomicUsize = AtomicUsize::new(0);
static ENGINE_CHECKSUM: AtomicUsize = AtomicUsize::new(0);
/// Decompressors nobody is using, so that not every block needs a new one.
static SPARE: Mutex<Vec<Decompressor>> = Mutex::new(Vec::new());
static DECRYPTED: AtomicU64 = AtomicU64::new(0);
static UNPACKED: AtomicU64 = AtomicU64::new(0);
static LEFT_TO_ZLIB: AtomicU64 = AtomicU64::new(0);

unsafe extern "system" fn decrypt(data: *mut u8, bytes: u32, key: *const [u8; 32]) {
    DECRYPTED.fetch_add(bytes as u64, Ordering::Relaxed);
    // SAFETY: the engine's own arguments: whole blocks of 16 bytes, and a key of 256 bits.
    unsafe {
        if !ENABLED.load(Ordering::Relaxed) {
            return std::mem::transmute::<usize, Decrypt>(ENGINE_DECRYPT.load(Ordering::Relaxed))(data, bytes, key);
        }
        let blocks = std::slice::from_raw_parts_mut(data as *mut Block, bytes.div_ceil(16) as usize);
        Aes256Dec::new(&(*key).into()).decrypt_blocks(blocks);
    }
}

fn spare() -> std::sync::MutexGuard<'static, Vec<Decompressor>> {
    SPARE.lock().unwrap_or_else(|e| e.into_inner())
}

/// zlib's inflate, where the engine unpacks a whole block with one call.
unsafe extern "system" fn inflate(stream: *mut Stream, flush: i32) -> i32 {
    // SAFETY: the engine has just filled the stream in, with the buffers for all of the input and output.
    unsafe {
        if ENABLED.load(Ordering::Relaxed) {
            let s = &mut *stream;
            let packed = std::slice::from_raw_parts(s.next_in, s.avail_in as usize);
            let unpacked = std::slice::from_raw_parts_mut(s.next_out, s.avail_out as usize);
            let mut decompressor = { spare().pop() }.unwrap_or_default();
            let result = decompressor.zlib_decompress(packed, unpacked);
            spare().push(decompressor);
            if let Ok(size) = result {
                // The checksum at the end of the block was right.
                UNPACKED.fetch_add(size as u64, Ordering::Relaxed);
                s.total_out = size as u32;
                return STREAM_END;
            }
            // Whatever it is, zlib has the last word. It begins again from the start.
            LEFT_TO_ZLIB.fetch_add(1, Ordering::Relaxed);
        }
        std::mem::transmute::<usize, Inflate>(ENGINE_INFLATE.load(Ordering::Relaxed))(stream, flush)
    }
}

unsafe extern "system" fn checksum(data: *const u8, bytes: i32, before: u32) -> u32 {
    // SAFETY: the engine's own arguments. `before` is always 0.
    unsafe {
        if before != 0 || !ENABLED.load(Ordering::Relaxed) {
            return std::mem::transmute::<usize, Checksum>(ENGINE_CHECKSUM.load(Ordering::Relaxed))(data, bytes, before);
        }
        libdeflater::crc32(std::slice::from_raw_parts(data, bytes.max(0) as usize))
    }
}

fn replace_decryption() -> Result<(), String> {
    if !std::arch::is_x86_feature_detected!("aes") {
        return Err("decryption: this processor has no instructions for it".into());
    }
    let at = ue::find_code(DECRYPT).ok_or("decryption: the function isn't in the exe")?;
    ENGINE_DECRYPT.store(at + DECRYPT_WORK_AT, Ordering::Relaxed);
    ue::redirect(at, decrypt as *const () as usize).then_some(()).ok_or("decryption: couldn't write to the exe's code".into())
}

fn replace_call(what: &str, code: &[Option<u8>], call: usize, engine: &AtomicUsize, hook: usize) -> Result<(), String> {
    let call = ue::find_code(code).ok_or_else(|| format!("{what}: the call isn't in the exe"))? + call;
    engine.store(ue::operand(call + 1), Ordering::Relaxed);
    ue::redirect_call(call, hook).then_some(()).ok_or_else(|| format!("{what}: couldn't write to the exe's code"))
}

/// Before the game has started: nothing may be reading files. Each part works without the others.
pub fn install() {
    let parts = [
        replace_decryption(),
        replace_call("checksums", CHECK, CHECKSUM_AT, &ENGINE_CHECKSUM, checksum as *const () as usize),
        replace_call("unpacking", UNCOMPRESS, INFLATE_AT, &ENGINE_INFLATE, inflate as *const () as usize),
    ];
    let left: Vec<String> = parts.into_iter().filter_map(Result::err).collect();
    if left.is_empty() {
        log!("file reading: decryption, checksums and unpacking replaced");
    } else {
        log!("file reading: partly left as it is: {}", left.join("; "));
    }
}

/// Only `[Bench] Compare` switches it while the game runs.
pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}

/// For the log: bytes decrypted, bytes unpacked here, and blocks left to zlib.
pub fn counts() -> (u64, u64, u64) {
    (DECRYPTED.load(Ordering::Relaxed), UNPACKED.load(Ordering::Relaxed), LEFT_TO_ZLIB.load(Ordering::Relaxed))
}
