//! The menus of a build whose builders inline `Vec<MenuItem>::push` (Stable 2.0.101652, task
//! 2.4.34): there is no append helper to detour, so PhoeCord's records go into the finished
//! `Vec<MenuItem>` instead, right after the menu's anchor record:
//! - the message menu: after its build call returns (the patched `call` lands in
//!   [`build_entry_after`], which runs the builder and then [`on_built`] on its return slot);
//! - the user and channel menus: at the entry of the pass each builder hands its finished Vec to
//!   (`user_menu_rows`, `channel_menu_rows`; a detour, [`rows_entry_0`]/[`rows_entry_1`]), before
//!   the pass copies it into the Vec the menu is drawn from.
//!
//! A record is appended as the builder's own inlined push does it ([`grow_push`]): the client's
//! `RawVec<MenuItem>::grow_one` when the Vec is full (so the buffer stays the client's, from its
//! allocator), a copy into the next slot, the length counted. The appended records are then moved
//! right after the anchor ([`move_after`]), as Rust moves values: their bytes are copied, nothing
//! is dropped.
// macOS has no grow-mode entries yet (`prepare` refuses its targets there).
#![cfg_attr(target_os = "macos", allow(dead_code))]

use super::{Menu, STATE, State};
use crate::hooks::ProcessMemory;
#[cfg(windows)]
use crate::hooks::abi::Memory;
use crate::ui::context_menu::ITEM_MAX;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The client's `RawVec<MenuItem>::grow_one(vec)`, set once by `prepare`.
pub(super) static GROW: AtomicUsize = AtomicUsize::new(0);
/// The record size it grows by (the build's `MenuItem`, checked by `phoecord-sigs`).
pub(super) static GROW_SIZE: AtomicUsize = AtomicUsize::new(0);
/// The originals of the two rows pass detours.
pub(super) static ROWS_ORIGINAL_0: AtomicUsize = AtomicUsize::new(0);
pub(super) static ROWS_ORIGINAL_1: AtomicUsize = AtomicUsize::new(0);
/// How many rows passes can be detoured (the user menu's and the channel menu's).
pub const MAX_PASSES: usize = 2;

/// Where a grow-mode menu's PhoeCord records go: after the anchor record, told by its element id
/// (the first of `ids` the Vec holds) or by its click handler's vtable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    Ids(&'static [&'static str]),
    Vtable(usize),
}

/// The index of the anchor among `records` (each `shape.size` bytes, read in turn by `read`).
pub fn anchor_index(
    shape: &crate::ui::context_menu::RecordShape,
    len: usize,
    anchor: Anchor,
    mut read: impl FnMut(usize, &mut [u8]) -> bool,
) -> Option<usize> {
    let mut record = [0u8; ITEM_MAX];
    let record = &mut record[..shape.size];
    let mut by_id: Option<(usize, usize)> = None;
    for i in 0..len.min(super::SCAN_MAX) {
        if !read(i, record) {
            return None;
        }
        match anchor {
            Anchor::Vtable(vtable) => {
                let (_, at) = shape.handler?;
                let word = u64::from_le_bytes(record[at..at + 8].try_into().ok()?);
                if word as usize == vtable {
                    return Some(i);
                }
            }
            Anchor::Ids(ids) => {
                // The earliest id in `ids` wins, wherever it is in the menu.
                if let Some(rank) = shape
                    .id_of(record)
                    .and_then(|id| ids.iter().position(|x| *x == id))
                    && by_id.is_none_or(|(best, _)| rank < best)
                {
                    by_id = Some((rank, i));
                }
            }
        }
    }
    by_id.map(|(_, i)| i)
}

/// Appends the record at `item` (`size` bytes) to the `Vec` header at `vec` (capacity, pointer,
/// length) as the builder's inlined push does: `grow(vec)` first when it is full.
///
/// # Safety
/// `vec` must be a live `Vec` header whose buffer holds `size`-byte records, `grow` its
/// `RawVec::grow_one` (room for at least one more record after it returns), and `item` readable
/// for `size` bytes, outside the Vec's buffer.
pub unsafe fn push_with(
    vec: usize,
    item: *const u8,
    size: usize,
    grow: unsafe extern "C" fn(usize),
) {
    let header = vec as *mut usize;
    // SAFETY: forwarded from the caller's contract; the buffer is read after the grow, which may
    // move it.
    unsafe {
        let len = *header.add(2);
        if len == *header {
            grow(vec);
        }
        let end = (*header.add(1) + len * size) as *mut u8;
        std::ptr::copy_nonoverlapping(item, end, size);
        *header.add(2) = len + 1;
    }
}

