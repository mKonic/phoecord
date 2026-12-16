//! Plugin entries in Phoenix's context menus (tasks 2.3.5, 2.3.11; the 2.0.x server menu's
//! submenu, 2.4.33): the hook. Layout and the pure steps are in [`crate::ui::context_menu`].
//!
//! Every context menu (message, user, channel, server) is built the same way: one entry record at
//! a time, appended to a `Vec` by a copy of the same small helper, on every frame while the menu
//! is open. Per menu:
//! - an inline detour (`retour`) on its append helper. The naked `push_entry_N` calls the
//!   original, then [`on_pushed`] with the helper's index, the `Vec` and its own return address;
//!   when that is the call right after the menu's native anchor entry, PhoeCord's records for that
//!   menu are appended through the original helper, so the client's own code grows the `Vec`.
//!   Several menus may share a helper copy; one detour per copy;
//! - the ids of what the menu is for: the user, channel and server menus read them from the
//!   anchor entry's own click handler (its closure captures them; [`IdSource::Closure`]). The
//!   message menu reads them from the build function's context: its `call` in the live caller is
//!   pointed at a stub next to the client (a `call rel32` reaches ±2 GiB) that jumps to
//!   [`build_entry`] ([`IdSource::BuildCall`]). No build function is patched: Sunbird already has
//!   a jump on the message menu's.
//!
//! A record's click handler is an `Rc<dyn Fn>`: PhoeCord's points at an `RcBox` it keeps for the
//! life of the process (counts so high they never reach zero, so the client never frees it) and a
//! vtable whose call slots are [`on_click`]. The click is handed to a [`MenuSink`] on a thread of
//! its own, never the client's UI thread.
//!
//! The entries are read from a list a background thread refreshes ([`refresh`]); a frame never
//! waits for the proxy.
//!
//! Discord 2.0.x's server menu gets one record, "PhoeCord", flagged to open a submenu as the menu's
//! own "Notification Settings" is ([`layout::RecordShape::set_submenu`]). The client fills a submenu
//! when it opens by calling the menu's submenu builder with the opening record's element id; a
//! detour on it ([`submenu_entry`]) answers PhoeCord's id with a `Vec` of PhoeCord's entries, copies
//! of the menu's anchor pushed through the client's own push helper. A click on one goes to the
//! menu's id dispatcher, as on any of the menu's entries.
//!
//! On a message MessageLogger keeps after its deletion, the message menu leaves out the actions
//! Vencord's MessageLogger removes (task 2.4.11, [`HideDeleted`]): right after the build function
//! appended one of them (told by its element id, [`layout::HIDDEN_WHEN_DELETED`]), the `Vec` is
//! made one shorter and the record is dropped with the client's own drop glue, as the client
//! drops any record it does not keep.
// macOS (P.89): the arm64 entries are not written yet, so most of this is unused there.
#![cfg_attr(target_os = "macos", allow(dead_code))]

use super::ProcessMemory;
use super::abi::Memory;
use super::guard::{Breaker, LogFn};
use crate::hook::{HookError, HookSet};
#[cfg(target_os = "linux")]
use crate::linux::detour::redirect_call;
use crate::ui::context_menu::{self as layout, ClosureIds, ITEM_MAX};
use phoecord_core::{MenuKind, MenuWhen};
use phoecord_plugins::{permissions_viewer, pin_dms};
use phoecord_transport::menu::MenuClick;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

pub use super::menu_sink::{Item, MenuSink};
pub use grow::Anchor;

/// Saves the System V argument registers (`rdi`..`r9`, `xmm0`..`xmm7`) around a call of `$hook`
/// with `$setup` moving its arguments in, then leaves the registers as they came. Six pushes and
/// `0x88` keep the stack aligned. Defined before `grow`, whose Linux entries use it too.
#[cfg(target_os = "linux")]
macro_rules! sysv_saved {
    ($($setup:literal),*; $hook:literal) => {
        concat!(
            "push rdi\n", "push rsi\n", "push rdx\n", "push rcx\n", "push r8\n", "push r9\n",
            "sub rsp, 0x88\n",
            "movdqu [rsp], xmm0\n", "movdqu [rsp + 0x10], xmm1\n",
            "movdqu [rsp + 0x20], xmm2\n", "movdqu [rsp + 0x30], xmm3\n",
            "movdqu [rsp + 0x40], xmm4\n", "movdqu [rsp + 0x50], xmm5\n",
            "movdqu [rsp + 0x60], xmm6\n", "movdqu [rsp + 0x70], xmm7\n",
            $($setup, "\n",)*
            "call ", $hook, "\n",
            "movdqu xmm0, [rsp]\n", "movdqu xmm1, [rsp + 0x10]\n",
            "movdqu xmm2, [rsp + 0x20]\n", "movdqu xmm3, [rsp + 0x30]\n",
            "movdqu xmm4, [rsp + 0x40]\n", "movdqu xmm5, [rsp + 0x50]\n",
            "movdqu xmm6, [rsp + 0x60]\n", "movdqu xmm7, [rsp + 0x70]\n",
            "add rsp, 0x88\n",
            "pop r9\n", "pop r8\n", "pop rcx\n", "pop rdx\n", "pop rsi\n", "pop rdi\n",
        )
    };
}

mod grow;

/// Where a menu's ids come from.
pub enum IdSource {
    /// The `call` (E8 rel32) of the build function, whose context holds the channel and message.
    BuildCall(usize),
    /// The anchor entry's click handler: the offsets of the ids in its closure.
    Closure(ClosureIds),
    /// The entry of the user menu's builder (found by `phoecord-sigs`, the same on every build),
    /// which takes the user's id by value in `rdx` and the server's in `r9`; a detour on it keeps
    /// them for the click.
    BuilderArgs(usize),
    /// Discord 2.0.x's server menu: its records ([`layout::RecordShape::SERVER_2_0`]) have no
    /// handler; a click goes to the menu's id dispatcher at this entry, `fn(&state, _, _, guild_id,
    /// id_ptr, id_len, cx) -> action` (the id as the fifth and sixth arguments, on the stack; the
    /// server's id by value in `r9`; `al = 0xff` answers "nothing to do"). A detour on it takes
    /// PhoeCord's ids and passes the others through. PhoeCord's entries there are the items of one
    /// submenu (task 2.4.33), filled by a detour on the menu's submenu builder at `submenu`,
    /// `fn(out: &mut Vec<Item>, _, _, id_ptr, id_len) -> &mut Vec<Item>` (the opening record's id as
    /// the fourth and fifth arguments). `records`: on a build with no push helper to append
    /// through (2.0.101441 inlines `Vec::push` into the builder), the PhoeCord record goes into the
    /// finished records instead ([`Records`]).
    Dispatcher {
        entry: usize,
        submenu: usize,
        records: Option<Records>,
    },
}

/// Discord 2.0.x's server menu without a push helper (2.0.101441): the record-to-item pass its
/// builder's records are handed to, `fn(out, records: &mut Vec<Record>, ...)`, and the client's
/// own allocator, which PhoeCord's records go through. A detour on the pass puts the "PhoeCord"
/// record into the Vec right after "Mark As Read" (a new buffer, the old one freed), and the
/// submenu's items are a Vec PhoeCord allocates the same way.
#[derive(Clone, Copy, Debug)]
pub struct Records {
    /// Entry of the record-to-item pass.
    pub entry: usize,
    /// The record size it multiplies by ([`layout::RecordShape::server`]).
    pub size: usize,
    /// The client's `__rust_alloc(size, align) -> ptr`.
    pub alloc: usize,
    /// The client's `__rust_dealloc(ptr, size, align)`.
    pub dealloc: usize,
}

/// The record size the 2.0.x server menu's record-to-item pass at `entry` multiplies its Vec's
/// length by: the immediate of its `imul reg, [rdx + 0x10], size` among its first bytes (what
/// `phoecord-sigs` checked against the builder).
pub fn record_pass_size(mem: &dyn Memory, entry: usize) -> Option<usize> {
    const PROLOGUE: usize = 0x60;
    let mut code = [0u8; PROLOGUE];
    if !mem.read(entry, &mut code) {
        return None;
    }
    // REX.W (any of R/X/B), 69 /r, ModRM mod=01 rm=010 (rdx + disp8), disp8 0x10, imm32.
    code.windows(8).find_map(|w| {
        let rex_w = w[0] & 0xf8 == 0x48;
        let rdx_disp8 = w[2] & 0xc7 == 0x42;
        (rex_w && w[1] == 0x69 && rdx_disp8 && w[3] == 0x10)
            .then(|| u32::from_le_bytes([w[4], w[5], w[6], w[7]]) as usize)
    })
}

/// One menu to hook, as absolute addresses in the running client.
pub struct MenuTarget {
    pub kind: MenuKind,
    /// Entry of the menu's append helper.
    pub push: usize,
    /// Return address of the call that appends the native anchor entry (0: not known).
    pub after_anchor: usize,
    /// The anchor entry's own element id, which tells it apart where its push's return address
    /// cannot (Discord 2.0.101329 pushes most message menu entries through one shared tail).
    pub anchor_id: Option<&'static str>,
    pub ids: IdSource,
    /// The message menu only: leave a deleted message's actions out.
    pub hide: Option<HideDeleted>,
    /// A build whose builders inline `Vec<MenuItem>::push` (2.0.101652): `push` is the client's
    /// `RawVec<MenuItem>::grow_one`, no helper is detoured, and PhoeCord's records go into the
    /// finished Vec ([`grow`]).
    pub grows: Option<Grow>,
}

/// Where a grow-mode menu's records go in ([`MenuTarget::grows`]).
#[derive(Clone, Copy, Debug)]
pub struct Grow {
    /// The entry of the pass the builder hands its finished `Vec<MenuItem>` to (the user and
    /// channel menus: `user_menu_rows`, `channel_menu_rows`), detoured; `None` for the message
    /// menu, whose build call (`IdSource::BuildCall`) returns the Vec.
    pub pass: Option<usize>,
    /// The record PhoeCord's go right after.
    pub anchor: Anchor,
}

/// What the message menu needs to leave a deleted message's actions out.
#[derive(Clone, Copy)]
pub struct HideDeleted {
    /// The entry record's drop glue, `drop_in_place(record)` (`found::MenuItemDrop`).
    pub drop: usize,
    /// Whether the message with this id is one MessageLogger keeps after its deletion.
    pub deleted: fn(u64) -> bool,
}

/// An entry PhoeCord made a record for once; kept for the life of the process, because the
/// client may still hold its label and handler.
struct Slot {
    plugin: String,
    entry: String,
    label: &'static str,
    menu: MenuKind,
    /// The client icon the plugin asked for, by name.
    icon_name: Option<String>,
    /// Its id in this client (`None`: no icon, or a name the client has no icon of).
    icon: Option<u16>,
    /// The condition it is drawn under.
    when: MenuWhen,
    /// The `RcBox` of its handler: strong, weak, then the value (this slot's index).
    rc: usize,
    id: [u8; 16],
}

/// Where this build's entry records keep their icon (issue #497): PhoeCord's records are copies
/// of a native one, so without writing it they show that entry's icon (the speaker of "Speak
/// Message" on 2.0.101321).
pub struct MenuIcons {
    /// The icon `u16` in a record.
    pub field: usize,
    /// The client's no-icon value.
    pub none: u16,
    /// The id of an icon name, `None` for a name the client has no icon of.
    pub id: IconId,
}

/// An icon name's id in this client ([`MenuIcons::id`]).
pub type IconId = Box<dyn Fn(&str) -> Option<u16> + Send + Sync>;

struct Menu {
    kind: MenuKind,
    /// Index of its helper detour.
    helper: usize,
    after_anchor: usize,
    anchor_id: Option<&'static str>,
    closure: Option<ClosureIds>,
    /// The push helper PhoeCord's records are appended with.
    append: usize,
    /// Its records' shape.
    shape: layout::RecordShape,
    /// Whether its clicks come through the id dispatcher ([`IdSource::Dispatcher`]).
    dispatched: bool,
    /// Whether its anchor was seen at its own push: from then on its entries are appended there
    /// only, never at a separator ([`before_separator`]).
    anchor_pushed: AtomicBool,
    /// How many appends were logged with their path and the Vec's length ([`APPENDS_SAID`]).
    appends_said: AtomicU32,
    /// Grow mode ([`MenuTarget::grows`]): the index of its rows pass detour (`None`: the message
    /// menu's build call) and its anchor.
    grow: Option<GrowMenu>,
}

/// A grow-mode menu's hook ([`Menu::grow`]).
struct GrowMenu {
    pass: Option<usize>,
    anchor: Anchor,
}

/// How many appends per menu are logged with their path and the Vec's length before and after.
const APPENDS_SAID: u32 = 3;

struct State {
    sink: Arc<dyn MenuSink>,
    log: LogFn,
    breaker: Breaker,
    menus: Vec<Menu>,
    slots: Mutex<Vec<Arc<Slot>>>,
    /// The slots to show, in order; written by [`refresh`], read on every menu frame.
    shown: RwLock<Vec<Arc<Slot>>>,
    /// The ids of the last menu of each kind built ([`kind_index`]).
    current: Mutex<[Option<MenuClick>; MenuKind::ALL.len()]>,
    vtable: usize,
    /// Size of one entry record of this build ([`layout::MenuLayout::item_size`]).
    item_size: usize,
    /// The message menu's helper index, with what hiding needs.
    hide: Option<(usize, HideDeleted)>,
    /// Where records keep their icon; `None`: PhoeCord's entries keep the copied record's.
    icons: Option<MenuIcons>,
    /// The 2.0.x server menu's anchor record ("Mark As Read") as last seen, which its PhoeCord
    /// submenu's items are copies of ([`on_submenu`]).
    server_template: Mutex<Option<Vec<u8>>>,
    /// The client's allocator, `(alloc, dealloc)`, where the server menu has no push helper
    /// ([`Records`]).
    alloc: Option<(usize, usize)>,
    /// `MenuItem::Submenu` in this build's 0x210 records: where it is known, a group of entries
    /// ("Pin DMs › …") is one row that opens a submenu of its own ([`group_row`]); `None`: flat.
    submenu: Option<layout::SubmenuShape>,
    /// The submenu rows made so far (kept for the life of the process, as [`Slot`]s are).
    groups: Mutex<Vec<Arc<Group>>>,
    /// The vtable of their builders' `Rc<dyn Fn() -> Vec<MenuItem>>` ([`build_group`]).
    group_vtable: usize,
    /// Per menu ([`kind_index`]), the plain record a submenu's items are copies of, as last seen.
    group_look: Mutex<[Option<Vec<u8>>; MenuKind::ALL.len()]>,
}

