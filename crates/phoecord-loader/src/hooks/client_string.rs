//! Read or replace a client-owned `String` (gateway frames and picture URLs).
//! The Windows encoder hook is not needed to use these on Linux.

use super::abi::Memory;

/// The longest frame read; Discord's limit for a client frame is 4096 bytes, so anything past
/// this is a wrong reading.
pub const MAX_FRAME: usize = 64 * 1024;

/// The frame `String` at `out`: (capacity, pointer, text), or `None` when it does not look like
/// one.
pub fn read_frame(mem: &dyn Memory, out: usize) -> Option<(usize, usize, Vec<u8>)> {
    let (cap, ptr, len) = (mem.word(out)?, mem.word(out + 8)?, mem.word(out + 16)?);
    if ptr == 0 || len == 0 || len > cap || len > MAX_FRAME {
        return None;
    }
    let mut text = vec![0u8; len];
    mem.read(ptr, &mut text).then_some((cap, ptr, text))
}

/// Points the `String` record at `out` at a copy of `new` in the client's allocator and frees the
/// old buffer (`old_cap`, `old_ptr`) the same way. `false` when the allocator refused; the record
/// is then unchanged. Shared with the `send_text` hook.
///
/// # Safety
/// `alloc` / `dealloc` must be the client's `__rust_alloc(size, align)` and
/// `__rust_dealloc(ptr, size, align)` (scalar arguments: the same registers in the Rust and C ABIs
/// on Win64 and System V x86-64); `out` must be a live `String` record holding `old_cap` / `old_ptr`, owned by
/// the client code the hook runs in; `new` must not be empty.
pub unsafe fn put_string(
    alloc: usize,
    dealloc: usize,
    out: usize,
    old_cap: usize,
    old_ptr: usize,
    new: &[u8],
) -> bool {
    // SAFETY: see the contract above. The new buffer is filled before the `String` points at it;
    // the old one is freed with its capacity and alignment 1 once nothing refers to it.
    unsafe {
        let alloc: unsafe extern "C" fn(usize, usize) -> *mut u8 = std::mem::transmute(alloc);
        let dealloc: unsafe extern "C" fn(*mut u8, usize, usize) = std::mem::transmute(dealloc);
        let p = alloc(new.len(), 1);
        if p.is_null() {
            return false;
        }
        std::ptr::copy_nonoverlapping(new.as_ptr(), p, new.len());
        let w = |i: usize| (out + 8 * i) as *mut usize;
        w(0).write(new.len());
        w(1).write(p as usize);
        w(2).write(new.len());
        if old_cap > 0 {
            dealloc(old_ptr as *mut u8, old_cap, 1);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake(Vec<(usize, Vec<u8>)>);
    impl Memory for Fake {
        fn read(&self, addr: usize, buf: &mut [u8]) -> bool {
            self.0.iter().any(|(base, bytes)| {
                let Some(off) = addr.checked_sub(*base) else {
                    return false;
                };
                match bytes.get(off..off + buf.len()) {
                    Some(src) => {
                        buf.copy_from_slice(src);
                        true
                    }
                    None => false,
                }
            })
        }
    }

    fn string(cap: usize, ptr: usize, len: usize) -> Vec<u8> {
        [cap, ptr, len]
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect()
    }

    #[test]
    fn reads_the_frame_string() {
        let text = br#"{"op":3,"d":{}}"#.to_vec();
        let mem = Fake(vec![
            (0x100, string(32, 0x900, text.len())),
            (0x900, text.clone()),
        ]);
        assert_eq!(read_frame(&mem, 0x100), Some((32, 0x900, text)));
    }

    #[test]
    fn a_wrong_string_is_none() {
        let mem = Fake(vec![(0x100, string(4, 0x900, 15)), (0x900, vec![b'x'; 15])]);
        assert_eq!(read_frame(&mem, 0x100), None, "length over capacity");
        let mem = Fake(vec![(0x100, string(15, 0, 15))]);
        assert_eq!(read_frame(&mem, 0x100), None, "null pointer");
    }
}