/// Moves the last `n` records of the `Vec` header at `vec` (`size` bytes each) to right after the
/// record at `anchor`, the records between moving back by `n`.
///
/// # Safety
/// `vec` must be a live `Vec` header whose buffer holds `size`-byte records, with `anchor + 1 + n`
/// at most its length.
pub unsafe fn move_after(vec: usize, anchor: usize, n: usize, size: usize) {
    let header = vec as *const usize;
    // SAFETY: forwarded from the caller's contract: `len * size` bytes of the buffer are the
    // records, all of them initialised.
    unsafe {
        let (ptr, len) = (*header.add(1), *header.add(2));
        let from = (anchor + 1) * size;
        let bytes = std::slice::from_raw_parts_mut(ptr as *mut u8, len * size);
        bytes[from..].rotate_right(n * size);
    }
}

/// The append function grow-mode menus get as their `append`: [`push_with`] through the client's
/// grow, `(vec, item)` as a push helper is called.
pub(super) extern "C" fn grow_push(vec: usize, item: *const u8) {
    let (grow, size) = (
        GROW.load(Ordering::Acquire),
        GROW_SIZE.load(Ordering::Acquire),
    );
    if grow == 0 || size == 0 || size > ITEM_MAX {
        return;
    }
    // SAFETY: `grow` is the client's `RawVec<MenuItem>::grow_one` (`phoecord-sigs` checked it grows
    // records of `size` bytes, the size the builders copy); `vec` is the finished menu Vec the hook
    // was handed on the client's UI thread; `item` is one of PhoeCord's records of that size.
    unsafe {
        let grow: unsafe extern "C" fn(usize) = std::mem::transmute(grow);
        push_with(vec, item, size, grow);
    }
}

/// Puts PhoeCord's records for `menu` into the finished `Vec<MenuItem>` at `vec`, right after the
/// anchor: they are appended as copies of it (the same as at a push helper, [`super::append_from`])
/// and then moved there. Nothing when the Vec holds no anchor or PhoeCord's records already.
pub(super) fn insert_finished(state: &State, menu: &Menu, vec: usize) -> bool {
    let Some(grow) = &menu.grow else { return false };
    // The user menu's ids are the ones its builder was entered with (`on_user`): a pass another
    // builder hands a Vec with the same anchor gets no entries, which would act on a stale user.
    if menu.kind == phoecord_core::MenuKind::User
        && !super::USER_PENDING.swap(false, Ordering::Relaxed)
    {
        return false;
    }
    let mem = ProcessMemory;
    let (Some(ptr), Some(len)) = (mem.word(vec + 8), mem.word(vec + 0x10)) else {
        return false;
    };
    let size = menu.shape.size;
    let Some(anchor) = anchor_index(&menu.shape, len, grow.anchor, |i, buf| {
        mem.read(ptr + i * size, buf)
    }) else {
        return false;
    };
    super::append_from(state, menu, vec, Some(anchor));
    let after = mem.word(vec + 0x10).unwrap_or(len);
    let n = after.saturating_sub(len);
    if n > 0 && after > anchor + 1 {
        // SAFETY: `vec` is the finished menu Vec the hook was handed on the client's UI thread;
        // its last `n` records are the ones just appended, after the anchor at `anchor < len`.
        unsafe { move_after(vec, anchor, n, size) };
    }
    true
}

/// The rows pass `index` was entered with the finished `Vec<MenuItem>` at `vec`.
extern "C" fn on_rows(index: usize, vec: usize) {
    let Some(state) = STATE.get() else { return };
    state.breaker.guard(
        &state.log,
        || (),
        || {
            for menu in &state.menus {
                if menu.grow.as_ref().and_then(|g| g.pass) == Some(index)
                    && insert_finished(state, menu, vec)
                {
                    return;
                }
            }
        },
    );
}