/// One of PhoeCord's submenu rows in a 0x210-record menu: the entries of `menu` whose labels start
/// with `name` and [`layout::GROUP_SEPARATOR`].
struct Group {
    menu: MenuKind,
    name: &'static str,
    /// Its index among the groups, the value in its builder's `RcBox`.
    index: usize,
    /// The `RcBox` of its builder: strong, weak, then the value (this group's index).
    rc: usize,
    id: [u8; 16],
}

/// The most submenu rows ever made (a new group name makes one; names rarely change).
const MAX_GROUPS: usize = 64;

static STATE: OnceLock<State> = OnceLock::new();
/// The build function of the message menu (the old target of the patched `call`).
static BUILDER: AtomicUsize = AtomicUsize::new(0);
/// The ids of the last message menu built (0: unknown).
static CHANNEL: AtomicU64 = AtomicU64::new(0);
static MESSAGE: AtomicU64 = AtomicU64::new(0);
/// The ids of the last user menu built (0: none, a DM has no server), and the builder's original.
static USER: AtomicU64 = AtomicU64::new(0);
static USER_GUILD: AtomicU64 = AtomicU64::new(0);
static USER_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
/// The server menu's id dispatcher's original (Discord 2.0.x, [`IdSource::Dispatcher`]).
static DISPATCH_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
/// The server menu's submenu builder's original (Discord 2.0.x, [`IdSource::Dispatcher`]).
static SUBMENU_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
/// The server menu's record-to-item pass's original (Discord 2.0.101441, [`Records`]).
static RECORDS_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static LOGGED: AtomicU32 = AtomicU32::new(0);
/// Menus (by [`kind_index`]) whose first append was logged.
static APPENDED: AtomicU32 = AtomicU32::new(0);

const LOG_FIRST_BUILD: u32 = 1;
const LOG_NO_TARGET: u32 = 2;
const LOG_READ: u32 = 4;
const LOG_FIRST_CLICK: u32 = 16;
const LOG_BUSY: u32 = 32;
const LOG_NO_IDS: u32 = 64;
const LOG_FIRST_USER: u32 = 128;
const LOG_FIRST_PUSH: u32 = 256;
const LOG_NO_ENTRIES: u32 = 512;
const LOG_NO_ANCHOR: u32 = 1024;
const LOG_SECTION: u32 = 2048;
const LOG_DUPLICATE: u32 = 4096;
const LOG_USER_MISS: u32 = 8192;

/// A user menu was built and has not had PhoeCord's entries appended yet.
static USER_PENDING: AtomicBool = AtomicBool::new(false);
/// The pushes through the user menu's helper since that build began (`return:id`), for the log
/// when the build ends without an append (a place whose anchor is pushed elsewhere: the friends
/// list on Linux 2.0.101321, 3.4.4).
static USER_PUSHES: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// The most pushes kept for that line.
const USER_PUSHES_MAX: usize = 48;
const LOG_SUBMENU: u32 = 32768;
const LOG_NO_TEMPLATE: u32 = 16384;
const LOG_DISABLED_ANCHOR: u32 = 65536;
const LOG_GROUP_OPEN: u32 = 1 << 17;
const LOG_GROUP_CUT: u32 = 1 << 18;
const LOG_GROUP_FLAT: u32 = 1 << 19;
const LOG_GROUP_ROW: u32 = 1 << 20;
const LOG_GROUP_EMPTY: u32 = 1 << 21;
const LOG_PANE: u32 = 1 << 22;

/// How often the entry list is asked for again (plugins turned on or off, a language change).
const REFRESH: Duration = Duration::from_secs(3);
/// More than this many PhoeCord entries in one menu is a mistake; the rest are left out (PinDMs
/// alone declares 21 user menu entries, most never shown together).
const MAX_SHOWN: usize = 64;
/// How many different helper copies the hook can detour.
pub const MAX_HELPERS: usize = 4;

fn once(state: &State, kind: u32, line: impl FnOnce() -> String) {
    if LOGGED.fetch_or(kind, Ordering::Relaxed) & kind == 0 {
        (state.log)(&line());
    }
}

/// Says once that the server menu's anchor ("Mark As Read") was disabled (nothing unread on that
/// server): PhoeCord's records copied from it are drawn enabled all the same.
fn note_disabled_anchor(state: &State, shape: &layout::RecordShape, template: &[u8]) {
    if shape.is_disabled(template) {
        once(state, LOG_DISABLED_ANCHOR, || {
            "context menu: server menu: Mark As Read is disabled here (nothing unread); the PhoeCord submenu and its entries are drawn enabled".into()
        });
    }
}

fn kind_index(k: MenuKind) -> usize {
    MenuKind::ALL.iter().position(|x| *x == k).unwrap_or(0)
}

/// One naked detour per helper copy: each calls its own original, then [`on_pushed`] with its
/// index. `rsi`/`rdi` (callee-saved) keep the `Vec` and the return address across the original.
/// Alignment: two pushes and `0x38`.
#[cfg(windows)]
macro_rules! helper_slot {
    ($entry:ident, $original:ident, $index:literal) => {
        static $original: AtomicUsize = AtomicUsize::new(0);

        #[unsafe(naked)]
        unsafe extern "C" fn $entry() {
            std::arch::naked_asm!(
                "push rsi",
                "push rdi",
                "sub rsp, 0x38",
                "mov rsi, rcx",
                "mov rdi, [rsp + 0x48]",
                "call qword ptr [rip + {original}]",
                concat!("mov ecx, ", $index),
                "mov rdx, rsi",
                "mov r8, rdi",
                "call {hook}",
                "add rsp, 0x38",
                "pop rdi",
                "pop rsi",
                "ret",
                hook = sym on_pushed,
                original = sym $original,
            );
        }
    };
}

/// Linux (System V, 3.4.4): the helper takes the `Vec` in `rdi` (and the record in `rsi`);
/// `rbx`/`r12` (callee-saved) keep the `Vec` and the return address across the original, and
/// [`on_pushed`] gets `(index, vec, ret)` in `rdi`, `rsi`, `rdx`. Alignment: three pushes.
#[cfg(target_os = "linux")]
macro_rules! helper_slot {
    ($entry:ident, $original:ident, $index:literal) => {
        static $original: AtomicUsize = AtomicUsize::new(0);

        #[unsafe(naked)]
        unsafe extern "C" fn $entry() {
            std::arch::naked_asm!(
                "push rbx",
                "push r12",
                "push rax",
                "mov rbx, rdi",
                "mov r12, [rsp + 0x18]",
                "call qword ptr [rip + {original}]",
                concat!("mov edi, ", $index),
                "mov rsi, rbx",
                "mov rdx, r12",
                "call {hook}",
                "pop rax",
                "pop r12",
                "pop rbx",
                "ret",
                hook = sym on_pushed,
                original = sym $original,
            );
        }
    };
}

/// macOS arm64 (AAPCS64, P.89): the helper takes the `Vec` in `x0` (and the record in `x1`);
/// `x19`/`x20` (callee-saved) keep the `Vec` and the return address (`x30`) across the original,
/// and [`on_pushed`] gets `(index, vec, ret)` in `x0`, `x1`, `x2`. A frame of its own keeps `sp`
/// 16-byte aligned; the helpers take no stack arguments.
#[cfg(target_os = "macos")]
macro_rules! helper_slot {
    ($entry:ident, $original:ident, $index:literal) => {
        static $original: AtomicUsize = AtomicUsize::new(0);

        #[unsafe(naked)]
        unsafe extern "C" fn $entry() {
            std::arch::naked_asm!(
                "stp x29, x30, [sp, #-32]!",
                "mov x29, sp",
                "stp x19, x20, [sp, #16]",
                "mov x19, x0",
                "mov x20, x30",
                "adrp x16, {original}@PAGE",
                "ldr x16, [x16, {original}@PAGEOFF]",
                "blr x16",
                concat!("mov w0, #", $index),
                "mov x1, x19",
                "mov x2, x20",
                "bl {hook}",
                "ldp x19, x20, [sp, #16]",
                "ldp x29, x30, [sp], #32",
                "ret",
                hook = sym on_pushed,
                original = sym $original,
            );
        }
    };
}

helper_slot!(push_entry_0, ORIGINAL_0, "0");
helper_slot!(push_entry_1, ORIGINAL_1, "1");
helper_slot!(push_entry_2, ORIGINAL_2, "2");
helper_slot!(push_entry_3, ORIGINAL_3, "3");

type Entry = unsafe extern "C" fn();

fn helper(i: usize) -> Option<(Entry, &'static AtomicUsize)> {
    match i {
        0 => Some((push_entry_0 as Entry, &ORIGINAL_0)),
        1 => Some((push_entry_1 as Entry, &ORIGINAL_1)),
        2 => Some((push_entry_2 as Entry, &ORIGINAL_2)),
        3 => Some((push_entry_3 as Entry, &ORIGINAL_3)),
        _ => None,
    }
}

