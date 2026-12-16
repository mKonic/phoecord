//! The inline detour itself on macOS arm64 (P.89), under `crate::hook`'s engine as `retour` is on
//! Windows and `linux::detour` on Linux.
//!
//! The target's first [`PATCH`] bytes become `ldr x16, #8; br x16; .quad detour`; the four
//! instructions they covered run again from a trampoline ([`super::relocate`]) in a page of its
//! own. Absolute jumps both ways, so the trampoline can be anywhere: no ±128 MB island is needed.
//!
//! Writing the target: `__TEXT` is mapped read-execute with a read-execute maximum, so the page is
//! asked for with `VM_PROT_COPY`, which gives this task a private, writable copy of it, then made
//! read-execute again and the instruction cache invalidated. That works in the re-signed copy
//! `phoecord launch` runs, which has no hardened runtime; under the hardened runtime the kernel
//! would kill the process on the first fetch from the changed page, and dyld would not have
//! inserted the loader in the first place.

use super::{mach, memory::ProcessMemory, relocate};
use std::{
    ffi::c_void,
    sync::atomic::{AtomicBool, Ordering},
};

pub use relocate::PATCH;

#[derive(Debug)]
pub enum DetourError {
    /// Preparing the detour failed; nothing was changed.
    Setup(String),
    /// Writing the patch failed (with the other threads held, so a fixed text).
    Patch(&'static str),
}

fn setup(why: impl Into<String>) -> DetourError {
    DetourError::Setup(why.into())
}

fn page_size() -> usize {
    // SAFETY: `sysconf` reads a constant of the system; no pointers involved.
    let n = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    usize::try_from(n)
        .ok()
        .filter(|n| n.is_power_of_two())
        .unwrap_or(0x4000)
}

/// Code in a page of its own: written while read-write, then made read-execute. Never unmapped,
/// since a thread may still be running it.
pub fn place_code(code: &[u8]) -> Result<usize, DetourError> {
    let page = page_size();
    let len = code.len().div_ceil(page) * page;
    // SAFETY: an anonymous private mapping the kernel places; nothing else refers to it.
    let at = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        )
    };
    if at == libc::MAP_FAILED {
        return Err(setup("cannot map a page for the trampoline"));
    }
    // SAFETY: `at` is a fresh read-write mapping of `len >= code.len()` bytes; it is made
    // read-execute before its address is handed out.
    unsafe {
        std::ptr::copy_nonoverlapping(code.as_ptr(), at.cast::<u8>(), code.len());
        if libc::mprotect(at, len, libc::PROT_READ | libc::PROT_EXEC) != 0 {
            libc::munmap(at, len);
            return Err(setup("cannot make the trampoline executable"));
        }
        mach::sys_icache_invalidate(at, code.len());
    }
    Ok(at as usize)
}

/// [`place_code`] at a page within `adrp`'s reach (±4 GiB) of `near`: the kernel is asked for
/// pages from `from` (the end of the image that holds `near`) upwards, in 64 MiB steps, and a
/// mapping out of reach is given back.
pub fn place_code_near(near: usize, from: usize, code: &[u8]) -> Result<usize, DetourError> {
    const STEP: usize = 64 << 20;
    const REACH: usize = (4 << 30) - (1 << 20);
    let page = page_size();
    let len = code.len().div_ceil(page) * page;
    let first = from.div_ceil(page) * page;
    for i in 0..48 {
        let hint = first + i * STEP;
        // SAFETY: an anonymous private mapping; `hint` is only a hint (no MAP_FIXED), so nothing
        // mapped is replaced.
        let at = unsafe {
            libc::mmap(
                hint as *mut c_void,
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            )
        };
        if at == libc::MAP_FAILED {
            continue;
        }
        let addr = at as usize;
        if addr.abs_diff(near) >= REACH || addr + len > near + REACH {
            // SAFETY: the mapping just made, never handed out.
            unsafe { libc::munmap(at, len) };
            continue;
        }
        // SAFETY: `at` is a fresh read-write mapping of `len >= code.len()` bytes; it is made
        // read-execute before its address is handed out.
        unsafe {
            std::ptr::copy_nonoverlapping(code.as_ptr(), at.cast::<u8>(), code.len());
            if libc::mprotect(at, len, libc::PROT_READ | libc::PROT_EXEC) != 0 {
                libc::munmap(at, len);
                return Err(setup("cannot make the stub executable"));
            }
            mach::sys_icache_invalidate(at, code.len());
        }
        return Ok(addr);
    }
    Err(setup("no free page within reach of the call"))
}