/// The message menu's builder returned its `Vec<MenuItem>` in `out`.
extern "C" fn on_built(out: usize) {
    let Some(state) = STATE.get() else { return };
    state.breaker.guard(
        &state.log,
        || (),
        || {
            if let Some(menu) = state.menus.iter().find(|m| {
                m.kind == phoecord_core::MenuKind::Message
                    && m.grow.as_ref().is_some_and(|g| g.pass.is_none())
            }) {
                insert_finished(state, menu, out);
            }
        },
    );
}

/// The two rows pass detours: [`on_rows`] with the pass's index and the Vec (`rdx`), then the
/// pass with every register and the stack as they came. Alignment: four pushes and `0x28`.
#[cfg(windows)]
macro_rules! rows_slot {
    ($entry:ident, $original:ident, $index:literal) => {
        #[unsafe(naked)]
        pub(super) unsafe extern "C" fn $entry() {
            std::arch::naked_asm!(
                "push rcx",
                "push rdx",
                "push r8",
                "push r9",
                "sub rsp, 0x28",
                concat!("mov ecx, ", $index),
                "call {hook}",
                "add rsp, 0x28",
                "pop r9",
                "pop r8",
                "pop rdx",
                "pop rcx",
                "jmp qword ptr [rip + {original}]",
                hook = sym on_rows,
                original = sym $original,
            );
        }
    };
}
#[cfg(windows)]
rows_slot!(rows_entry_0, ROWS_ORIGINAL_0, "0");
#[cfg(windows)]
rows_slot!(rows_entry_1, ROWS_ORIGINAL_1, "1");

/// Linux (System V): the rows pass takes `(out, &Vec)`, so the Vec is in `rsi`, which
/// [`on_rows`] takes as it comes; `rdi`..`r9` and `xmm0`..`xmm7` are kept around the hook. Six
/// pushes and `0x88` keep the stack aligned.
#[cfg(target_os = "linux")]
macro_rules! rows_slot {
    ($entry:ident, $original:ident, $index:literal) => {
        #[unsafe(naked)]
        pub(super) unsafe extern "C" fn $entry() {
            std::arch::naked_asm!(
                "push rdi",
                "push rsi",
                "push rdx",
                "push rcx",
                "push r8",
                "push r9",
                "sub rsp, 0x88",
                "movdqu [rsp], xmm0",
                "movdqu [rsp + 0x10], xmm1",
                "movdqu [rsp + 0x20], xmm2",
                "movdqu [rsp + 0x30], xmm3",
                "movdqu [rsp + 0x40], xmm4",
                "movdqu [rsp + 0x50], xmm5",
                "movdqu [rsp + 0x60], xmm6",
                "movdqu [rsp + 0x70], xmm7",
                concat!("mov edi, ", $index),
                "call {hook}",
                "movdqu xmm0, [rsp]",
                "movdqu xmm1, [rsp + 0x10]",
                "movdqu xmm2, [rsp + 0x20]",
                "movdqu xmm3, [rsp + 0x30]",
                "movdqu xmm4, [rsp + 0x40]",
                "movdqu xmm5, [rsp + 0x50]",
                "movdqu xmm6, [rsp + 0x60]",
                "movdqu xmm7, [rsp + 0x70]",
                "add rsp, 0x88",
                "pop r9",
                "pop r8",
                "pop rcx",
                "pop rdx",
                "pop rsi",
                "pop rdi",
                "jmp qword ptr [rip + {original}]",
                hook = sym on_rows,
                original = sym $original,
            );
        }
    };
}
#[cfg(target_os = "linux")]
rows_slot!(rows_entry_0, ROWS_ORIGINAL_0, "0");
#[cfg(target_os = "linux")]
rows_slot!(rows_entry_1, ROWS_ORIGINAL_1, "1");

/// Grow mode has no arm64 entries yet: `prepare` refuses its targets on macOS.
#[cfg(target_os = "macos")]
pub(super) unsafe extern "C" fn rows_entry_0() {}
#[cfg(target_os = "macos")]
pub(super) unsafe extern "C" fn rows_entry_1() {}
#[cfg(target_os = "macos")]
pub(super) unsafe extern "C" fn build_entry_after() {}