/// Prepares the detours on the menus' append helpers and patches the message menu's build call at
/// once; the detours are active when the set is installed.
///
/// # Safety
/// Every target must be the unique match of its locators in this client: `push` the entry of an
/// append helper (whole relocatable instructions first), `after_anchor` the instruction after one
/// of that helper's calls, a `BuildCall` a `call rel32` whose target is the message menu's build
/// function.
pub unsafe fn prepare(
    set: &mut HookSet,
    targets: Vec<MenuTarget>,
    item_size: usize,
    icons: Option<MenuIcons>,
    sink: Arc<dyn MenuSink>,
    log: LogFn,
) -> Result<(), HookError> {
    if item_size == 0 || item_size > ITEM_MAX {
        return Err(HookError::Detour(format!(
            "the entry record of {item_size:#x} bytes does not fit the hook's buffers"
        )));
    }
    let vtable: &'static [usize; 6] = Box::leak(Box::new([
        noop_drop as *const () as usize,
        16, // size of the value: the slot index and a spare word
        8,  // its alignment
        on_click as *const () as usize,
        on_click as *const () as usize,
        on_click as *const () as usize,
    ]));
    // A submenu row's builder, `Fn() -> Vec<MenuItem>`: its call slots (`call_once`, `call_mut`,
    // `call`) all fill the return slot from PhoeCord's entries.
    let group_vtable: &'static [usize; 6] = Box::leak(Box::new([
        noop_drop as *const () as usize,
        16, // size of the value: the group index and a spare word
        8,  // its alignment
        build_group as *const () as usize,
        build_group as *const () as usize,
        build_group as *const () as usize,
    ]));
    let mut helpers: Vec<usize> = Vec::new();
    let mut menus = Vec::new();
    let mut build_call = None;
    let mut user_builder = None;
    let mut dispatcher = None;
    let mut submenu = None;
    let mut records = None;
    let mut hide = None;
    let mut grows = false;
    let mut passes: Vec<usize> = Vec::new();
    for t in targets {
        if t.grows.is_some() && cfg!(target_os = "macos") {
            log(&format!(
                "context menus: the {} menu's builder inlines its push; that hook has no arm64 entries yet",
                t.kind.name()
            ));
            continue;
        }
        // The detour goes on the function the anchor's call enters. 2498's user menu adds its
        // anchor item ("Block") with a `Vec::extend` of the same `(vec, _)` shape, not with the
        // push helper, so the helper's detour would never see that return address.
        let watched = match t.kind {
            _ if t.grows.is_some() => 0,
            MenuKind::User => called_before(&ProcessMemory, t.after_anchor).unwrap_or(t.push),
            _ => t.push,
        };
        // A menu with no push helper (the 2.0.101441 server menu, [`Records`]; every menu of a
        // grow-mode build) has no helper detour: its index matches no helper.
        let index = match helpers.iter().position(|h| *h == watched) {
            _ if watched == 0 => usize::MAX,
            Some(i) => i,
            None if helpers.len() < MAX_HELPERS => {
                helpers.push(watched);
                helpers.len() - 1
            }
            None => {
                log(&format!(
                    "context menus: too many helper copies; the {} menu is left out",
                    t.kind.name()
                ));
                continue;
            }
        };
        let mut shape = layout::RecordShape::ITEM.sized(item_size);
        let mut dispatched = false;
        let closure = match t.ids {
            IdSource::BuildCall(site) => {
                build_call = Some(site);
                hide = t.hide.map(|h| (index, h));
                None
            }
            IdSource::Closure(c) => Some(c),
            IdSource::BuilderArgs(entry) => {
                user_builder = Some(entry);
                None
            }
            IdSource::Dispatcher {
                entry,
                submenu: builder,
                records: pass,
            } => {
                dispatcher = Some(entry);
                submenu = Some(builder);
                shape = match pass {
                    Some(r) => layout::RecordShape::server(r.size).ok_or_else(|| {
                        HookError::Detour(format!(
                            "the server menu's records are {:#x} bytes, a size no build was read with",
                            r.size
                        ))
                    })?,
                    None => layout::RecordShape::SERVER_2_0,
                };
                records = pass;
                dispatched = true;
                None
            }
        };
        let grow = match t.grows {
            None => None,
            Some(g) => {
                grows = true;
                grow::GROW.store(t.push, Ordering::Release);
                let pass = match g.pass {
                    None => None,
                    Some(entry) => match passes.iter().position(|p| *p == entry) {
                        Some(i) => Some(i),
                        None if passes.len() < grow::MAX_PASSES => {
                            passes.push(entry);
                            Some(passes.len() - 1)
                        }
                        None => {
                            log(&format!(
                                "context menus: too many rows passes; the {} menu is left out",
                                t.kind.name()
                            ));
                            continue;
                        }
                    },
                };
                Some(GrowMenu {
                    pass,
                    anchor: g.anchor,
                })
            }
        };
        menus.push(Menu {
            kind: t.kind,
            helper: index,
            after_anchor: t.after_anchor,
            anchor_id: t.anchor_id,
            // Grow mode appends as the builder's inlined push does, through the client's grow.
            append: if grow.is_some() {
                grow::grow_push as *const () as usize
            } else {
                t.push
            },
            closure,
            shape,
            dispatched,
            anchor_pushed: AtomicBool::new(false),
            appends_said: AtomicU32::new(0),
            grow,
        });
    }
    if grows {
        grow::GROW_SIZE.store(item_size, Ordering::Release);
    }
    let icons = icons.filter(|i| i.field.checked_add(2).is_some_and(|end| end <= item_size));
    let group_shape = submenu_shape(item_size, icons.as_ref().map(|i| i.field), &log);
    let state = State {
        sink,
        log,
        breaker: Breaker::new("context_menu"),
        menus,
        slots: Mutex::new(Vec::new()),
        shown: RwLock::new(Vec::new()),
        current: Mutex::new([None; MenuKind::ALL.len()]),
        vtable: vtable.as_ptr() as usize,
        item_size,
        hide,
        icons,
        server_template: Mutex::new(None),
        alloc: records.map(|r| (r.alloc, r.dealloc)),
        submenu: group_shape,
        groups: Mutex::new(Vec::new()),
        group_vtable: group_vtable.as_ptr() as usize,
        group_look: Mutex::new([const { None }; MenuKind::ALL.len()]),
    };
    if STATE.set(state).is_err() {
        return Err(HookError::Detour(
            "the context menu hook is already prepared".into(),
        ));
    }
    for (i, push) in helpers.iter().enumerate() {
        let Some((entry, original)) = helper(i) else {
            break;
        };
        // SAFETY: forwarded from the caller's contract; the detour passes `rcx`/`rdx` to the
        // original and the helper returns nothing that matters.
        let hook = unsafe { set.add(*push as *const (), entry as *const ()) }?;
        original.store(hook.original() as usize, Ordering::Release);
    }
    if let Some(entry) = user_builder {
        // SAFETY: forwarded from the caller's contract: the entry of the user menu's builder, whole
        // relocatable instructions first; the detour passes every argument register on.
        let hook = unsafe { set.add(entry as *const (), user_entry as *const ()) }?;
        USER_ORIGINAL.store(hook.original() as usize, Ordering::Release);
    }
    if let Some(entry) = dispatcher {
        // SAFETY: forwarded from the caller's contract: the entry of the server menu's id
        // dispatcher, whole relocatable instructions first; the detour passes every argument
        // register and the stack on, or returns "nothing to do" for PhoeCord's own ids.
        let hook = unsafe { set.add(entry as *const (), dispatch_entry as *const ()) }?;
        DISPATCH_ORIGINAL.store(hook.original() as usize, Ordering::Release);
    }
    if let Some(entry) = submenu {
        // SAFETY: forwarded from the caller's contract: the entry of the server menu's submenu
        // builder, whole relocatable instructions first; the detour passes every argument register
        // and the stack on, or fills the return slot itself for PhoeCord's own submenu.
        let hook = unsafe { set.add(entry as *const (), submenu_entry as *const ()) }?;
        SUBMENU_ORIGINAL.store(hook.original() as usize, Ordering::Release);
    }
    if cfg!(target_os = "macos") && records.is_some() {
        return Err(HookError::Detour(
            "the server menu's record pass has no arm64 entry (macOS)".into(),
        ));
    }
    if let Some(r) = records {
        // SAFETY: forwarded from the caller's contract: the entry of the server menu's
        // record-to-item pass, whole relocatable instructions first; the detour passes every
        // argument register and the stack on after it has put PhoeCord's record into the Vec.
        let hook = unsafe { set.add(r.entry as *const (), records_entry as *const ()) }?;
        RECORDS_ORIGINAL.store(hook.original() as usize, Ordering::Release);
    }
    for (i, entry) in passes.iter().enumerate() {
        let Some((detour, original)) = grow::rows_slot(i) else {
            break;
        };
        // SAFETY: forwarded from the caller's contract: the entry of a menu's rows pass
        // `fn(out, &Vec<MenuItem>)`, whole relocatable instructions first; the detour passes every
        // argument register and the stack on after it has put PhoeCord's records into the Vec.
        let hook = unsafe { set.add(*entry as *const (), detour as *const ()) }?;
        original.store(hook.original() as usize, Ordering::Release);
    }
    if let Some(site) = build_call {
        // Grow mode: the detour runs the builder itself and then puts PhoeCord's records into the
        // Vec it returns, on the builder's entry, so whichever of its callers builds the menu on a
        // right click goes through it (on 2.0.101652 the patched call of the build call locator
        // showed no sign of running); otherwise the stub only reads the ids and jumps to the
        // builder.
        let message_grows = STATE.get().is_some_and(|s| {
            s.menus
                .iter()
                .any(|m| m.kind == MenuKind::Message && m.grow.is_some())
        });
        let builder = if message_grows {
            // SAFETY: forwarded from the caller's contract for the build call: its target is the
            // build function, whose opening the detour engine relocates; the detour passes every
            // argument register and eight stack words on.
            unsafe { hook_builder(set, site, grow::build_entry_after as *const () as usize) }?
        } else {
            // SAFETY: forwarded from the caller's contract for the build call.
            unsafe { hook_build(set, site, build_entry as *const () as usize) }?
        };
        BUILDER.store(builder, Ordering::Release);
    }
    // Grow mode, a diagnostic: the functions `RawVec<MenuItem>::grow_one` is called from are the
    // menu builders that really run (each logged once), so a live check names the right ones even
    // where a hook above sits on code that never runs. Our own appends call the original.
    let grow_fn = grow::GROW.load(Ordering::Acquire);
    if grows && grow_fn != 0 && cfg!(windows) {
        // SAFETY: forwarded from the caller's contract: `push` of a grow-mode menu is the client's
        // `RawVec<MenuItem>::grow_one(vec)`, whole relocatable instructions first; the detour
        // passes `rcx` and the stack on.
        let traced = unsafe { set.add(grow_fn as *const (), grow::grow_trace_entry as *const ()) };
        let log = STATE.get().map(|s| &s.log);
        match traced {
            Ok(hook) => {
                grow::GROW_TRACE_ORIGINAL.store(hook.original() as usize, Ordering::Release);
                grow::GROW.store(hook.original() as usize, Ordering::Release);
            }
            // Only a diagnostic: the menus stay hooked without it.
            Err(e) => {
                if let Some(log) = log {
                    log(&format!(
                        "context menu: the grow trace is off ({e}); the menus stay hooked"
                    ));
                }
            }
        }
    }
    let started = std::thread::Builder::new()
        .name("phoecord-menu".into())
        .spawn(|| {
            loop {
                refresh();
                std::thread::sleep(REFRESH);
            }
        });
    if let Err(e) = started {
        return Err(HookError::Detour(format!(
            "cannot start the menu thread: {e}"
        )));
    }
    Ok(())
}

/// `MenuItem::Submenu` of this build's 0x210 records, from the structural layouts
/// (`phoecord sigs`: `menu submenu item`), checked against the hook's record size; `None` (and a
/// line saying why) leaves PhoeCord's entries flat, as before.
fn submenu_shape(
    item_size: usize,
    icon: Option<usize>,
    log: &LogFn,
) -> Option<layout::SubmenuShape> {
    let found = crate::structural::layouts().map(|l| &l.menu_submenu);
    let shape = match found {
        None => Err("no structural layouts for this build".to_owned()),
        Some(Err(e)) => Err(e.clone()),
        Some(Ok(item)) => layout::SubmenuShape::new(item, item_size, icon),
    };
    match shape {
        Ok(s) => {
            log(&format!(
                "context menu: plugin submenus on (Action tag {} props {:#x}, Submenu tag {} builder {:#x} kind {:#x}={} props {:#x}, {:#x} bytes)",
                s.action_tag,
                s.action_props,
                s.tag,
                s.builder,
                s.kind,
                s.kind_value,
                s.props,
                s.props_size
            ));
            Some(s)
        }
        Err(e) => {
            log(&format!(
                "context menu: plugin submenus off, grouped entries stay flat ({e})"
            ));
            None
        }
    }
}

/// Asks the sink for the entries and makes a slot for each new one (labels and handlers are never
/// freed: a frame of the client may still show an older list).
fn refresh() {
    let Some(state) = STATE.get() else { return };
    let items = state.sink.items();
    let mut slots = state.slots.lock().unwrap_or_else(|e| e.into_inner());
    let mut shown: Vec<Arc<Slot>> = Vec::new();
    for mut item in items {
        let Some(menu) = MenuKind::from_name(&item.menu) else {
            continue;
        };
        let when = item
            .when
            .as_deref()
            .and_then(MenuWhen::from_name)
            .unwrap_or_default();
        // PinDMs' category lines carry the category's name ("Pin DMs › Work"): a new name makes
        // a new slot, as any new label does.
        if item.plugin == pin_dms::PLUGIN_ID
            && let Some(label) = pin_dms::shared_pins().menu_label(&item.entry, &item.label)
        {
            item.label = label;
        }
        if shown.iter().filter(|s| s.menu == menu).count() >= MAX_SHOWN {
            continue;
        }
        let existing = slots.iter().find(|s| {
            s.plugin == item.plugin
                && s.entry == item.entry
                && s.label == item.label
                && s.menu == menu
                && s.icon_name == item.icon
                && s.when == when
        });
        let slot = match existing {
            Some(s) => s.clone(),
            None => {
                let index = slots.len();
                let Some(id) = layout::inline_id(&layout::element_id(index)) else {
                    continue;
                };
                let rc: &'static mut [u64; 4] =
                    Box::leak(Box::new([1 << 40, 1 << 40, index as u64, 0]));
                let icon = match (&state.icons, item.icon.as_deref()) {
                    (Some(icons), Some(name)) => {
                        let id = (icons.id)(name);
                        if id.is_none() {
                            (state.log)(&format!(
                                "context menu: {}/{} asks for the icon {name:?}, which this client does not have; shown without one",
                                item.plugin, item.entry
                            ));
                        }
                        id
                    }
                    _ => None,
                };
                let s = Arc::new(Slot {
                    plugin: item.plugin,
                    entry: item.entry,
                    label: Box::leak(item.label.into_boxed_str()),
                    menu,
                    icon_name: item.icon,
                    icon,
                    when,
                    rc: rc.as_ptr() as usize,
                    id,
                });
                slots.push(s.clone());
                s
            }
        };
        shown.push(slot);
    }
    *state.shown.write().unwrap_or_else(|e| e.into_inner()) = shown;
}

#[cfg(windows)]
/// Where the patched `call build` lands (through the stub): reads the ids from the context in
/// `rdx` (and its context's pair of weak entities, in `r8`), then jumps to the build function
/// with every argument register as it came.
#[unsafe(naked)]
unsafe extern "C" fn build_entry() {
    std::arch::naked_asm!(
        "push rcx",
        "push rdx",
        "push r8",
        "push r9",
        "sub rsp, 0x28",
        "mov rcx, rdx",
        "mov rdx, r8",
        "call {hook}",
        "add rsp, 0x28",
        "pop r9",
        "pop r8",
        "pop rdx",
        "pop rcx",
        "jmp qword ptr [rip + {builder}]",
        hook = sym on_build,
        builder = sym BUILDER,
    );
}

#[cfg(windows)]
/// The detour on the user menu's builder: keeps the user's id (`rdx`) and the server's (`r9`),
/// then runs the builder with every argument register as it came.
#[unsafe(naked)]
unsafe extern "C" fn user_entry() {
    std::arch::naked_asm!(
        "push rcx",
        "push rdx",
        "push r8",
        "push r9",
        "sub rsp, 0x28",
        "mov rcx, rdx",
        "mov rdx, r9",
        "call {hook}",
        "add rsp, 0x28",
        "pop r9",
        "pop r8",
        "pop rdx",
        "pop rcx",
        "jmp qword ptr [rip + {original}]",
        hook = sym on_user,
        original = sym USER_ORIGINAL,
    );
}

#[cfg(windows)]
/// The detour on the server menu's id dispatcher (Discord 2.0.x): hands the chosen element id
/// (fifth and sixth arguments, `[rsp + 0x28]` and `[rsp + 0x30]` at the entry) and the server's id
/// (`r9`) to [`on_dispatch`]. For one of PhoeCord's ids it returns `al = 0xff` ("nothing to do",
/// as the caller tests it) without running the dispatcher; otherwise it jumps to the dispatcher with
/// every register and the stack as they came. Alignment: four pushes and `0x28`.
#[unsafe(naked)]
unsafe extern "C" fn dispatch_entry() {
    std::arch::naked_asm!(
        "push rcx",
        "push rdx",
        "push r8",
        "push r9",
        "sub rsp, 0x28",
        "mov rcx, [rsp + 0x70]",
        "mov rdx, [rsp + 0x78]",
        "mov r8, r9",
        "call {hook}",
        "add rsp, 0x28",
        "pop r9",
        "pop r8",
        "pop rdx",
        "pop rcx",
        "test eax, eax",
        "jnz 2f",
        "jmp qword ptr [rip + {original}]",
        "2:",
        "mov eax, 0xff",
        "ret",
        hook = sym on_dispatch,
        original = sym DISPATCH_ORIGINAL,
    );
}

/// Linux: the build call's context is its second argument (`rsi`) and the weak pair its third
/// (`rdx`; Linux 2.0.101321 also passes a float in `xmm0` and one argument on the stack, kept as
/// they came).
#[cfg(target_os = "linux")]
#[unsafe(naked)]
unsafe extern "C" fn build_entry() {
    std::arch::naked_asm!(
        sysv_saved!("mov rdi, rsi", "mov rsi, rdx"; "{hook}"),
        "jmp qword ptr [rip + {builder}]",
        hook = sym on_build,
        builder = sym BUILDER,
    );
}

/// Linux: the user menu's builder takes the user's id in `rsi` and the server's in `rcx`.
#[cfg(target_os = "linux")]
#[unsafe(naked)]
unsafe extern "C" fn user_entry() {
    std::arch::naked_asm!(
        sysv_saved!("mov rdi, rsi", "mov rsi, rcx"; "{hook}"),
        "jmp qword ptr [rip + {original}]",
        hook = sym on_user,
        original = sym USER_ORIGINAL,
    );
}

/// Linux: the server menu's id dispatcher takes the server's id in `rcx` and the element id in
/// `r8` (pointer) and `r9` (length).
#[cfg(target_os = "linux")]
#[unsafe(naked)]
unsafe extern "C" fn dispatch_entry() {
    std::arch::naked_asm!(
        // `rax` keeps the hook's answer past the restore.
        sysv_saved!("mov rdi, r8", "mov rsi, r9", "mov rdx, rcx"; "{hook}"),
        "test eax, eax",
        "jnz 2f",
        "jmp qword ptr [rip + {original}]",
        "2:",
        "mov eax, 0xff",
        "ret",
        hook = sym on_dispatch,
        original = sym DISPATCH_ORIGINAL,
    );
}