/// One prepared detour of a function in this process.
pub struct RawDetour {
    target: usize,
    trampoline: usize,
    patch: [u8; PATCH],
    original: [u8; PATCH],
    enabled: AtomicBool,
}

impl RawDetour {
    /// Prepares a detour from `target` to `detour`; nothing is patched until [`enable`].
    ///
    /// # Safety
    /// `target` must be the entry of an arm64 function of this process with at least [`PATCH`]
    /// bytes of its own; `detour` a function with the same signature and ABI.
    ///
    /// [`enable`]: RawDetour::enable
    pub unsafe fn new(target: *const (), detour: *const ()) -> Result<RawDetour, DetourError> {
        let target = target as usize;
        if !target.is_multiple_of(4) {
            return Err(setup(format!("{target:#x} is not an instruction address")));
        }
        let mut original = [0u8; PATCH];
        if !ProcessMemory.read(target, &mut original) {
            return Err(setup(format!("cannot read {target:#x}")));
        }
        let tramp = relocate::trampoline(&original, target)
            .map_err(|e| setup(format!("{target:#x}: {e}")))?;
        let trampoline = place_code(&tramp)?;
        Ok(RawDetour {
            target,
            trampoline,
            patch: phoecord_sigs::arm64::absolute_jump(detour as usize),
            original,
            enabled: AtomicBool::new(false),
        })
    }

    /// Entry of the relocated original function.
    pub fn trampoline(&self) -> &() {
        // SAFETY: the trampoline's page is never unmapped; `()` is zero-sized, so the reference
        // reads nothing.
        unsafe { &*(self.trampoline as *const ()) }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }

    /// Jumps the target to the detour.
    ///
    /// # Safety
    /// Every other thread must be held and none may execute inside the patch site.
    pub unsafe fn enable(&self) -> Result<(), DetourError> {
        if self.is_enabled() {
            return Ok(());
        }
        // SAFETY: forwarded from the caller's contract.
        unsafe { write_code(self.target, &self.patch)? };
        self.enabled.store(true, Ordering::Release);
        Ok(())
    }

    /// Puts the target's own first bytes back.
    ///
    /// # Safety
    /// As [`RawDetour::enable`].
    pub unsafe fn disable(&self) -> Result<(), DetourError> {
        if !self.is_enabled() {
            return Ok(());
        }
        // SAFETY: forwarded from the caller's contract.
        unsafe { write_code(self.target, &self.original)? };
        self.enabled.store(false, Ordering::Release);
        Ok(())
    }
}

/// Writes `bytes` over read-only data at `at` (a static the client's loader mapped read-only):
/// its pages made a writable private copy, written, and made read-only again. Allocates nothing.
///
/// # Safety
/// No other thread may read the bytes meanwhile (the constructor, before the client's `main`, is
/// single-threaded), and `at` must be inside data the client does not write itself.
pub unsafe fn write_data(at: usize, bytes: &[u8]) -> Result<(), DetourError> {
    let page = page_size();
    let first = at & !(page - 1);
    let len = (at + bytes.len()).div_ceil(page) * page - first;
    let task = mach::task();
    // SAFETY: pages of this process's own image; the caller keeps every other thread out.
    let kr = unsafe {
        mach::mach_vm_protect(
            task,
            first as u64,
            len as u64,
            0,
            mach::VM_PROT_READ | mach::VM_PROT_WRITE | mach::VM_PROT_COPY,
        )
    };
    if kr != mach::KERN_SUCCESS {
        return Err(DetourError::Patch("cannot make the data writable"));
    }
    // SAFETY: the range is writable now and lies inside the pages made so. The copy is one asm
    // loop with no call in it: until the pages are executable again, any code on them cannot run,
    // and a debug build's `copy_nonoverlapping` calls its precondition check, which may lie on
    // them (it did in the loader's own tests, next to a detoured stand-in).
    if !bytes.is_empty() {
        unsafe {
            std::arch::asm!(
                "2:",
                "ldrb {t:w}, [{src}], #1",
                "strb {t:w}, [{dst}], #1",
                "subs {n}, {n}, #1",
                "b.ne 2b",
                src = inout(reg) bytes.as_ptr() => _,
                dst = inout(reg) at => _,
                n = inout(reg) bytes.len() => _,
                t = out(reg) _,
                options(nostack),
            );
        }
    }
    // SAFETY: the same pages, back to read-only.
    let kr =
        unsafe { mach::mach_vm_protect(task, first as u64, len as u64, 0, mach::VM_PROT_READ) };
    if kr != mach::KERN_SUCCESS {
        return Err(DetourError::Patch("cannot make the data read-only again"));
    }
    Ok(())
}