/// The detour entry and original of rows pass `i`.
pub(super) fn rows_slot(i: usize) -> Option<(unsafe extern "C" fn(), &'static AtomicUsize)> {
    match i {
        0 => Some((rows_entry_0 as unsafe extern "C" fn(), &ROWS_ORIGINAL_0)),
        1 => Some((rows_entry_1 as unsafe extern "C" fn(), &ROWS_ORIGINAL_1)),
        _ => None,
    }
}

/// Where the patched message menu build call lands on a grow-mode build (through the stub): reads
/// the ids from the build context as [`super::build_entry`] does, then calls the builder itself
/// with the four argument registers and eight stack arguments as they came (2.0.101652's builder
/// takes three on the stack), then [`on_built`] with its return slot, and returns that slot as the
/// builder does. `rbx`, `rsi`, `rdi` and `r12` (callee-saved) keep the arguments across the calls.
/// Alignment: four pushes and `0x68`; the caller's stack arguments start at `[rsp + 0xb0]` (0x68,
/// four pushes, the return address and the caller's home area).
#[cfg(windows)]
#[unsafe(naked)]
pub(super) unsafe extern "C" fn build_entry_after() {
    std::arch::naked_asm!(
        "push rbx",
        "push rsi",
        "push rdi",
        "push r12",
        "sub rsp, 0x68",
        "mov rbx, rcx",
        "mov rsi, rdx",
        "mov rdi, r8",
        "mov r12, r9",
        "mov rcx, rdx",
        "mov rdx, r8",
        "call {ids}",
        "mov rax, [rsp + 0xb0]",
        "mov [rsp + 0x20], rax",
        "mov rax, [rsp + 0xb8]",
        "mov [rsp + 0x28], rax",
        "mov rax, [rsp + 0xc0]",
        "mov [rsp + 0x30], rax",
        "mov rax, [rsp + 0xc8]",
        "mov [rsp + 0x38], rax",
        "mov rax, [rsp + 0xd0]",
        "mov [rsp + 0x40], rax",
        "mov rax, [rsp + 0xd8]",
        "mov [rsp + 0x48], rax",
        "mov rax, [rsp + 0xe0]",
        "mov [rsp + 0x50], rax",
        "mov rax, [rsp + 0xe8]",
        "mov [rsp + 0x58], rax",
        "mov rcx, rbx",
        "mov rdx, rsi",
        "mov r8, rdi",
        "mov r9, r12",
        "call qword ptr [rip + {builder}]",
        "mov rcx, rbx",
        "call {hook}",
        "mov rax, rbx",
        "add rsp, 0x68",
        "pop r12",
        "pop rdi",
        "pop rsi",
        "pop rbx",
        "ret",
        ids = sym super::on_build,
        builder = sym super::BUILDER,
        hook = sym on_built,
    );
}