/// Saves the AAPCS64 argument registers (`x0`..`x8`, `q0`..`q7`) and the frame around a call of
/// `$hook` with `$setup` moving its arguments in, then leaves them as they came, the hook's `x0`
/// kept in `x9` (a scratch register no argument uses). `0xe0` bytes keep `sp` 16-byte aligned;
/// the caller's stack arguments stay where they were.
#[cfg(target_os = "macos")]
macro_rules! aapcs_saved {
    ($($setup:literal),*; $hook:literal) => {
        concat!(
            "stp x29, x30, [sp, #-0xe0]!\n", "mov x29, sp\n",
            "stp x0, x1, [sp, #0x10]\n", "stp x2, x3, [sp, #0x20]\n",
            "stp x4, x5, [sp, #0x30]\n", "stp x6, x7, [sp, #0x40]\n",
            "str x8, [sp, #0x50]\n",
            "stp q0, q1, [sp, #0x60]\n", "stp q2, q3, [sp, #0x80]\n",
            "stp q4, q5, [sp, #0xa0]\n", "stp q6, q7, [sp, #0xc0]\n",
            $($setup, "\n",)*
            "bl ", $hook, "\n",
            "mov x9, x0\n",
            "ldp q0, q1, [sp, #0x60]\n", "ldp q2, q3, [sp, #0x80]\n",
            "ldp q4, q5, [sp, #0xa0]\n", "ldp q6, q7, [sp, #0xc0]\n",
            "ldr x8, [sp, #0x50]\n",
            "ldp x0, x1, [sp, #0x10]\n", "ldp x2, x3, [sp, #0x20]\n",
            "ldp x4, x5, [sp, #0x30]\n", "ldp x6, x7, [sp, #0x40]\n",
            "ldp x29, x30, [sp], #0xe0\n",
        )
    };
}

/// Jumps to the function whose address `$slot` (a `sym`) holds, through `x16`.
#[cfg(target_os = "macos")]
macro_rules! aapcs_jump {
    ($slot:literal) => {
        concat!(
            "adrp x16, ",
            $slot,
            "@PAGE\n",
            "ldr x16, [x16, ",
            $slot,
            "@PAGEOFF]\n",
            "br x16\n",
        )
    };
}

/// macOS arm64: the message menu's build function itself is detoured (a `bl` reaches only
/// ±128 MiB, so the call is not redirected as on Windows and Linux). It returns its `Vec` through
/// `x8`; the context comes in `x0` and the weak pair in `x1` (2.0.101321).
#[cfg(target_os = "macos")]
#[unsafe(naked)]
unsafe extern "C" fn build_entry() {
    std::arch::naked_asm!(
        aapcs_saved!(; "{hook}"),
        aapcs_jump!("{builder}"),
        hook = sym on_build,
        builder = sym BUILDER,
    );
}

/// macOS arm64: the user menu's builder takes the user's id in `x0` and the server's in `x2`
/// (its return slot in `x8`).
#[cfg(target_os = "macos")]
#[unsafe(naked)]
unsafe extern "C" fn user_entry() {
    std::arch::naked_asm!(
        aapcs_saved!("mov x1, x2"; "{hook}"),
        aapcs_jump!("{original}"),
        hook = sym on_user,
        original = sym USER_ORIGINAL,
    );
}

/// macOS arm64: the server menu's id dispatcher takes the server's id in `x3` and the element id
/// in `x4` (pointer) and `x5` (length); `w0 = 0xff` answers "nothing to do".
#[cfg(target_os = "macos")]
#[unsafe(naked)]
unsafe extern "C" fn dispatch_entry() {
    std::arch::naked_asm!(
        aapcs_saved!("mov x0, x4", "mov x1, x5", "mov x2, x3"; "{hook}"),
        "cbnz w9, 2f",
        aapcs_jump!("{original}"),
        "2:",
        "mov w0, #0xff",
        "ret",
        hook = sym on_dispatch,
        original = sym DISPATCH_ORIGINAL,
    );
}

/// macOS arm64: the submenu builder returns its `Vec` through `x8` and takes the opening record's
/// element id in `x2` (pointer) and `x3` (length).
#[cfg(target_os = "macos")]
#[unsafe(naked)]
unsafe extern "C" fn submenu_entry() {
    std::arch::naked_asm!(
        aapcs_saved!("mov x0, x8", "mov x1, x2", "mov x2, x3"; "{hook}"),
        "cbnz w9, 2f",
        aapcs_jump!("{original}"),
        "2:",
        "mov x0, x8",
        "ret",
        hook = sym on_submenu,
        original = sym SUBMENU_ORIGINAL,
    );
}

/// The longest element id compared with PhoeCord's (theirs are shorter than an inline id).
const DISPATCH_ID_MAX: usize = 64;

/// Whether the id at `id_ptr` (`id_len` bytes) is one of PhoeCord's server menu entries; when it
/// is, sends that entry's click for the server `guild` (1), else 0 and the dispatcher runs.
extern "C" fn on_dispatch(id_ptr: usize, id_len: usize, guild: u64) -> u32 {
    let Some(state) = STATE.get() else { return 0 };
    state.breaker.guard(
        &state.log,
        || 0,
        || {
            if id_len == 0 || id_len > DISPATCH_ID_MAX {
                return 0;
            }
            let mut id = [0u8; DISPATCH_ID_MAX];
            let id = &mut id[..id_len];
            if !ProcessMemory.read(id_ptr, id) {
                return 0;
            }
            // The submenu itself: it opens, nothing is sent.
            if layout::is_submenu_id(id) {
                return 1;
            }
            let slot = {
                let slots = state.slots.lock().unwrap_or_else(|e| e.into_inner());
                let ids: Vec<[u8; 16]> = slots.iter().map(|s| s.id).collect();
                layout::phoecord_entry(id, &ids).and_then(|i| slots.get(i).cloned())
            };
            let Some(slot) = slot else { return 0 };
            once(state, LOG_FIRST_CLICK, || {
                format!(
                    "context menu: first click ({}/{}, through the server menu's id dispatcher)",
                    slot.plugin, slot.entry
                )
            });
            if slot.menu != MenuKind::Server || !layout::plausible_user_id(guild) {
                once(state, LOG_NO_TARGET, || {
                    "context menu: a server menu click without the server's id; not sent".into()
                });
                return 1;
            }
            let click = MenuClick::Server { guild_id: guild };
            let sink = state.sink.clone();
            let _ = std::thread::Builder::new()
                .name("phoecord-menu-click".into())
                .spawn(move || sink.click(&slot.plugin, &slot.entry, click));
            1
        },
    )
}

#[cfg(windows)]
/// The detour on the server menu's submenu builder (Discord 2.0.x): hands the return slot
/// (`rcx`) and the opening record's element id (`r9`, and the fifth argument at `[rsp + 0x28]` at
/// the entry) to [`on_submenu`]. When that filled the slot (PhoeCord's submenu), it returns the
/// slot as the builder does; otherwise it jumps to the builder with every register and the stack as
/// they came. Alignment: four pushes and `0x28`.
#[unsafe(naked)]
unsafe extern "C" fn submenu_entry() {
    std::arch::naked_asm!(
        "push rcx",
        "push rdx",
        "push r8",
        "push r9",
        "sub rsp, 0x28",
        "mov rdx, r9",
        "mov r8, [rsp + 0x70]",
        "call {hook}",
        "add rsp, 0x28",
        "pop r9",
        "pop r8",
        "pop rdx",
        "pop rcx",
        "test eax, eax",
        "jnz 2f",
        "jmp qword ptr [rip + {original}]",
        "2:",
        "mov rax, rcx",
        "ret",
        hook = sym on_submenu,
        original = sym SUBMENU_ORIGINAL,
    );
}

/// Linux: the submenu builder takes its return slot in `rdi` and the opening record's element id
/// in `rcx` (pointer) and `r8` (length); a filled slot is returned in `rax`, as the builder does.
#[cfg(target_os = "linux")]
#[unsafe(naked)]
unsafe extern "C" fn submenu_entry() {
    std::arch::naked_asm!(
        sysv_saved!("mov rsi, rcx", "mov rdx, r8"; "{hook}"),
        "test eax, eax",
        "jnz 2f",
        "jmp qword ptr [rip + {original}]",
        "2:",
        "mov rax, rdi",
        "ret",
        hook = sym on_submenu,
        original = sym SUBMENU_ORIGINAL,
    );
}

/// The pointer of an empty `Vec` of records (never read: its capacity is 0, so the client's push
/// allocates before it writes, and frees nothing).
const EMPTY_VEC_PTR: usize = 0x10;

/// When the id at `id_ptr` (`id_len` bytes) is PhoeCord's submenu ([`layout::SUBMENU_ID`]): writes
/// a `Vec<Item>` (capacity, pointer, length) of PhoeCord's server menu entries to the return slot
/// `out` (1). Otherwise 0, and the client's builder runs.
extern "C" fn on_submenu(out: usize, id_ptr: usize, id_len: usize) -> u32 {
    let Some(state) = STATE.get() else { return 0 };
    state.breaker.guard(
        &state.log,
        || 0,
        || {
            if id_len != layout::SUBMENU_ID.len() {
                return 0;
            }
            let mut id = [0u8; layout::ID_MAX];
            let id = &mut id[..id_len];
            if !ProcessMemory.read(id_ptr, id) || !layout::is_submenu_id(id) {
                return 0;
            }
            // SAFETY: `out` is the builder's return slot, a `Vec<Item>` it would write whole: an
            // empty one goes there first, so the slot holds a valid Vec whatever follows.
            unsafe { (out as *mut [usize; 3]).write([0, EMPTY_VEC_PTR, 0]) };
            fill_submenu(state, out);
            1
        },
    )
}

/// Pushes PhoeCord's server menu entries into the empty `Vec<Item>` at `vec`: copies of the menu's
/// anchor record ([`State::server_template`]) with each entry's label and element id, none opening
/// a submenu. A click on one goes to the menu's id dispatcher ([`on_dispatch`]).
fn fill_submenu(state: &State, vec: usize) {
    let Some(menu) = state.menus.iter().find(|m| m.dispatched) else {
        return;
    };
    let template = state
        .server_template
        .lock()
        .ok()
        .and_then(|kept| kept.clone());
    let Some(template) = template.filter(|t| t.len() == menu.shape.size) else {
        return once(state, LOG_NO_TEMPLATE, || {
            "context menu: the server menu's PhoeCord submenu opened before its anchor was seen; empty"
                .into()
        });
    };
    let Ok(shown) = state.shown.try_read() else {
        return;
    };
    let click = MenuClick::Server { guild_id: 0 };
    let items: Vec<Vec<u8>> = shown
        .iter()
        .filter(|s| s.menu == menu.kind && offered(s, &click, false))
        .map(|slot| {
            let mut record = menu.shape.build(
                &template,
                (slot.rc, state.vtable),
                slot.label.as_ptr() as usize,
                slot.label.len(),
                &slot.id,
            );
            menu.shape.set_submenu(&mut record, false);
            record
        })
        .collect();
    let n = items.len();
    if menu.append == 0 {
        // No push helper (2.0.101441): a Vec of PhoeCord's own, from the client's allocator.
        if n > 0 && !client_vec(state, vec, menu.shape.size, &items) {
            return;
        }
    } else {
        // SAFETY: as in `append`: `menu.append` is the server menu's push helper `(vec, item)`,
        // copying the record from `item` (growing the Vec through the client's allocator first);
        // `vec` is a valid empty `Vec<Item>` in the builder's return slot, on the client's UI
        // thread.
        let push: unsafe extern "C" fn(usize, *const u8) =
            unsafe { std::mem::transmute(menu.append) };
        for record in &items {
            // SAFETY: see above; `record` is a complete record for the call.
            unsafe { push(vec, record.as_ptr()) };
        }
    }
    once(state, LOG_SUBMENU, || {
        format!("context menu: the server menu's PhoeCord submenu opened with {n} entr(y/ies)")
    });
}

/// The record alignment of the 2.0.x server menu's `Vec<Record>` (its grow passes 8).
const RECORD_ALIGN: usize = 8;

/// Writes to the empty `Vec<Record>` at `vec` a buffer from the client's allocator holding
/// `records` (each `size` bytes). Whether it did.
fn client_vec(state: &State, vec: usize, size: usize, records: &[Vec<u8>]) -> bool {
    let Some((alloc, _)) = state.alloc else {
        return false;
    };
    let Some(total) = records.len().checked_mul(size) else {
        return false;
    };
    // SAFETY: `alloc` is the client's `__rust_alloc(size, align) -> *mut u8` (`phoecord-sigs`'
    // `rust_alloc`), the allocator the client's own Vecs come from, so the client frees this
    // buffer as it frees its own.
    let alloc: unsafe extern "C" fn(usize, usize) -> *mut u8 =
        unsafe { std::mem::transmute(alloc) };
    // SAFETY: see above; `total` is non-zero (callers pass at least one record).
    let buf = unsafe { alloc(total, RECORD_ALIGN) };
    if buf.is_null() {
        return false;
    }
    for (i, record) in records.iter().enumerate() {
        // SAFETY: `buf` holds `records.len() * size` bytes; each record is `size` bytes.
        unsafe { std::ptr::copy_nonoverlapping(record.as_ptr(), buf.add(i * size), size) };
    }
    let n = records.len();
    // SAFETY: `vec` is a `Vec<Record>` (capacity, pointer, length) the caller owns on the client's
    // UI thread; it held no buffer, so nothing is leaked by replacing it.
    unsafe { (vec as *mut [usize; 3]).write([n, buf as usize, n]) };
    true
}

/// The detour on the 2.0.x server menu's record-to-item pass (2.0.101441, [`Records`]): hands
/// the records' `Vec` (`rdx`) to [`on_records`], then jumps to the pass with every register and
/// the stack as they came. Alignment: four pushes and `0x28`.
#[cfg(not(target_os = "macos"))]
#[unsafe(naked)]
unsafe extern "C" fn records_entry() {
    std::arch::naked_asm!(
        "push rcx",
        "push rdx",
        "push r8",
        "push r9",
        "sub rsp, 0x28",
        "mov rcx, rdx",
        "call {hook}",
        "add rsp, 0x28",
        "pop r9",
        "pop r8",
        "pop rdx",
        "pop rcx",
        "jmp qword ptr [rip + {original}]",
        hook = sym on_records,
        original = sym RECORDS_ORIGINAL,
    );
}

/// macOS: the record pass is not located on arm64 (2.0.101321 has a push helper); [`prepare`]
/// refuses a server menu that needs it before any detour goes in.
#[cfg(target_os = "macos")]
unsafe extern "C" fn records_entry() {}