/// Writes `bytes` over code at `at`: its pages made a writable private copy, written, made
/// read-execute again, and the instruction cache invalidated. Allocates nothing.
///
/// # Safety
/// No other thread may execute the pages touched meanwhile (they are not executable while
/// written).
pub unsafe fn write_code(at: usize, bytes: &[u8]) -> Result<(), DetourError> {
    let page = page_size();
    let first = at & !(page - 1);
    let len = (at + bytes.len()).div_ceil(page) * page - first;
    let task = mach::task();
    // SAFETY: pages of this process's own code; the caller keeps every other thread out of them.
    let kr = unsafe {
        mach::mach_vm_protect(
            task,
            first as u64,
            len as u64,
            0,
            mach::VM_PROT_READ | mach::VM_PROT_WRITE | mach::VM_PROT_COPY,
        )
    };
    if kr != mach::KERN_SUCCESS {
        return Err(DetourError::Patch("cannot make the target writable"));
    }
    // SAFETY: the range is writable now and lies inside the pages made so. The copy is one asm
    // loop with no call in it: until the pages are executable again, any code on them cannot run,
    // and a debug build's `copy_nonoverlapping` calls its precondition check, which may lie on
    // them (it did in the loader's own tests, next to a detoured stand-in).
    if !bytes.is_empty() {
        unsafe {
            std::arch::asm!(
                "2:",
                "ldrb {t:w}, [{src}], #1",
                "strb {t:w}, [{dst}], #1",
                "subs {n}, {n}, #1",
                "b.ne 2b",
                src = inout(reg) bytes.as_ptr() => _,
                dst = inout(reg) at => _,
                n = inout(reg) bytes.len() => _,
                t = out(reg) _,
                options(nostack),
            );
        }
    }
    // SAFETY: the same pages, back to read-execute.
    let kr = unsafe {
        mach::mach_vm_protect(
            task,
            first as u64,
            len as u64,
            0,
            mach::VM_PROT_READ | mach::VM_PROT_EXECUTE,
        )
    };
    // SAFETY: the bytes just written.
    unsafe { mach::sys_icache_invalidate(at as *mut c_void, bytes.len()) };
    if kr != mach::KERN_SUCCESS {
        return Err(DetourError::Patch(
            "cannot make the target executable again",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::hook::HookSet;
    use std::sync::OnceLock;

    /// Long enough for the patch, and not inlined into the test.
    #[inline(never)]
    extern "C" fn mix(a: u64, b: u64) -> u64 {
        let mut x = a.wrapping_mul(31) ^ b;
        for i in 0..std::hint::black_box(3) {
            x = x.rotate_left(7).wrapping_add(i);
        }
        x
    }

    static ORIGINAL: OnceLock<usize> = OnceLock::new();

    extern "C" fn detour(a: u64, b: u64) -> u64 {
        // SAFETY: the trampoline of `mix`, with its signature.
        let original: extern "C" fn(u64, u64) -> u64 =
            unsafe { std::mem::transmute(*ORIGINAL.get().unwrap()) };
        original(a, b) + 1
    }

    #[test]
    fn a_hooked_function_runs_the_detour_and_its_original() {
        let call = std::hint::black_box(mix as extern "C" fn(u64, u64) -> u64);
        let plain = call(5, 9);
        let mut set = HookSet::new();
        // SAFETY: `mix` and `detour` share their signature; `mix` is longer than the patch.
        let hook = unsafe { set.add(mix as *const (), detour as *const ()) }.unwrap();
        ORIGINAL.set(hook.original() as usize).unwrap();
        set.install_all().unwrap();
        assert_eq!(call(5, 9), plain + 1);
        set.uninstall_all().unwrap();
        assert_eq!(call(5, 9), plain);
    }

    #[test]
    fn code_placed_near_stays_within_adrp_reach() {
        let near = code_placed_near_stays_within_adrp_reach as *const () as usize;
        let at = super::place_code_near(near, near, &[0x1F, 0x20, 0x03, 0xD5]).unwrap();
        assert_eq!(at % 0x1000, 0);
        assert!(phoecord_sigs::arm64::adrp(near, at, 16).is_some());
    }
}