/// Linux (System V): where the patched message menu build call lands on a grow-mode build. The
/// builder takes its return slot in `rdi`, the context in `rsi` and the weak pair in `rdx` (and a
/// float in `xmm0`), so [`super::on_build`] reads the ids from `rsi` and `rdx` with every argument
/// register kept; then the builder runs with them as they came and eight stack words copied from
/// the caller's (2.0.101652's builder reads none, older ones one), then [`on_built`] with the
/// return slot, which goes back in `rax` as the builder does. `rbx` (callee-saved) keeps the slot.
/// Alignment: the save block sits on the entry's alignment (six pushes and `0x88`), the rest on
/// one push and `0x40`; the caller's stack words then start at `[rsp + 0x50]`.
#[cfg(target_os = "linux")]
#[unsafe(naked)]
pub(super) unsafe extern "C" fn build_entry_after() {
    std::arch::naked_asm!(
        "push rdi",
        "push rsi",
        "push rdx",
        "push rcx",
        "push r8",
        "push r9",
        "sub rsp, 0x88",
        "movdqu [rsp], xmm0",
        "movdqu [rsp + 0x10], xmm1",
        "movdqu [rsp + 0x20], xmm2",
        "movdqu [rsp + 0x30], xmm3",
        "movdqu [rsp + 0x40], xmm4",
        "movdqu [rsp + 0x50], xmm5",
        "movdqu [rsp + 0x60], xmm6",
        "movdqu [rsp + 0x70], xmm7",
        "mov rdi, rsi",
        "mov rsi, rdx",
        "call {ids}",
        "movdqu xmm0, [rsp]",
        "movdqu xmm1, [rsp + 0x10]",
        "movdqu xmm2, [rsp + 0x20]",
        "movdqu xmm3, [rsp + 0x30]",
        "movdqu xmm4, [rsp + 0x40]",
        "movdqu xmm5, [rsp + 0x50]",
        "movdqu xmm6, [rsp + 0x60]",
        "movdqu xmm7, [rsp + 0x70]",
        "add rsp, 0x88",
        "pop r9",
        "pop r8",
        "pop rcx",
        "pop rdx",
        "pop rsi",
        "pop rdi",
        "push rbx",
        "sub rsp, 0x40",
        "mov rbx, rdi",
        "mov rax, [rsp + 0x50]",
        "mov [rsp], rax",
        "mov rax, [rsp + 0x58]",
        "mov [rsp + 0x8], rax",
        "mov rax, [rsp + 0x60]",
        "mov [rsp + 0x10], rax",
        "mov rax, [rsp + 0x68]",
        "mov [rsp + 0x18], rax",
        "mov rax, [rsp + 0x70]",
        "mov [rsp + 0x20], rax",
        "mov rax, [rsp + 0x78]",
        "mov [rsp + 0x28], rax",
        "mov rax, [rsp + 0x80]",
        "mov [rsp + 0x30], rax",
        "mov rax, [rsp + 0x88]",
        "mov [rsp + 0x38], rax",
        "call qword ptr [rip + {builder}]",
        "mov rdi, rbx",
        "call {hook}",
        "mov rax, rbx",
        "add rsp, 0x40",
        "pop rbx",
        "ret",
        ids = sym super::on_build,
        builder = sym super::BUILDER,
        hook = sym on_built,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::context_menu::{RecordShape, inline_id};

    const SIZE: usize = 0x40;

    fn shape() -> RecordShape {
        RecordShape {
            size: SIZE,
            handler: Some((0x10, 0x18)),
            label_ptr: 0x20,
            label_len: 0x28,
            element_id: 0x30,
            ..RecordShape::ITEM
        }
    }

    fn record(id: Option<&str>, vtable: usize) -> [u8; SIZE] {
        let mut r = [0u8; SIZE];
        r[0x18..0x20].copy_from_slice(&(vtable as u64).to_le_bytes());
        if let Some(id) = id {
            r[0x30..0x40].copy_from_slice(&inline_id(id).unwrap());
        }
        r
    }

    /// A client `Vec` header over a buffer of the global allocator, as the stand-in grow frees it.
    #[repr(C)]
    struct Header {
        cap: usize,
        ptr: usize,
        len: usize,
    }

    fn header(records: &[[u8; SIZE]]) -> Box<Header> {
        let mut buf = records.concat();
        buf.shrink_to_fit();
        let cap = records.len();
        let mut buf = std::mem::ManuallyDrop::new(buf);
        Box::new(Header {
            cap,
            ptr: buf.as_mut_ptr() as usize,
            len: cap,
        })
    }

    fn records(h: &Header) -> Vec<[u8; SIZE]> {
        // SAFETY: the header's buffer holds `len` records of `SIZE` bytes.
        let bytes = unsafe { std::slice::from_raw_parts(h.ptr as *const u8, h.len * SIZE) };
        bytes.chunks(SIZE).map(|c| c.try_into().unwrap()).collect()
    }

    thread_local! {
        static GROWN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// The client's `RawVec::grow_one` stand-in: doubles the buffer (at least 4), moves the
    /// records, frees the old buffer, counts its calls.
    extern "C" fn stand_in_grow(vec: usize) {
        GROWN.with(|g| g.set(g.get() + 1));
        // SAFETY: the tests hand it a live `Header` whose buffer came from `header` or from here.
        unsafe {
            let h = &mut *(vec as *mut Header);
            let cap = (h.cap * 2).max(4);
            let mut new = std::mem::ManuallyDrop::new(vec![0u8; cap * SIZE]);
            std::ptr::copy_nonoverlapping(h.ptr as *const u8, new.as_mut_ptr(), h.len * SIZE);
            drop(Vec::from_raw_parts(
                h.ptr as *mut u8,
                h.cap * SIZE,
                h.cap * SIZE,
            ));
            h.cap = cap;
            h.ptr = new.as_mut_ptr() as usize;
        }
    }

    fn free(h: &Header) {
        // SAFETY: the buffer came from the global allocator with `cap * SIZE` bytes.
        unsafe {
            drop(Vec::from_raw_parts(
                h.ptr as *mut u8,
                h.cap * SIZE,
                h.cap * SIZE,
            ))
        };
    }

    fn ids(h: &Header) -> Vec<String> {
        records(h)
            .iter()
            .map(|r| shape().id_of(r).unwrap_or("-").to_owned())
            .collect()
    }

    #[test]
    fn a_full_vec_is_grown_by_the_client_first_then_the_record_copied_and_counted() {
        let mut h = header(&[record(Some("a"), 0), record(Some("b"), 0)]);
        let vec = &mut *h as *mut Header as usize;
        GROWN.with(|g| g.set(0));
        let new = record(Some("pc-1"), 0);
        // SAFETY: a live stand-in header and grow; the record is outside its buffer.
        unsafe { push_with(vec, new.as_ptr(), SIZE, stand_in_grow) };
        assert_eq!(GROWN.with(std::cell::Cell::get), 1, "full: grown once");
        let new = record(Some("pc-2"), 0);
        // SAFETY: as above.
        unsafe { push_with(vec, new.as_ptr(), SIZE, stand_in_grow) };
        assert_eq!(
            GROWN.with(std::cell::Cell::get),
            1,
            "room left: not grown again"
        );
        assert_eq!(ids(&h), ["a", "b", "pc-1", "pc-2"]);
        assert_eq!((h.len, h.cap), (4, 4));
        free(&h);
    }

    #[test]
    fn appended_records_move_right_after_the_anchor_and_the_rest_keeps_its_order() {
        let mut h = header(&[
            record(Some("reply"), 0),
            record(Some("copy-link"), 0),
            record(Some("copy-id"), 0),
            record(None, 0),
            record(Some("delete"), 0),
        ]);
        let vec = &mut *h as *mut Header as usize;
        for id in ["pc-1", "pc-2"] {
            let r = record(Some(id), 0);
            // SAFETY: a live stand-in header and grow.
            unsafe { push_with(vec, r.as_ptr(), SIZE, stand_in_grow) };
        }
        // SAFETY: the anchor is record 1, two records were appended.
        unsafe { move_after(vec, 1, 2, SIZE) };
        assert_eq!(
            ids(&h),
            [
                "reply",
                "copy-link",
                "pc-1",
                "pc-2",
                "copy-id",
                "-",
                "delete"
            ]
        );
        free(&h);
    }

    #[test]
    fn the_anchor_is_the_first_listed_id_present_or_the_record_with_the_vtable() {
        let menu = [
            record(Some("user-profile"), 0),
            record(Some("message-user"), 0),
            record(Some("note"), 0),
            record(None, 0xabc0),
            record(Some("close-dm"), 0),
        ];
        let read = |i: usize, buf: &mut [u8]| {
            buf.copy_from_slice(&menu[i]);
            true
        };
        let s = shape();
        let ids: &[&str] = &["note", "message-user", "user-profile"];
        assert_eq!(
            anchor_index(&s, menu.len(), Anchor::Ids(ids), read),
            Some(2)
        );
        // A menu without "note" (another place) takes the next one listed.
        assert_eq!(anchor_index(&s, 2, Anchor::Ids(ids), read), Some(1));
        assert_eq!(
            anchor_index(&s, menu.len(), Anchor::Vtable(0xabc0), read),
            Some(3)
        );
        assert_eq!(
            anchor_index(&s, menu.len(), Anchor::Vtable(0xdef0), read),
            None
        );
        assert_eq!(
            anchor_index(&s, menu.len(), Anchor::Ids(&["copy-link"]), read),
            None
        );
    }
}