extern "C" fn on_records(vec: usize) {
    let Some(state) = STATE.get() else { return };
    state
        .breaker
        .guard(&state.log, || (), || insert_record(state, vec));
}

/// Puts the "PhoeCord" record (a copy of "Mark As Read" that opens PhoeCord's submenu) into the
/// finished server menu records at `vec`, right after "Mark As Read": a new buffer from the
/// client's allocator with every record moved into it, the old one freed. Records holding one
/// of PhoeCord's ids already, or no anchor, are left as they are.
fn insert_record(state: &State, vec: usize) {
    let Some(menu) = state.menus.iter().find(|m| m.dispatched && m.append == 0) else {
        return;
    };
    let Some((alloc, dealloc)) = state.alloc else {
        return;
    };
    if already_appended(state, &menu.shape, vec) {
        return;
    }
    let Ok(shown) = state.shown.try_read() else {
        return once(state, LOG_BUSY, || {
            "context menu: the entry list was being refreshed; one frame without PhoeCord entries"
                .into()
        });
    };
    if !shown.iter().any(|s| s.menu == menu.kind) {
        return once(state, LOG_NO_ENTRIES, || {
            "context menu: the server menu was built, but no plugin has an entry for it (yet)"
                .into()
        });
    }
    drop(shown);
    let mem = ProcessMemory;
    let (Some(cap), Some(ptr), Some(len)) =
        (mem.word(vec), mem.word(vec + 8), mem.word(vec + 0x10))
    else {
        return once(state, LOG_READ, || {
            "context menu: the server menu's records are not readable".into()
        });
    };
    let shape = menu.shape;
    let size = shape.size;
    let mut template = [0u8; ITEM_MAX];
    let template = &mut template[..size];
    let Some(anchor) = (0..len.min(SCAN_MAX))
        .find(|&i| mem.read(ptr + i * size, template) && shape.id_of(template) == menu.anchor_id)
    else {
        // The pass also turns submenus' records into items ("Notification Settings", PhoeCord's
        // own): those have no anchor and pass through as they are.
        return;
    };
    if !layout::known_label_form(&shape, template) {
        return once(state, LOG_NO_IDS, || {
            format!(
                "context menu: the server menu's anchor label is in no known form ({:#04x}); its PhoeCord entries are left out",
                template[shape.label_ptr - 8]
            )
        });
    }
    if let Ok(mut kept) = state.server_template.lock() {
        *kept = Some(template.to_vec());
    }
    note_disabled_anchor(state, &shape, template);
    let Some(id) = layout::inline_id(layout::SUBMENU_ID) else {
        return;
    };
    let mut parent = shape.build(
        template,
        (0, 0),
        layout::SUBMENU_LABEL.as_ptr() as usize,
        layout::SUBMENU_LABEL.len(),
        &id,
    );
    shape.set_submenu(&mut parent, true);
    let (Some(after), Some(total)) = (
        len.checked_add(1),
        len.checked_add(1).and_then(|n| n.checked_mul(size)),
    ) else {
        return;
    };
    // SAFETY: `alloc` and `dealloc` are the client's `__rust_alloc(size, align)` and
    // `__rust_dealloc(ptr, size, align)` (`phoecord-sigs`' `rust_alloc`, `rust_dealloc`), the
    // allocator the records' Vec was grown with (alignment 8, its grow's).
    type Alloc = unsafe extern "C" fn(usize, usize) -> *mut u8;
    type Dealloc = unsafe extern "C" fn(usize, usize, usize);
    let (alloc, dealloc) = unsafe {
        (
            std::mem::transmute::<usize, Alloc>(alloc),
            std::mem::transmute::<usize, Dealloc>(dealloc),
        )
    };
    // SAFETY: see above; `total` is at least one record.
    let buf = unsafe { alloc(total, RECORD_ALIGN) };
    if buf.is_null() {
        return;
    }
    let head = (anchor + 1) * size;
    // SAFETY: `ptr` holds `len` records of `size` bytes (the Vec the pass was just entered with, on
    // this thread), `buf` holds `len + 1`; the records are moved (copied, the old buffer then
    // freed without dropping them), PhoeCord's goes between.
    unsafe {
        std::ptr::copy_nonoverlapping(ptr as *const u8, buf, head);
        std::ptr::copy_nonoverlapping(parent.as_ptr(), buf.add(head), size);
        std::ptr::copy_nonoverlapping(
            (ptr + head) as *const u8,
            buf.add(head + size),
            len * size - head,
        );
        if cap != 0 {
            dealloc(ptr, cap * size, RECORD_ALIGN);
        }
        (vec as *mut [usize; 3]).write([after, buf as usize, after]);
    }
    if menu.appends_said.fetch_add(1, Ordering::Relaxed) < APPENDS_SAID {
        (state.log)(&format!(
            "context menu: server menu: the PhoeCord submenu record put into its records after Mark As Read (length {len} -> {after})"
        ));
    }
}

extern "C" fn on_user(user: u64, guild: u64) {
    let Some(state) = STATE.get() else { return };
    state.breaker.guard(
        &state.log,
        || (),
        || {
            remember_user(user, guild);
            // The previous user menu got no entries: say once where its helper's pushes returned.
            if USER_PENDING.swap(true, Ordering::Relaxed)
                && let Ok(mut pushes) = USER_PUSHES.try_lock()
            {
                if !pushes.is_empty() {
                    let list = pushes.join(" ");
                    once(state, LOG_USER_MISS, || {
                        format!(
                            "context menu: a user menu got no entries; its helper's pushes (return:id): {list}"
                        )
                    });
                }
                pushes.clear();
            }
            once(state, LOG_FIRST_USER, || {
                format!(
                    "context menu: first user menu built (user id {}, server {})",
                    if USER.load(Ordering::Relaxed) != 0 {
                        "read"
                    } else {
                        "not an id"
                    },
                    if USER_GUILD.load(Ordering::Relaxed) != 0 {
                        "read"
                    } else {
                        "none"
                    }
                )
            });
        },
    );
}

/// Keeps the ids of the user menu being built; one that is not a snowflake (a DM has no server,
/// a pointer is not an id) is stored as none.
fn remember_user(user: u64, guild: u64) {
    let ok = layout::plausible_user_id;
    USER.store(if ok(user) { user } else { 0 }, Ordering::Relaxed);
    USER_GUILD.store(if ok(guild) { guild } else { 0 }, Ordering::Relaxed);
}

extern "C" fn on_build(ctx: usize, pair: usize) {
    let Some(state) = STATE.get() else { return };
    state.breaker.guard(
        &state.log,
        || (),
        || {
            once(state, LOG_FIRST_BUILD, || {
                "context menu: first message menu built".into()
            });
            let target = layout::read_target(ctx, |a| ProcessMemory.word(a));
            let (c, m) = target.map_or((0, 0), |t| (t.channel_id, t.message_id));
            if target.is_none() {
                once(state, LOG_NO_TARGET, || {
                    "context menu: the message menu's build context holds no channel/message ids"
                        .into()
                });
            }
            CHANNEL.store(c, Ordering::Relaxed);
            MESSAGE.store(m, Ordering::Relaxed);
            // The build call's third argument holds the chat pane's weak handle, which the
            // reply and edit commands of MessageClickActions need (2.4.18).
            if crate::hooks::message_command::shared().offer_pair(&ProcessMemory, pair) {
                once(state, LOG_PANE, || {
                    "message row clicks: chat pane found from a message menu's build".into()
                });
            }
        },
    );
}

/// Sends the message menu's build call at `site` through [`build_entry`]; returns where
/// [`build_entry`] goes on to (the build function, or its relocated opening).
///
/// # Safety
/// `site` must be the call of the message menu's build function in the client's code.
#[cfg(not(target_os = "macos"))]
unsafe fn hook_build(_set: &mut HookSet, site: usize, entry: usize) -> Result<usize, HookError> {
    // SAFETY: forwarded from the caller's contract.
    unsafe { redirect_call(site, entry) }
}

/// macOS arm64: a `bl` reaches ±128 MiB, so the build function the call at `site` enters is
/// detoured instead; its other caller (which converts the menu at once) passes through
/// [`on_build`] too, with the same message's context.
///
/// # Safety
/// `site` must be the `bl` of the message menu's build function in the client's code, whose
/// opening the detour engine can relocate.
#[cfg(target_os = "macos")]
unsafe fn hook_build(set: &mut HookSet, site: usize, entry: usize) -> Result<usize, HookError> {
    let builder = called_before(&ProcessMemory, site + 4)
        .ok_or_else(|| HookError::Detour(format!("the build call at {site:#x} is not a bl")))?;
    // SAFETY: forwarded from the caller's contract; `entry` ([`build_entry`] on macOS, where grow
    // mode is off) passes every argument register, `x8` and the stack on.
    let hook = unsafe { set.add(builder as *const (), entry as *const ()) }?;
    Ok(hook.original() as usize)
}

/// Detours the build function the call at `site` enters (every caller of it then goes through
/// `entry`, not only this call); returns its original, which `entry` calls. A grow-mode build's
/// message menu (2.0.101652): its builder has two callers, and the one `site` is in showed no sign
/// of running on a right click in the first live check.
///
/// # Safety
/// `site` must be the call (`call rel32`, or `call [rip + slot]` on Linux) of the message menu's
/// build function in the client's code, whose opening the detour engine can relocate.
#[cfg(not(target_os = "macos"))]
unsafe fn hook_builder(set: &mut HookSet, site: usize, entry: usize) -> Result<usize, HookError> {
    let builder = [5, 6]
        .into_iter()
        .find_map(|len| called_before(&ProcessMemory, site + len))
        .ok_or_else(|| {
            HookError::Detour(format!("the build call at {site:#x} is not a call to read"))
        })?;
    // SAFETY: forwarded from the caller's contract; `entry` ([`grow::build_entry_after`]) passes
    // every argument register and eight stack words on to the original.
    let hook = unsafe { set.add(builder as *const (), entry as *const ()) }?;
    Ok(hook.original() as usize)
}

/// macOS arm64: [`hook_build`] already detours the build function.
#[cfg(target_os = "macos")]
unsafe fn hook_builder(set: &mut HookSet, site: usize, entry: usize) -> Result<usize, HookError> {
    // SAFETY: forwarded from the caller's contract.
    unsafe { hook_build(set, site, entry) }
}

/// macOS arm64: the target of the `bl` that returns to `ret`, if that is what precedes it.
#[cfg(target_os = "macos")]
fn called_before(mem: &dyn Memory, ret: usize) -> Option<usize> {
    let mut b = [0u8; 4];
    if !mem.read(ret.checked_sub(4)?, &mut b) {
        return None;
    }
    let word = u32::from_le_bytes(b);
    if word & 0xFC00_0000 != 0x9400_0000 {
        return None;
    }
    // imm26, sign-extended, in words.
    let off = (((word & 0x03FF_FFFF) << 6) as i32 >> 4) as isize;
    (ret - 4).checked_add_signed(off)
}

/// The target of the `call rel32` that returns to `ret`, if that is what precedes it.
#[cfg(not(target_os = "macos"))]
fn called_before(mem: &dyn Memory, ret: usize) -> Option<usize> {
    let mut b = [0u8; 6];
    if !mem.read(ret.checked_sub(6)?, &mut b) {
        return None;
    }
    let rel = |r: &[u8]| i32::from_le_bytes([r[0], r[1], r[2], r[3]]) as isize;
    match b {
        [_, 0xE8, ..] => ret.checked_add_signed(rel(&b[2..])),
        // `call [rip + slot]`, as Linux calls (3.4.4): the function in the slot.
        [0xFF, 0x15, ..] => mem.word(ret.checked_add_signed(rel(&b[2..]))?),
        _ => None,
    }
}

/// After helper copy `helper` appended a record to `vec`, called from `ret`.
extern "C" fn on_pushed(helper: u32, vec: usize, ret: usize) {
    let Some(state) = STATE.get() else { return };
    let hidden = state.breaker.guard(
        &state.log,
        || false,
        || hide_deleted(state, helper as usize, vec, ret),
    );
    if hidden {
        return;
    }
    // Diagnostics, once: what the first push of the message menu's helper looked like (the
    // anchor is matched by this return address or by the record's id).
    if let Some(message) = state
        .menus
        .iter()
        .find(|m| m.kind == MenuKind::Message && m.helper == helper as usize)
    {
        // The ids of the first pushes, to tell a missing anchor from a missing entry list.
        static SEEN: Mutex<Vec<String>> = Mutex::new(Vec::new());
        const SEEN_MAX: usize = 24;
        if LOGGED.load(Ordering::Relaxed) & LOG_NO_ANCHOR == 0
            && let Ok(mut seen) = SEEN.try_lock()
            && seen.len() < SEEN_MAX
        {
            seen.push(format!(
                "{}:{}",
                super::rva_text(ret),
                last_record_id(&message.shape, vec).unwrap_or_else(|| "-".into())
            ));
            if seen.len() == SEEN_MAX {
                let list = seen.join(" ");
                once(state, LOG_NO_ANCHOR, || {
                    format!("context menu: the message helper's first pushes (return:id): {list}")
                });
            }
        }
        once(state, LOG_FIRST_PUSH, || {
            format!(
                "context menu: first push through the message menu's helper (return {}, record id {:?}; anchor {} / {:?})",
                super::rva_text(ret),
                last_record_id(&message.shape, vec),
                super::rva_text(message.after_anchor),
                message.anchor_id
            )
        });
    }
    if USER_PENDING.load(Ordering::Relaxed)
        && LOGGED.load(Ordering::Relaxed) & LOG_USER_MISS == 0
        && let Some(user) = state
            .menus
            .iter()
            .find(|m| m.kind == MenuKind::User && m.helper == helper as usize)
        && let Ok(mut pushes) = USER_PUSHES.try_lock()
        && pushes.len() < USER_PUSHES_MAX
    {
        pushes.push(format!(
            "{}:{}",
            super::rva_text(ret),
            last_record_id(&user.shape, vec).unwrap_or_else(|| "-".into())
        ));
    }
    let Some(menu) = state.menus.iter().find(|m| {
        if m.helper != helper as usize {
            return false;
        }
        // Where the anchor's push is known by its return address, only that push counts: 2.0.x
        // copies a finished menu record by record into a fresh Vec through the same helper
        // (0x147402650 on 2.0.101321, dropping doubled separators), and matching the anchor's id
        // there appended PhoeCord's entries a second time, before the copy of the first ones.
        // The id is for builds where the return address is unknown (a shared push tail).
        if m.after_anchor != 0 {
            return m.after_anchor == ret;
        }
        m.anchor_id
            .is_some_and(|id| last_record_id(&m.shape, vec).as_deref() == Some(id))
    }) else {
        // Discord 2.0.x flattens the menu's sections: a separator record is pushed, then the
        // section's items are copied in with `Vec::extend`, so the anchor's own record never
        // passes the helper. At a separator's push, the section before it is complete. Only for a
        // menu whose anchor has never been seen at its own push: one path per menu, never both
        // (live on 2.0.101321 the server menu's anchor passes the helper, and appending at a
        // separator too doubled its entries and shifted its hover by their count).
        // The user menu's section fallback is per build: a menu whose anchor push comes (a DM)
        // and one whose does not (the friends list) are both built by the one builder; once a
        // build has its entries (`USER_PENDING` cleared), its later separators are left alone.
        if let Some(menu) = state.menus.iter().find(|m| {
            m.helper == helper as usize
                && m.anchor_id.is_some()
                && if m.kind == MenuKind::User {
                    USER_PENDING.load(Ordering::Relaxed)
                } else {
                    !m.anchor_pushed.load(Ordering::Relaxed)
                }
        }) {
            state
                .breaker
                .guard(&state.log, || (), || before_separator(state, menu, vec));
        }
        return;
    };
    menu.anchor_pushed.store(true, Ordering::Relaxed);
    if menu.kind == MenuKind::User {
        USER_PENDING.store(false, Ordering::Relaxed);
    }
    state
        .breaker
        .guard(&state.log, || (), || append(state, menu, vec));
}

thread_local! {
    /// Set while [`before_separator`] moves a separator: its own pushes are not looked at again.
    static MOVING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The longest section looked through for the anchor.
const SECTION_MAX: usize = 64;

/// When the record just pushed into `vec` is a section separator (no element id) and the section
/// before it holds `menu`'s anchor id: takes the separator off, appends PhoeCord's entries at the
/// end of that section, and puts the separator back after them. Every record keeps its bytes:
/// the client's records are only ever moved (copied, then forgotten), as Rust moves them.
fn before_separator(state: &State, menu: &Menu, vec: usize) {
    let Some(anchor) = menu.anchor_id else { return };
    if MOVING.with(std::cell::Cell::get) {
        return;
    }
    let mem = ProcessMemory;
    let shape = menu.shape;
    let size = shape.size;
    let (Some(ptr), Some(len)) = (mem.word(vec + 8), mem.word(vec + 0x10)) else {
        return;
    };
    if len < 2 {
        return;
    }
    let record_at = |i: usize| ptr + i * size;
    let mut separator = [0u8; ITEM_MAX];
    let separator = &mut separator[..size];
    if !mem.read(record_at(len - 1), separator) || shape.id_of(separator).is_some() {
        return;
    }
    // One of PhoeCord's submenu rows keeps its id elsewhere: it is no separator.
    if state
        .submenu
        .is_some_and(|s| s.size == size && s.id_of(separator).is_some())
    {
        return;
    }
    let kind = &separator[..8];
    let mut record = [0u8; ITEM_MAX];
    let record = &mut record[..size];
    let mut found = None;
    for i in (len.saturating_sub(1 + SECTION_MAX)..len - 1).rev() {
        if !mem.read(record_at(i), record) {
            return;
        }
        if shape.id_of(record).is_none() && record[..8] == *kind {
            break;
        }
        if shape.id_of(record) == Some(anchor) {
            found = Some(i);
            break;
        }
    }
    let Some(anchor_at) = found else {
        return;
    };
    // The section's records may have been copied in with PhoeCord's own entries already among
    // them (appended right after the anchor's push, then moved here by `extend`).
    if already_appended(state, &shape, vec) {
        return;
    }
    once(state, LOG_SECTION, || {
        format!(
            "context menu: the {} menu's anchor {anchor:?} is in a flattened section; PhoeCord's entries go at its end",
            menu.kind.name()
        )
    });
    // SAFETY: `vec` is the client's `Vec<Item>` the helper was just called with on this thread;
    // its last record is the separator just copied in. The length goes down by one, so the
    // separator's bytes (kept in `separator`) are no longer the Vec's; `append` then pushes
    // PhoeCord's records through the client's own helper (which may grow the Vec), and the
    // separator is pushed back last, moved, not dropped.
    unsafe { *((vec + 0x10) as *mut usize) = len - 1 };
    MOVING.with(|m| m.set(true));
    append_from(state, menu, vec, Some(anchor_at));
    if menu.kind == MenuKind::User {
        USER_PENDING.store(false, Ordering::Relaxed);
    }
    // SAFETY: as in `append`: `menu.append` is the push helper `(vec, item)` copying `size`
    // bytes from `item`.
    let push: unsafe extern "C" fn(usize, *const u8) = unsafe { std::mem::transmute(menu.append) };
    unsafe { push(vec, separator.as_ptr()) };
    MOVING.with(|m| m.set(false));
}

/// The element id of the record the append helper just put last in `vec` (`Vec<Item>`:
/// capacity, pointer, length), when it is an inline one.
fn last_record_id(shape: &layout::RecordShape, vec: usize) -> Option<String> {
    let mem = ProcessMemory;
    let (ptr, len) = (mem.word(vec + 8)?, mem.word(vec + 0x10)?);
    let at = ptr.checked_add(len.checked_sub(1)?.checked_mul(shape.size)?)?;
    let mut record = [0u8; ITEM_MAX];
    let record = &mut record[..shape.size];
    if !mem.read(at, record) {
        return None;
    }
    shape.id_of(record).map(str::to_owned)
}

/// When the message menu's build function just appended to `vec` one of the actions a deleted
/// message leaves out, and its message is one MessageLogger keeps after its deletion: takes the
/// record out again. Whether it did.
fn hide_deleted(state: &State, helper: usize, vec: usize, ret: usize) -> bool {
    let Some((index, hide)) = state.hide else {
        return false;
    };
    let message = MESSAGE.load(Ordering::Relaxed);
    if helper != index || message == 0 || !(hide.deleted)(message) || !in_builder(ret) {
        return false;
    }
    let mem = ProcessMemory;
    let (Some(ptr), Some(len)) = (mem.word(vec + 8), mem.word(vec + 0x10)) else {
        return false;
    };
    let Some(at) = len
        .checked_sub(1)
        .and_then(|last| last.checked_mul(state.item_size))
        .and_then(|off| ptr.checked_add(off))
    else {
        return false;
    };
    let mut record = [0u8; ITEM_MAX];
    let record = &mut record[..state.item_size];
    if !mem.read(at, record) || !layout::hidden_when_deleted(record) {
        return false;
    }
    // SAFETY: `vec` is the client's `Vec<Item>` (capacity, pointer, length) the append helper was
    // just called with on this thread, and `at` its last record, which the helper copied in. The
    // length goes down first, so the record is no longer the Vec's; then the client's drop glue for
    // that record type (`found::MenuItemDrop`, the one the helper's own cleanup calls on a record)
    // drops it in place, once. The bytes stay in the Vec's spare capacity, never read again.
    unsafe {
        *((vec + 0x10) as *mut usize) = len - 1;
        let drop: unsafe extern "C" fn(usize) = std::mem::transmute(hide.drop);
        drop(at);
    }
    true
}

/// Linux has no unwind-table lookup here yet: a deleted message's menu keeps its actions.
#[cfg(not(windows))]
fn in_builder(_ret: usize) -> bool {
    false
}

/// Whether `ret` is inside the message menu's build function (the helper is shared with other
/// menus and lists), by the image's unwind table.
#[cfg(windows)]
fn in_builder(ret: usize) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::RtlLookupFunctionEntry;
    let builder = BUILDER.load(Ordering::Acquire);
    if builder == 0 {
        return false;
    }
    let mut base = 0u64;
    // SAFETY: a lookup in the loaded modules' function tables; `ret` is an address in the client's
    // code, `base` receives the module's base, no history table.
    let entry = unsafe { RtlLookupFunctionEntry(ret as u64, &mut base, std::ptr::null_mut()) };
    // SAFETY: a non-null result points at the module's `RUNTIME_FUNCTION` for `ret`.
    !entry.is_null() && base as usize + unsafe { (*entry).BeginAddress } as usize == builder
}

/// The ids of `menu` from its anchor record (`template`), as the click its entries will send.
fn click_of(menu: &Menu, template: &[u8]) -> Option<MenuClick> {
    if menu.dispatched {
        // The server's id comes with the click, from the dispatcher's arguments.
        return Some(MenuClick::Server { guild_id: 0 });
    }
    if menu.kind == MenuKind::User && menu.closure.is_none() {
        let (user, guild) = (
            USER.load(Ordering::Relaxed),
            USER_GUILD.load(Ordering::Relaxed),
        );
        return (user != 0).then_some(MenuClick::User {
            user_id: user,
            guild_id: (guild != 0).then_some(guild),
            channel_id: None,
        });
    }
    let Some(offsets) = &menu.closure else {
        let (c, m) = (
            CHANNEL.load(Ordering::Relaxed),
            MESSAGE.load(Ordering::Relaxed),
        );
        return (c != 0 && m != 0).then_some(MenuClick::Message {
            channel_id: c,
            message_id: m,
        });
    };
    let rc = usize::from_le_bytes(
        template[layout::HANDLER_RC..layout::HANDLER_RC + 8]
            .try_into()
            .ok()?,
    );
    let ids = layout::read_closure(rc, offsets, |a| ProcessMemory.word(a));
    match menu.kind {
        MenuKind::User => Some(MenuClick::User {
            user_id: ids.user?,
            guild_id: ids.guild,
            channel_id: ids.channel,
        }),
        MenuKind::Channel => Some(MenuClick::Channel {
            channel_id: ids.channel?,
            guild_id: ids.guild,
        }),
        MenuKind::Server => Some(MenuClick::Server {
            guild_id: ids.guild?,
        }),
        _ => None,
    }
}

/// Whether `slot` belongs in the menu of `click`: PinDMs shows the lines of
/// `pin_dms::menu_lines` (Vencord's "Pin DMs" submenu: one where `grouped`, the build's
/// Submenu record known, flat and shorter otherwise),
/// PermissionsViewer's user entry needs a server (Vencord adds it only with a `guildId`), and
/// some entries fit only some messages or channels ([`super::menu_gate`]), and a message entry may
/// declare a condition ([`MenuWhen`]).
fn offered(slot: &Slot, click: &MenuClick, grouped: bool) -> bool {
    let target = match click {
        MenuClick::Message { message_id, .. } => Some(*message_id),
        MenuClick::Channel { channel_id, .. } => Some(*channel_id),
        _ => None,
    };
    // Only a message menu has conditions ([`MenuWhen`]).
    let when = match click {
        MenuClick::Message { .. } => slot.when,
        _ => MenuWhen::Always,
    };
    if let Some(target) = target
        && !super::menu_gate::applies(&slot.plugin, &slot.entry, when, target)
    {
        return false;
    }
    match click {
        MenuClick::User { guild_id: None, .. } if slot.plugin == permissions_viewer::PLUGIN_ID => {
            false
        }
        MenuClick::User {
            user_id,
            guild_id,
            channel_id,
        } if slot.plugin == pin_dms::PLUGIN_ID => {
            // In a submenu PinDMs offers more of its categories than in the flat menu, which
            // Phoenix does not scroll.
            let categories = if grouped {
                pin_dms::MENU_CATEGORIES
            } else {
                pin_dms::FLAT_CATEGORIES
            };
            pin_dms::shared_pins().shows_in(
                &slot.entry,
                *user_id,
                *guild_id,
                *channel_id,
                categories,
            )
        }
        _ => true,
    }
}

/// Says what PinDMs' entry in the user menu went by, once for each change (a menu is built on
/// every frame).
fn log_pin_menu(state: &State, click: &MenuClick) {
    static SAID: Mutex<Option<(u64, Option<u64>, bool)>> = Mutex::new(None);
    let MenuClick::User {
        user_id,
        guild_id: None,
        channel_id,
    } = *click
    else {
        return;
    };
    let (channel, pinned) = pin_dms::shared_pins().menu_state(user_id, channel_id);
    let now = Some((user_id, channel, pinned));
    let Ok(mut said) = SAID.lock() else { return };
    if *said != now {
        *said = now;
        let channel = channel.map_or_else(|| "an unknown DM".to_string(), |c| c.to_string());
        (state.log)(&format!("pin_dms: menu for {channel}: pinned={pinned}"));
    }
}

/// The most records [`already_appended`] looks through (a menu has a few dozen).
const SCAN_MAX: usize = 256;

/// Whether a record in `vec` already carries one of PhoeCord's element ids: its entries were
/// appended to this menu build already (by the anchor's push, at a separator, or copied in with a
/// section), so none are appended again.
fn already_appended(state: &State, shape: &layout::RecordShape, vec: usize) -> bool {
    let mem = ProcessMemory;
    let (Some(ptr), Some(len)) = (mem.word(vec + 8), mem.word(vec + 0x10)) else {
        return false;
    };
    let mut record = [0u8; ITEM_MAX];
    let record = &mut record[..shape.size];
    // A submenu row PhoeCord made keeps its id where a Submenu record does.
    let submenu = state
        .submenu
        .filter(|s| s.size == shape.size && shape.handler.is_some());
    let seen = (0..len.min(SCAN_MAX)).any(|i| {
        mem.read(ptr + i * shape.size, record)
            && (shape.id_of(record).is_some_and(layout::is_phoecord_id)
                || submenu
                    .and_then(|s| s.id_of(record))
                    .is_some_and(layout::is_phoecord_id))
    });
    if seen {
        once(state, LOG_DUPLICATE, || {
            "context menu: PhoeCord's entries are already in this menu; not appended again".into()
        });
    }
    seen
}

fn append(state: &State, menu: &Menu, vec: usize) {
    append_from(state, menu, vec, None);
}

/// Appends PhoeCord's entries to `vec`, each a copy of the record at `template_at` (the anchor),
/// or of the last record when `None`, so they take its row height and layout.
fn append_from(state: &State, menu: &Menu, vec: usize, template_at: Option<usize>) {
    if already_appended(state, &menu.shape, vec) {
        return;
    }
    // A frame never waits for `refresh`: with the list being replaced, this frame shows none.
    let Ok(shown) = state.shown.try_read() else {
        return once(state, LOG_BUSY, || {
            "context menu: the entry list was being refreshed; one frame without PhoeCord entries"
                .into()
        });
    };
    if !shown.iter().any(|s| s.menu == menu.kind) {
        return once(state, LOG_NO_ENTRIES, || {
            format!(
                "context menu: the {} menu's anchor was seen, but no plugin has an entry for it (yet)",
                menu.kind.name()
            )
        });
    }
    let mem = ProcessMemory;
    let (Some(ptr), Some(len)) = (mem.word(vec + 8), mem.word(vec + 0x10)) else {
        return once(state, LOG_READ, || {
            "context menu: the entry Vec is not readable".into()
        });
    };
    let shape = menu.shape;
    let size = shape.size;
    let mut template = [0u8; ITEM_MAX];
    let template = &mut template[..size];
    let at = template_at.unwrap_or(len.wrapping_sub(1));
    if len == 0 || at >= len || !mem.read(ptr + at * size, template) {
        return once(state, LOG_READ, || {
            "context menu: the native entry record is not readable".into()
        });
    }
    // On the 2.0.x server menu PhoeCord's label is written whole in the `SharedString`'s static
    // form, whose drop frees nothing (the native labels there are inline, seen live on
    // 2.0.101321). A template whose label is not a compact `SharedString` at all is a record laid
    // out otherwise: nothing is appended to it.
    if menu.dispatched && !layout::known_label_form(&shape, template) {
        return once(state, LOG_NO_IDS, || {
            format!(
                "context menu: the {} menu's anchor label is in no known form ({:#04x}); its PhoeCord entries are left out",
                menu.kind.name(),
                template[shape.label_ptr - 8]
            )
        });
    }
    let Some(click) = click_of(menu, template) else {
        return once(state, LOG_NO_IDS, || {
            format!(
                "context menu: the {} menu's anchor holds no ids; its PhoeCord entries are left out",
                menu.kind.name()
            )
        });
    };
    if !menu.dispatched
        && let Ok(mut current) = state.current.lock()
    {
        current[kind_index(menu.kind)] = Some(click);
    }
    // SAFETY: `menu.append` is the append helper `push(vec: &mut Vec<Item>, item: *const Item)`,
    // which copies `item_size` bytes from `item` (growing the Vec through the client's allocator
    // first when it is full); when it is detoured, a call from here matches no anchor and passes
    // through. `vec` is the Vec the anchor's call was just entered with, on this thread.
    let push: unsafe extern "C" fn(usize, *const u8) = unsafe { std::mem::transmute(menu.append) };
    // The ids come from the anchor's record; the look from a plain entry, where there is one.
    let mut plain = [0u8; ITEM_MAX];
    let plain = &mut plain[..size];
    let look: &[u8] = if menu.kind == MenuKind::User
        && (0..len.min(64)).any(|i| {
            mem.read(ptr + i * size, plain)
                && shape
                    .id_of(plain)
                    .is_some_and(|id| layout::PLAIN_USER_ENTRIES.contains(&id))
        }) {
        plain
    } else {
        template
    };
    if shown.iter().any(|s| s.plugin == pin_dms::PLUGIN_ID) {
        log_pin_menu(state, &click);
    }
    let mut n = 0;
    if menu.dispatched {
        // Discord 2.0.x's server menu: one "PhoeCord" record that opens a submenu, as the menu's
        // own "Notification Settings" does; its items are filled when it opens ([`on_submenu`]),
        // as copies of this anchor.
        if let Ok(mut kept) = state.server_template.lock() {
            *kept = Some(template.to_vec());
        }
        note_disabled_anchor(state, &shape, template);
        let Some(id) = layout::inline_id(layout::SUBMENU_ID) else {
            return;
        };
        let mut parent = shape.build(
            template,
            (0, 0),
            layout::SUBMENU_LABEL.as_ptr() as usize,
            layout::SUBMENU_LABEL.len(),
            &id,
        );
        shape.set_submenu(&mut parent, true);
        // SAFETY: as below; `parent` is a complete record on our stack for the call.
        unsafe { push(vec, parent.as_ptr()) };
        n = 1;
    }
    // A group of entries ("Pin DMs › …") is one row that opens a submenu of its own, where this
    // build's Submenu record is known and the copied entry is a plain Action; flat otherwise.
    let sub = state
        .submenu
        .filter(|s| !menu.dispatched && s.is_action(look));
    if !menu.dispatched && state.submenu.is_some() && sub.is_none() {
        once(state, LOG_GROUP_FLAT, || {
            format!(
                "context menu: the {} menu's copied entry is not an Action record; its grouped entries stay flat",
                menu.kind.name()
            )
        });
    }
    let entries: Vec<&Arc<Slot>> = shown
        .iter()
        .filter(|s| !menu.dispatched && s.menu == menu.kind && offered(s, &click, sub.is_some()))
        .collect();
    let rows = if sub.is_some() {
        let labels: Vec<&'static str> = entries.iter().map(|s| s.label).collect();
        layout::rows(&labels)
    } else {
        (0..entries.len()).map(layout::Row::Entry).collect()
    };
    if rows
        .iter()
        .any(|r| matches!(r, layout::Row::Submenu { .. }))
        && let Ok(mut looks) = state.group_look.lock()
    {
        looks[kind_index(menu.kind)] = Some(look.to_vec());
    }
    for row in rows {
        let records = match row {
            layout::Row::Entry(i) => vec![entry_record(
                state,
                menu,
                look,
                entries[i],
                entries[i].label,
            )],
            layout::Row::Submenu {
                group,
                entries: items,
            } => {
                let icon = entries[items[0]].icon;
                match sub.and_then(|s| group_row(state, menu.kind, &s, look, group, icon)) {
                    Some(record) => vec![record],
                    // No row (too many groups): the group's entries flat, as before.
                    None => items
                        .iter()
                        .map(|&i| entry_record(state, menu, look, entries[i], entries[i].label))
                        .collect(),
                }
            }
        };
        for record in &records {
            // SAFETY: see above; `record` is a complete record of the menu's size for the call.
            unsafe { push(vec, record.as_ptr()) };
            n += 1;
        }
    }
    if menu.appends_said.fetch_add(1, Ordering::Relaxed) < APPENDS_SAID {
        let after = mem.word(vec + 0x10).unwrap_or(0);
        let path = if menu.grow.is_some() {
            "into the built Vec (moved after its anchor next)"
        } else if template_at.is_some() {
            "at a separator"
        } else {
            "at the anchor's push"
        };
        // The element ids of what the Vec holds now, from its (possibly moved) buffer.
        let ids: Vec<String> = mem
            .word(vec + 8)
            .map(|now| {
                let mut record = [0u8; ITEM_MAX];
                let record = &mut record[..size];
                (0..after.min(40))
                    .map(|i| {
                        if mem.read(now + i * size, record) {
                            shape.id_of(record).unwrap_or("-").to_owned()
                        } else {
                            "?".to_owned()
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        (state.log)(&format!(
            "context menu: {} menu: {n} entr(y/ies) appended {path} into Vec {vec:#x} (length {len} -> {after}) [{}]",
            menu.kind.name(),
            ids.join(" ")
        ));
    }
    let bit = 1 << kind_index(menu.kind);
    if APPENDED.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
        // The labels of the section the entries went into, to tell a wrong anchor from a right one.
        let labels: Vec<String> = (0..len.min(24))
            .map(|i| record_label(&shape, ptr + i * size).unwrap_or_else(|| "-".into()))
            .collect();
        (state.log)(&format!(
            "context menu: {n} PhoeCord entr(y/ies) appended to a {} menu section [{}]",
            menu.kind.name(),
            labels.join(" | ")
        ));
    }
}

/// PhoeCord's record for `slot` in `menu`: a copy of `look` with the slot's handler, `label` (its
/// whole label, or its own text in a submenu) and element id, and its own icon or none, never the
/// copied entry's (issue #497; only the 0x210 records have the field located, the 2.0.x server
/// menu's are of another type).
fn entry_record(
    state: &State,
    menu: &Menu,
    look: &[u8],
    slot: &Slot,
    label: &'static str,
) -> Vec<u8> {
    let mut record = menu.shape.build(
        look,
        (slot.rc, state.vtable),
        label.as_ptr() as usize,
        label.len(),
        &slot.id,
    );
    if !menu.dispatched
        && let Some(icons) = &state.icons
    {
        layout::write_icon(&mut record, icons.field, slot.icon.unwrap_or(icons.none));
    }
    record
}

/// The submenu row of the group `name` in a `kind` menu: a Submenu record made from `look` (a
/// plain Action) with the group's name as its label, `icon` (its first entry's) and the group's
/// builder, whose call fills the submenu ([`build_group`]). `None` when no row can be made: the
/// caller appends the group's entries flat.
fn group_row(
    state: &State,
    kind: MenuKind,
    shape: &layout::SubmenuShape,
    look: &[u8],
    name: &'static str,
    icon: Option<u16>,
) -> Option<Vec<u8>> {
    let group = {
        let mut groups = state.groups.lock().unwrap_or_else(|e| e.into_inner());
        match groups.iter().find(|g| g.menu == kind && g.name == name) {
            Some(g) => g.clone(),
            None if groups.len() >= MAX_GROUPS => {
                once(state, LOG_GROUP_CUT, || {
                    format!(
                        "context menu: more than {MAX_GROUPS} submenu rows made; \"{name}\" stays flat"
                    )
                });
                return None;
            }
            None => {
                let index = groups.len();
                let id = layout::inline_id(&layout::group_id(index))?;
                let rc: &'static mut [u64; 4] =
                    Box::leak(Box::new([1 << 40, 1 << 40, index as u64, 0]));
                let g = Arc::new(Group {
                    menu: kind,
                    name,
                    index,
                    rc: rc.as_ptr() as usize,
                    id,
                });
                groups.push(g.clone());
                g
            }
        }
    };
    let icon = state.icons.as_ref().map(|i| icon.unwrap_or(i.none));
    let record = shape.build(
        look,
        (group.rc, state.group_vtable),
        (name.as_ptr() as usize, name.len()),
        &group.id,
        icon,
    );
    if record.is_some() {
        once(state, LOG_GROUP_ROW, || {
            format!(
                "context menu: {} menu: the entries of \"{name}\" are one submenu row (id {})",
                kind.name(),
                layout::group_id(group.index)
            )
        });
    }
    record
}

/// The call slots of a submenu row's builder (`Rc<dyn Fn() -> Vec<MenuItem>>`): the return slot
/// `out` and `self` (the value in the group's `RcBox`), as the client's own builders take them
/// ("Add to Group" on 2.0.101321: `rcx` the out Vec, `rdx` its closure). An empty Vec goes into
/// `out` first, then the group's entries are pushed into it through the menu's own push helper.
extern "C" fn build_group(out: usize, value: usize) -> usize {
    // SAFETY: `out` is the builder's return slot, a `Vec<MenuItem>` the client reads after the
    // call: an empty one goes there first, so the slot holds a valid Vec whatever follows.
    unsafe { (out as *mut [usize; 3]).write([0, EMPTY_VEC_PTR, 0]) };
    if let Some(state) = STATE.get() {
        state
            .breaker
            .guard(&state.log, || (), || fill_group(state, out, value));
    }
    out
}

/// Pushes the entries of the group whose builder value is at `value` into the empty
/// `Vec<MenuItem>` at `out`: copies of the menu's plain entry with each entry's own text (the
/// label past the group's name), handler and icon, at most [`layout::SUBMENU_MAX`].
fn fill_group(state: &State, out: usize, value: usize) {
    let group = {
        let groups = state.groups.lock().unwrap_or_else(|e| e.into_inner());
        groups.iter().find(|g| g.rc + 0x10 == value).cloned()
    };
    let Some(group) = group else {
        return once(state, LOG_GROUP_EMPTY, || {
            "context menu: a submenu builder was called with a value that is no group of PhoeCord's; empty".into()
        });
    };
    let Some(menu) = state
        .menus
        .iter()
        .find(|m| m.kind == group.menu && !m.dispatched && m.append != 0)
    else {
        return;
    };
    let kind = kind_index(group.menu);
    let look = state.group_look.lock().ok().and_then(|l| l[kind].clone());
    let click = state.current.lock().ok().and_then(|c| c[kind]);
    let (Some(look), Some(click)) = (look.filter(|l| l.len() == menu.shape.size), click) else {
        return once(state, LOG_GROUP_EMPTY, || {
            format!(
                "context menu: the submenu \"{}\" opened before its menu was seen; empty",
                group.name
            )
        });
    };
    let Ok(shown) = state.shown.try_read() else {
        return;
    };
    let items: Vec<(Arc<Slot>, &'static str)> = shown
        .iter()
        .filter(|s| s.menu == group.menu && offered(s, &click, true))
        .filter_map(|s| {
            let (name, own) = layout::group_of(s.label)?;
            (name == group.name).then(|| (s.clone(), own))
        })
        .collect();
    drop(shown);
    if items.len() > layout::SUBMENU_MAX {
        once(state, LOG_GROUP_CUT, || {
            format!(
                "context menu: the submenu \"{}\" has {} entries; the first {} are shown",
                group.name,
                items.len(),
                layout::SUBMENU_MAX
            )
        });
    }
    // SAFETY: `menu.append` is the menu's push helper `push(vec: &mut Vec<MenuItem>, item)`, which
    // copies one record from `item` (growing the Vec through the client's allocator first); `out`
    // holds a valid empty `Vec<MenuItem>`, on the client's UI thread, which calls the builder.
    let push: unsafe extern "C" fn(usize, *const u8) = unsafe { std::mem::transmute(menu.append) };
    let mut n = 0;
    for (slot, own) in items.iter().take(layout::SUBMENU_MAX) {
        let record = entry_record(state, menu, &look, slot, own);
        // SAFETY: see above; `record` is a complete record of the menu's size.
        unsafe { push(out, record.as_ptr()) };
        n += 1;
    }
    once(state, LOG_GROUP_OPEN, || {
        format!(
            "context menu: {} menu: the submenu \"{}\" opened with {n} entr(y/ies)",
            group.menu.name(),
            group.name
        )
    });
}

/// The label of the record at `at`, when it has a readable one.
fn record_label(shape: &layout::RecordShape, at: usize) -> Option<String> {
    let mem = ProcessMemory;
    let (p, n) = (
        mem.word(at + shape.label_ptr)?,
        mem.word(at + shape.label_len)?,
    );
    if n == 0 || n > 80 {
        return None;
    }
    let mut b = vec![0u8; n];
    if !mem.read(p, &mut b) {
        return None;
    }
    // A record that is not a labelled item (the message menu's first one has no id) holds other
    // words where a label would be: shown as "-", not as the bytes they point at.
    String::from_utf8(b)
        .ok()
        .filter(|s| !s.chars().any(char::is_control))
}

/// Drop of the handler value: nothing to free (it lives in PhoeCord's `RcBox`).
extern "C" fn noop_drop(_value: usize) {}

/// The handler's call slots: `Fn(&ClickEvent, &mut Window, &mut App)` with `self` (the value in
/// PhoeCord's `RcBox`: the slot index) first.
extern "C" fn on_click(value: *const u64, _event: usize, window: usize, _app: usize) {
    let Some(state) = STATE.get() else { return };
    state.breaker.guard(
        &state.log,
        || (),
        || {
            // SAFETY: the client calls this with `self` = the value of an `RcBox` PhoeCord made in
            // `refresh` (leaked, so always valid); its first word is the slot index.
            let index = unsafe { *value } as usize;
            let slot = {
                let slots = state.slots.lock().unwrap_or_else(|e| e.into_inner());
                slots.get(index).cloned()
            };
            let Some(slot) = slot else { return };
            once(state, LOG_FIRST_CLICK, || {
                format!("context menu: first click ({}/{})", slot.plugin, slot.entry)
            });
            let click = state
                .current
                .lock()
                .ok()
                .and_then(|c| c[kind_index(slot.menu)]);
            let Some(click) = click else {
                return once(state, LOG_NO_TARGET, || {
                    "context menu: a click without the menu's ids; not sent".into()
                });
            };
            // PinDMs: the pin applies to PhoeCord's own pins here, so the client's next draw of
            // the DM list has it; the plugin (in the proxy) writes the store a moment later.
            // Nothing of the client's is touched from this handler (it crashed, 2026-12-10).
            if let MenuClick::User {
                user_id,
                guild_id,
                channel_id,
            } = click
                && slot.plugin == pin_dms::PLUGIN_ID
            {
                pin_dms::shared_pins().click_now(&slot.entry, user_id, guild_id, channel_id);
            }
            let sink = state.sink.clone();
            let _ = std::thread::Builder::new()
                .name("phoecord-menu-click".into())
                .spawn(move || sink.click(&slot.plugin, &slot.entry, click));
            // The plugin may open a modal on that thread: watch the next frames for it.
            // SAFETY: a click handler runs on the client's UI thread, outside a draw, with its
            // own window.
            unsafe { crate::hooks::modal::watch(window) };
        },
    );
}

/// macOS (P.89): no call is redirected yet.
///
/// # Safety
/// None: it changes nothing.
#[cfg(target_os = "macos")]
pub(crate) unsafe fn redirect_call(_site: usize, _to: usize) -> Result<usize, HookError> {
    Err(HookError::Detour(
        "calls are not redirected on macOS yet (P.89)".into(),
    ))
}

#[cfg(windows)]
/// Points the `call rel32` at `site` to `to` through a stub allocated within its reach. Returns the
/// call's old target.
///
/// # Safety
/// `site` must be a `call rel32` instruction in the client's code.
pub(crate) unsafe fn redirect_call(site: usize, to: usize) -> Result<usize, HookError> {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut code = [0u8; 5];
    if !ProcessMemory.read(site, &mut code) || code[0] != 0xE8 {
        return Err(HookError::Detour(format!(
            "the call to redirect is not a call rel32 ({code:02x?})"
        )));
    }
    let rel = i32::from_le_bytes([code[1], code[2], code[3], code[4]]);
    let old = (site as i64 + 5 + rel as i64) as usize;
    let stub = alloc_near(site)
        .ok_or_else(|| HookError::Detour("no memory within reach of the call".into()))?;
    // `jmp qword ptr [rip + 0]` followed by the absolute address.
    let mut bytes = [0u8; 14];
    bytes[..6].copy_from_slice(&[0xFF, 0x25, 0, 0, 0, 0]);
    bytes[6..].copy_from_slice(&(to as u64).to_le_bytes());
    // SAFETY: `stub` is a fresh read-write-execute page of ours, at least 14 bytes.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), stub as *mut u8, bytes.len()) };
    let new_rel = (stub as i64) - (site as i64 + 5);
    let new_rel = i32::try_from(new_rel)
        .map_err(|_| HookError::Detour("the stub is out of a call's reach".into()))?;
    let patched = crate::hook::while_suspended(&[site], || {
        let mut old_protect = 0;
        // SAFETY: four bytes of the client's code at `site + 1`, made writable for the write and
        // restored; every other thread is suspended and none is inside the instruction.
        unsafe {
            if VirtualProtect(
                (site + 1) as *const _,
                4,
                PAGE_EXECUTE_READWRITE,
                &mut old_protect,
            ) == 0
            {
                return false;
            }
            std::ptr::write_unaligned((site + 1) as *mut i32, new_rel);
            let mut tmp = 0;
            VirtualProtect((site + 1) as *const _, 4, old_protect, &mut tmp);
            FlushInstructionCache(GetCurrentProcess(), site as *const _, 5);
        }
        true
    })?;
    if !patched {
        return Err(HookError::Detour(
            "the call could not be made writable".into(),
        ));
    }
    Ok(old)
}

#[cfg(windows)]
/// A read-write-execute page within ±2 GiB of `near` (64 KiB steps, nearest first).
fn alloc_near(near: usize) -> Option<usize> {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc,
    };
    const STEP: usize = 0x1_0000;
    const RANGE: usize = 0x7000_0000;
    let base = near & !(STEP - 1);
    for k in 1..RANGE / STEP {
        for addr in [base.checked_sub(k * STEP), base.checked_add(k * STEP)]
            .into_iter()
            .flatten()
        {
            // SAFETY: plain Win32 call; asking for a fixed address fails harmlessly when taken.
            let p = unsafe {
                VirtualAlloc(
                    addr as *const _,
                    STEP,
                    MEM_COMMIT | MEM_RESERVE,
                    PAGE_EXECUTE_READWRITE,
                )
            };
            if !p.is_null() {
                return Some(p as usize);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Code at `0x1000`, nothing readable past it.
    struct Code(Vec<u8>);

    impl Memory for Code {
        fn read(&self, addr: usize, buf: &mut [u8]) -> bool {
            match addr.checked_sub(0x1000) {
                Some(at) if at + buf.len() <= self.0.len() => {
                    buf.copy_from_slice(&self.0[at..at + buf.len()]);
                    true
                }
                _ => false,
            }
        }
    }

    #[test]
    fn the_record_pass_names_its_record_size() {
        // The pass's prologue on 2.0.101441, then `imul r10, [rdx + 0x10], 0x498`, padded.
        let mut code = vec![
            0x55, 0x56, 0x48, 0x83, 0xec, 0x78, 0x4c, 0x8b, 0x42, 0x08, 0x4c, 0x69, 0x52, 0x10,
            0x98, 0x04, 0x00, 0x00, 0x4d, 0x01, 0xca,
        ];
        code.resize(0x60, 0xcc);
        assert_eq!(record_pass_size(&Code(code.clone()), 0x1000), Some(0x498));
        // 2.0.101321's: 0x488.
        code[14..16].copy_from_slice(&[0x88, 0x04]);
        assert_eq!(record_pass_size(&Code(code.clone()), 0x1000), Some(0x488));
        // No `imul` of `[rdx + 0x10]`, or nothing readable: no size.
        code[12] = 0x51;
        assert_eq!(record_pass_size(&Code(code), 0x1000), None);
        assert_eq!(record_pass_size(&Code(vec![0; 8]), 0x1000), None);
    }

    fn user_menu() -> Menu {
        Menu {
            kind: MenuKind::User,
            helper: 0,
            after_anchor: 0,
            anchor_id: None,
            append: 0,
            closure: None,
            shape: layout::RecordShape::ITEM,
            dispatched: false,
            anchor_pushed: AtomicBool::new(false),
            appends_said: AtomicU32::new(0),
            grow: None,
        }
    }

    #[test]
    fn the_permissions_entry_of_a_user_menu_needs_a_server() {
        let slot = |plugin: &str, entry: &str| Slot {
            plugin: plugin.into(),
            entry: entry.into(),
            label: "label",
            menu: MenuKind::User,
            icon_name: None,
            icon: None,
            when: MenuWhen::Always,
            rc: 0,
            id: Default::default(),
        };
        let viewer = slot(permissions_viewer::PLUGIN_ID, permissions_viewer::MENU_USER);
        let other = slot("view_icons", "view_avatar");
        let click = |guild_id| MenuClick::User {
            user_id: 7,
            guild_id,
            channel_id: None,
        };
        assert!(offered(&viewer, &click(Some(3)), false));
        assert!(
            !offered(&viewer, &click(None), false),
            "a DM or the friends list"
        );
        assert!(offered(&other, &click(None), false));
    }

    /// What the stand-in originals below were called with.
    #[cfg(target_os = "macos")]
    static SEEN: Mutex<Vec<u64>> = Mutex::new(Vec::new());

    #[cfg(target_os = "macos")]
    #[repr(C)]
    #[derive(Debug, PartialEq, Clone, Copy)]
    struct Big([u64; 4]);

    #[cfg(target_os = "macos")]
    extern "C" fn fake_push(vec: u64, item: u64) {
        SEEN.lock().unwrap().extend([vec, item]);
    }

    /// Eight register arguments, a float and a return through `x8`: everything an arm64 entry
    /// must hand on untouched.
    #[cfg(target_os = "macos")]
    #[allow(clippy::too_many_arguments)]
    extern "C" fn fake_builder(
        a: u64,
        b: u64,
        c: u64,
        d: u64,
        e: u64,
        f: u64,
        g: u64,
        h: u64,
        x: f64,
    ) -> Big {
        Big([a + b + c + d, e + f + g + h, x.to_bits(), a * 10 + h])
    }

    #[cfg(target_os = "macos")]
    type Builder = extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64, f64) -> Big;

    /// The naked arm64 entries call their original with every argument as it came (no state is
    /// prepared here, so the hooks they call do nothing).
    #[test]
    #[cfg(target_os = "macos")]
    fn the_arm64_entries_hand_every_argument_on() {
        ORIGINAL_3.store(fake_push as *const () as usize, Ordering::Release);
        // SAFETY: `push_entry_3` takes the helper's `(vec, item)` and calls `ORIGINAL_3`.
        let push: extern "C" fn(u64, u64) = unsafe { std::mem::transmute(push_entry_3 as Entry) };
        push(0x1111, 0x2222);
        assert_eq!(*SEEN.lock().unwrap(), [0x1111, 0x2222]);

        let want = fake_builder(1, 2, 3, 4, 5, 6, 7, 8, 1.5);
        for (entry, original) in [
            (user_entry as Entry, &USER_ORIGINAL),
            (dispatch_entry as Entry, &DISPATCH_ORIGINAL),
            (submenu_entry as Entry, &SUBMENU_ORIGINAL),
            (build_entry as Entry, &BUILDER),
        ] {
            original.store(fake_builder as *const () as usize, Ordering::Release);
            // SAFETY: each entry ends in a jump to its original with the registers as they came.
            let call: Builder = unsafe { std::mem::transmute(entry) };
            assert_eq!(call(1, 2, 3, 4, 5, 6, 7, 8, 1.5), want);
        }
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn an_arm64_anchor_bl_gives_the_function_to_watch() {
        // `bl +0x10` (0x94000004), then `bl -0x8` (0x97fffffe), then a `nop`.
        let code: [u32; 3] = [0x9400_0004, 0x97FF_FFFE, 0xD503_201F];
        let at = code.as_ptr() as usize;
        assert_eq!(called_before(&ProcessMemory, at + 4), Some(at + 0x10));
        assert_eq!(called_before(&ProcessMemory, at + 8), Some(at + 4 - 8));
        assert_eq!(called_before(&ProcessMemory, at + 12), None);
    }

    #[test]
    #[cfg(not(target_os = "macos"))]
    fn the_anchor_call_gives_the_function_to_watch() {
        // `call +0x10` then the anchor.
        let code = [0xE8u8, 0x10, 0, 0, 0, 0x90];
        let ret = code.as_ptr() as usize + 5;
        assert_eq!(called_before(&ProcessMemory, ret), Some(ret + 0x10));
        let other = [0x90u8; 8];
        assert_eq!(
            called_before(&ProcessMemory, other.as_ptr() as usize + 5),
            None
        );
    }

    #[test]
    #[cfg(not(target_os = "macos"))]
    fn an_anchor_call_through_a_slot_gives_the_function_in_the_slot() {
        // `call [rip + 2]; nop; nop; <function>`, as Linux calls (3.4.4).
        #[repr(C, align(8))]
        struct Code([u8; 16]);
        let mut code = Code([
            0xFF, 0x15, 0x02, 0, 0, 0, 0x90, 0x90, 0, 0, 0, 0, 0, 0, 0, 0,
        ]);
        code.0[8..].copy_from_slice(&0x1234_5678_usize.to_le_bytes());
        let ret = code.0.as_ptr() as usize + 6;
        assert_eq!(called_before(&ProcessMemory, ret), Some(0x1234_5678));
    }

    /// The user menu on 0.1.0.2498 has no closure to read: its builder's `rdx` and `r9` hold the
    /// user and the server (read live, 2.4.21), and a DM's server is no id at all.
    #[test]
    fn the_user_menu_takes_its_ids_from_the_builder_arguments() {
        let (user, guild) = (1_526_078_332_460_863_498_u64, 1_324_239_354_154_975_252_u64);
        remember_user(user, guild);
        assert_eq!(
            click_of(&user_menu(), &[]),
            Some(MenuClick::User {
                user_id: user,
                guild_id: Some(guild),
                channel_id: None
            })
        );
        remember_user(user, 0x7b);
        assert_eq!(
            click_of(&user_menu(), &[]),
            Some(MenuClick::User {
                user_id: user,
                guild_id: None,
                channel_id: None
            })
        );
        remember_user(0x1234, guild);
        assert_eq!(click_of(&user_menu(), &[]), None, "a pointer is not an id");
        // Accounts and servers made in 2017 and 2018: the check for message ids (2020 on) would
        // refuse them, and the member's menu then gets no entry.
        let (old_user, old_guild) = (63_072_000_000_u64 << 22, 94_608_000_000_u64 << 22);
        remember_user(old_user, old_guild);
        assert_eq!(
            click_of(&user_menu(), &[]),
            Some(MenuClick::User {
                user_id: old_user,
                guild_id: Some(old_guild),
                channel_id: None
            })
        );
    }
}
