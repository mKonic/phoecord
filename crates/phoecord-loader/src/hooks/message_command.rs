//! The client's own "Reply" and "Edit Message" commands for MessageClickActions (task 2.4.18).
//!
//! Phoenix runs both from the message's context menu and the row's hover buttons through one
//! click handler each (found structurally, `phoecord_sigs::locate::chat::pane_commands`):
//!
//! ```text
//! fn(pane: &WeakEntity<ChatPaneView>, cx: &mut Context<_>, message_id: &u64, window: &mut Window)
//! ```
//!
//! It upgrades the weak handle to the chat pane and runs the command in the pane's update: the
//! pane looks the message up in its own list, so a message that is not on screen does nothing, and
//! "Edit Message" opens the editor only on a message the client lets the user edit. The handler
//! is called from a click listener, on the UI thread, with that listener's window and app
//! ([`Commands::run_pending`]).
//!
//! **`cx` is a pointer to a word holding the `&mut App`, not the `&mut App` itself.** The handler
//! does `mov r14, [r14]` on its second argument and passes the result as the `App` to
//! `update_entity` (which touches `[app + 0x5e8]`, `[app + 0x50]`); read on Stable 2.0.101321
//! (reply `0x6ab865e`, edit `0x6ab84fb`, `update_entity` `0x9b8cef0`) and 2.0.101652 (reply
//! `0x6ed8576`, edit `0x6ed840c`, `update_entity` `0xa8f8710`). The menu's item gets its own
//! context there; a GPUI click listener gets the bare `&mut App` (the one `frames::notify` takes,
//! `app_notify` reads `[app + 0x578]`). Passing the listener's `app` straight through made the
//! handler use the first word of `App` as the `App`: that is what crashed Discord on every double
//! click on 2.0.101321, whichever pane handle was used (#817, #821). The loader now puts `app` in
//! a slot and passes the slot. `window` is the listener's own (`[window + 0x413e]` is read by the
//! reply's inner closure on 2.0.101652). The `call` slots of the menu's items are unchanged:
//! `mov rdx, r9; mov r9, r8; lea r8, [rcx+0x40]; call handler` (2.0.101321 `0x6bf6000` edit,
//! `0x6bf6020` reply; 2.0.101652 `0x6c837f0` edit, `0x6c83820` reply).
//!
//! **The pane handle.** The handler needs the pane's [`WeakEntity`](Handle): 32 bytes, an entity
//! id (`+0`), a `Weak` to the app's reference counts (`+8`, `-1` when dangling) and the entity's
//! `TypeId` (`+0x10`), which for the chat pane is the locator's `pane_type`. Three places show it:
//! a message menu's build call receives a pair of them (its third argument, the context menu
//! hook reports it, [`Commands::offer_pair`]), and the message row's and the composer's states
//! are searched for one, and the structs their words point to ([`Commands::scan_deep`]). Either
//! way a handle is only accepted when its type id is the chat pane's.
//! The copy is bitwise and never dropped: its `Weak` points into the app's own, process-long
//! reference counts, and a pane that went away just fails the handler's upgrade.
//!
//! The plugin's [`Host::message_command`](phoecord_core::Host::message_command) lands in
//! [`SharedSink`], which only queues the command ([`Commands::queue`]): the plugin runs inside the
//! click listener (a double click needs no REST call), and the listener runs the queue once the
//! plugin has returned. Not yet run live with the slot (2.0.101652): which of the three sources
//! gives the pane first, and that the handlers open the editor and the pending reply as the menu
//! does.

use crate::hooks::abi::Memory;
use phoecord_core::MessageCommand;
use phoecord_transport::message_command::MessageCommandSink;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

/// A `WeakEntity<ChatPaneView>`: entity id, `Weak`, `TypeId`.
pub const HANDLE_SIZE: usize = 0x20;
/// In a handle: the `Weak` to the app's reference counts.
const HANDLE_WEAK: usize = 0x08;
/// In a handle: the entity's `TypeId`.
const HANDLE_TYPE: usize = 0x10;
/// How much of a row's state is searched for a handle. Sunbird's 2.0.x message row is far larger
/// than 0.1.0.x's `RowView` (its message id alone is at `+0x7d0` on 2.0.101321, `+0x7e0` on
/// 2.0.101652), so the whole of it is searched.
pub const SCAN_LEN: usize = 0x1000;
/// How much of a struct one pointer away from a view's state is searched for a handle.
pub const DEEP_LEN: usize = 0x200;
/// The most pointers of a view's state that are followed.
const DEEP_POINTERS: usize = 128;
/// The piece memory is read in.
const CHUNK: usize = 0x100;
/// The most commands waiting for the click that runs them.
const QUEUE_MAX: usize = 4;

/// Bytes of one handle.
pub type Handle = [u8; HANDLE_SIZE];

/// The command handler: `(pane, context, message id, window)`, where `context` points at a word
/// holding the `&mut App`; what it returns is the client's.
pub type CommandFn = unsafe extern "C-unwind" fn(*const u8, usize, *const u64, usize) -> usize;

/// Whether `bytes` is a handle of the chat pane: its type id is `pane_type`, its `Weak` is
/// dangling or an address in user space, and its entity id is not empty.
fn is_pane_handle(bytes: &[u8], pane_type: &[u8; 16]) -> bool {
    if bytes.len() < HANDLE_SIZE || bytes[HANDLE_TYPE..HANDLE_TYPE + 16] != pane_type[..] {
        return false;
    }
    let weak = u64::from_le_bytes(
        bytes[HANDLE_WEAK..HANDLE_WEAK + 8]
            .try_into()
            .unwrap_or_default(),
    );
    let id = u32::from_le_bytes(bytes[..4].try_into().unwrap_or_default());
    let plausible =
        weak == u64::MAX || ((0x1_0000..0x8000_0000_0000).contains(&weak) && weak % 8 == 0);
    plausible && id != 0
}

/// The first handle of the chat pane in `memory[at..at + len]`, searched on 8-byte steps. The
/// range is read in [`CHUNK`]-byte pieces up to the first one that cannot be read, so a struct
/// shorter than `len` at the end of its pages is still searched.
pub fn find_handle(
    memory: &impl Memory,
    at: usize,
    len: usize,
    pane_type: &[u8; 16],
) -> Option<Handle> {
    find_handle_in(&read_prefix(memory, at, len), pane_type)
}

/// Up to `len` bytes at `at`, in [`CHUNK`]-byte pieces, stopping at the first unreadable one.
fn read_prefix(memory: &impl Memory, at: usize, len: usize) -> Vec<u8> {
    let mut buf = Vec::with_capacity(len);
    let mut piece = [0u8; CHUNK];
    while buf.len() < len {
        let n = CHUNK.min(len - buf.len());
        let Some(from) = at.checked_add(buf.len()) else {
            break;
        };
        if !memory.read(from, &mut piece[..n]) {
            break;
        }
        buf.extend_from_slice(&piece[..n]);
    }
    buf
}

/// The first handle of the chat pane in `buf`, searched on 8-byte steps.
fn find_handle_in(buf: &[u8], pane_type: &[u8; 16]) -> Option<Handle> {
    // The type id sits at `+0x10` of the handle: the handle starts 0x10 before it.
    (HANDLE_TYPE..=buf.len().saturating_sub(16))
        .step_by(8)
        .filter(|at| buf.get(*at..*at + 16) == Some(&pane_type[..]))
        .find_map(|at| {
            let start = at - HANDLE_TYPE;
            let bytes = buf.get(start..start + HANDLE_SIZE)?;
            is_pane_handle(bytes, pane_type).then(|| bytes.try_into().ok())?
        })
}

/// What the loader found of the commands, in this process.
#[derive(Clone, Copy, Debug)]
struct Entries {
    reply: usize,
    edit: usize,
    pane_type: [u8; 16],
}

/// A command waiting for the click that runs it.
type Pending = (MessageCommand, u64);

/// The commands of this process: where they are, the pane handle seen last, and what waits.
#[derive(Default)]
pub struct Commands {
    entries: OnceLock<Entries>,
    handle: Mutex<Option<Handle>>,
    pending: Mutex<VecDeque<Pending>>,
}

impl Commands {
    /// Says where the commands are: absolute addresses of the client's handlers and the pane's
    /// type id. A second call changes nothing.
    pub fn configure(&self, reply: usize, edit: usize, pane_type: [u8; 16]) {
        let _ = self.entries.set(Entries {
            reply,
            edit,
            pane_type,
        });
    }

    /// Whether [`Commands::configure`] was called: the build has the commands.
    pub fn is_configured(&self) -> bool {
        self.entries.get().is_some()
    }

    fn handle(&self) -> Option<Handle> {
        *self.handle.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether a pane handle is known.
    pub fn has_handle(&self) -> bool {
        self.handle().is_some()
    }

    fn keep(&self, found: Handle) {
        *self.handle.lock().unwrap_or_else(PoisonError::into_inner) = Some(found);
    }

    /// Looks for the chat pane's handle in a row's state at `state`; keeps the last one found.
    /// `true` when one was found.
    pub fn scan(&self, memory: &impl Memory, state: usize) -> bool {
        let Some(entries) = self.entries.get() else {
            return false;
        };
        match find_handle(memory, state, SCAN_LEN, &entries.pane_type) {
            Some(found) => {
                self.keep(found);
                true
            }
            None => false,
        }
    }

    /// As [`Commands::scan`], and when the view's own state holds no handle, the structs its
    /// words point to (one level, [`DEEP_LEN`] bytes each, at most [`DEEP_POINTERS`]) are searched
    /// too: the row or the composer may keep the pane in a field of a child struct. This is how the
    /// pane is learnt without any menu being opened. Only reads, through `memory`; a handle is
    /// taken only with the chat pane's type id.
    pub fn scan_deep(&self, memory: &impl Memory, state: usize) -> bool {
        let Some(entries) = self.entries.get() else {
            return false;
        };
        let buf = read_prefix(memory, state, SCAN_LEN);
        let found = find_handle_in(&buf, &entries.pane_type).or_else(|| {
            buf.as_chunks::<8>()
                .0
                .iter()
                .map(|w| u64::from_le_bytes(*w) as usize)
                .filter(|p| (0x1_0000..0x8000_0000_0000).contains(p) && p % 8 == 0)
                .take(DEEP_POINTERS)
                .find_map(|p| find_handle(memory, p, DEEP_LEN, &entries.pane_type))
        });
        match found {
            Some(found) => {
                self.keep(found);
                true
            }
            None => false,
        }
    }

    /// Takes the pane handle from a pair of handles at `pair` (a message menu's build call gets
    /// one, its context's two weak entities), the first when it is the chat pane's.
    pub fn offer_pair(&self, memory: &impl Memory, pair: usize) -> bool {
        let Some(entries) = self.entries.get() else {
            return false;
        };
        let mut bytes = [0u8; HANDLE_SIZE];
        if pair < 0x10000 || !memory.read(pair, &mut bytes) {
            return false;
        }
        if !is_pane_handle(&bytes, &entries.pane_type) {
            return false;
        }
        *self.handle.lock().unwrap_or_else(PoisonError::into_inner) = Some(bytes);
        true
    }

    /// Queues `command` for the click that is running; `Err` says why it cannot run.
    pub fn queue(&self, command: MessageCommand, message: u64) -> Result<(), String> {
        if !self.is_configured() {
            return Err("the client's reply and edit commands were not found on this build".into());
        }
        if !self.has_handle() {
            return Err(
                "no chat pane is known yet (no message row, composer or message menu gave one)"
                    .into(),
            );
        }
        let mut queue = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        if queue.len() >= QUEUE_MAX {
            queue.pop_front();
        }
        queue.push_back((command, message));
        Ok(())
    }

    /// Runs what is queued with the window and app of the click listener that is running.
    /// Returns how many commands were called.
    ///
    /// # Safety
    /// Only from a click listener the client called, on its UI thread, with that listener's
    /// `window` and `app`; the addresses given to [`Commands::configure`] must be the client's
    /// own handlers of this process.
    pub unsafe fn run_pending(&self, window: usize, app: usize) -> usize {
        let (Some(entries), Some(handle)) = (self.entries.get(), self.handle()) else {
            return 0;
        };
        let queued: Vec<Pending> = self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain(..)
            .collect();
        if app == 0 || window == 0 {
            return 0;
        }
        // The handler's second argument is a context whose first word is the `&mut App`
        // (`mov r14, [r14]` before `update_entity(app, ..)`, 2.0.101321 and 2.0.101652): the
        // menu's item passes its own context there. A click listener gets the bare `&mut App`, so
        // it goes into a slot of its own and the handler is given the slot. Only the first word
        // is read; the rest stays zero.
        let context: [usize; 4] = [app, 0, 0, 0];
        for (command, message) in &queued {
            let at = match command {
                MessageCommand::Reply => entries.reply,
                MessageCommand::Edit => entries.edit,
                _ => continue,
            };
            // SAFETY: `at` is the client's handler with this signature (the locator checked its
            // callers and the menu's own items); `handle` is a pane handle with the chat pane's
            // type id, `message` a local the call reads, `context` a local whose first word is
            // the running click's `app`, `window` the running click's.
            unsafe {
                let call: CommandFn = std::mem::transmute::<usize, CommandFn>(at);
                call(handle.as_ptr(), context.as_ptr() as usize, message, window);
            }
        }
        queued.len()
    }

    /// What is waiting.
    pub fn waiting(&self) -> usize {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

/// The commands of this process.
pub fn shared() -> Arc<Commands> {
    static SHARED: OnceLock<Arc<Commands>> = OnceLock::new();
    SHARED.get_or_init(Arc::default).clone()
}

/// The transport's sink for `Host::message_command`: queues the command in [`shared`].
pub struct SharedSink;

impl MessageCommandSink for SharedSink {
    fn run(&self, _plugin: &str, command: MessageCommand, message: u64) -> Result<(), String> {
        shared().queue(command, message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const PANE: [u8; 16] = *b"chat-pane-typeid";
    const OTHER: [u8; 16] = *b"another-type-id!";

    /// A memory image of one block at `at`.
    struct Block {
        at: usize,
        bytes: Vec<u8>,
    }

    impl Memory for Block {
        fn read(&self, addr: usize, buf: &mut [u8]) -> bool {
            let Some(from) = addr.checked_sub(self.at) else {
                return false;
            };
            match self.bytes.get(from..from + buf.len()) {
                Some(src) => {
                    buf.copy_from_slice(src);
                    true
                }
                None => false,
            }
        }
    }

    fn handle(id: u32, weak: u64, kind: [u8; 16]) -> Handle {
        let mut h = [0u8; HANDLE_SIZE];
        h[..4].copy_from_slice(&id.to_le_bytes());
        h[4..8].copy_from_slice(&1u32.to_le_bytes());
        h[HANDLE_WEAK..HANDLE_WEAK + 8].copy_from_slice(&weak.to_le_bytes());
        h[HANDLE_TYPE..].copy_from_slice(&kind);
        h
    }

    fn row_with(at: usize, handle: Handle) -> Block {
        let mut bytes = vec![0x11u8; SCAN_LEN];
        bytes[at..at + HANDLE_SIZE].copy_from_slice(&handle);
        Block {
            at: 0x7000_0000,
            bytes,
        }
    }

    #[test]
    fn a_handle_of_the_chat_pane_is_found_in_a_rows_state() {
        let want = handle(5, 0x2000_0000, PANE);
        let row = row_with(0x1d8, want);
        assert_eq!(find_handle(&row, row.at, SCAN_LEN, &PANE), Some(want));
        // A dangling weak is still a handle; the client's upgrade fails it.
        let dangling = handle(5, u64::MAX, PANE);
        let row = row_with(0x40, dangling);
        assert_eq!(find_handle(&row, row.at, SCAN_LEN, &PANE), Some(dangling));
    }

    #[test]
    fn a_handle_deep_in_a_large_row_or_before_unreadable_memory_is_found() {
        // Sunbird's row: the handle past 0x400.
        let want = handle(5, 0x2000_0000, PANE);
        let row = row_with(0x900, want);
        assert_eq!(find_handle(&row, row.at, SCAN_LEN, &PANE), Some(want));
        // A struct of 0x300 readable bytes is searched though 0x1000 are asked for.
        let mut bytes = vec![0x11u8; 0x300];
        bytes[0x200..0x200 + HANDLE_SIZE].copy_from_slice(&want);
        let short = Block {
            at: 0x7000_0000,
            bytes,
        };
        assert_eq!(find_handle(&short, short.at, SCAN_LEN, &PANE), Some(want));
    }

    /// Two blocks of memory.
    struct Two(Block, Block);

    impl Memory for Two {
        fn read(&self, addr: usize, buf: &mut [u8]) -> bool {
            self.0.read(addr, buf) || self.1.read(addr, buf)
        }
    }

    #[test]
    fn a_handle_one_pointer_away_from_the_state_is_found_deeply_only() {
        let commands = Commands::default();
        commands.configure(0x1000, 0x2000, PANE);
        let mut state = vec![0x11u8; SCAN_LEN];
        state[0x20..0x28].copy_from_slice(&0x7100_0000u64.to_le_bytes());
        let mut child = vec![0x22u8; DEEP_LEN];
        let want = handle(9, 0x2000_0000, PANE);
        child[0x40..0x40 + HANDLE_SIZE].copy_from_slice(&want);
        let memory = Two(
            Block {
                at: 0x7000_0000,
                bytes: state,
            },
            Block {
                at: 0x7100_0000,
                bytes: child,
            },
        );
        assert!(!commands.scan(&memory, 0x7000_0000));
        assert!(!commands.has_handle());
        assert!(commands.scan_deep(&memory, 0x7000_0000));
        assert_eq!(commands.handle(), Some(want));
    }

    #[test]
    fn other_types_and_odd_handles_are_refused() {
        let row = row_with(0x80, handle(5, 0x2000_0000, OTHER));
        assert_eq!(find_handle(&row, row.at, SCAN_LEN, &PANE), None);
        for bad in [
            handle(0, 0x2000_0000, PANE),
            handle(5, 0x20, PANE),
            handle(5, 0x2000_0004, PANE),
            handle(5, 0xffff_8000_0000_0000, PANE),
        ] {
            let row = row_with(0x80, bad);
            assert_eq!(find_handle(&row, row.at, SCAN_LEN, &PANE), None, "{bad:x?}");
        }
        // A row that cannot be read is not searched.
        let short = Block {
            at: 0x7000_0000,
            bytes: vec![0; 0x20],
        };
        assert_eq!(find_handle(&short, short.at, SCAN_LEN, &PANE), None);
    }

    #[test]
    fn a_pair_from_a_menu_build_gives_the_first_handle_when_it_is_the_panes() {
        let commands = Commands::default();
        let pair = row_with(0, handle(9, 0x2000_0000, PANE));
        assert!(!commands.offer_pair(&pair, pair.at), "not configured yet");
        commands.configure(1, 2, PANE);
        assert!(commands.offer_pair(&pair, pair.at));
        assert!(commands.has_handle());
        let wrong = row_with(0, handle(9, 0x2000_0000, OTHER));
        let fresh = Commands::default();
        fresh.configure(1, 2, PANE);
        assert!(!fresh.offer_pair(&wrong, wrong.at));
        assert!(!fresh.offer_pair(&wrong, 0), "a null pair");
        assert!(!fresh.has_handle());
    }

    #[test]
    fn a_command_waits_for_a_handle_and_for_the_builds_commands() {
        let commands = Commands::default();
        let refused = commands.queue(MessageCommand::Edit, 7).unwrap_err();
        assert!(refused.contains("not found on this build"), "{refused}");
        commands.configure(1, 2, PANE);
        let refused = commands.queue(MessageCommand::Edit, 7).unwrap_err();
        assert!(refused.contains("no chat pane"), "{refused}");
        let row = row_with(0x100, handle(5, 0x2000_0000, PANE));
        assert!(commands.scan(&row, row.at));
        assert_eq!(commands.queue(MessageCommand::Edit, 7), Ok(()));
        assert_eq!(commands.waiting(), 1);
        // The queue keeps the newest few.
        for m in 0..10 {
            commands.queue(MessageCommand::Reply, m).unwrap();
        }
        assert_eq!(commands.waiting(), QUEUE_MAX);
    }

    static EDITED: AtomicUsize = AtomicUsize::new(0);
    static REPLIED: AtomicUsize = AtomicUsize::new(0);
    static WINDOW: AtomicUsize = AtomicUsize::new(0);
    static APP: AtomicUsize = AtomicUsize::new(0);
    static ID_SEEN: AtomicUsize = AtomicUsize::new(0);
    static TYPE_SEEN: AtomicUsize = AtomicUsize::new(0);

    fn note(pane: *const u8, cx: usize, message: *const u64, window: usize) {
        WINDOW.store(window, Ordering::SeqCst);
        // SAFETY: the stand-ins are called with the handle, context slot and message
        // `run_pending` owns.
        unsafe {
            APP.store(*(cx as *const usize), Ordering::SeqCst);
            ID_SEEN.store(*message as usize, Ordering::SeqCst);
            TYPE_SEEN.store(usize::from(*pane.add(HANDLE_TYPE)), Ordering::SeqCst);
        }
    }

    unsafe extern "C-unwind" fn stand_in_edit(
        pane: *const u8,
        app: usize,
        message: *const u64,
        window: usize,
    ) -> usize {
        EDITED.fetch_add(1, Ordering::SeqCst);
        note(pane, app, message, window);
        0
    }

    unsafe extern "C-unwind" fn stand_in_reply(
        pane: *const u8,
        app: usize,
        message: *const u64,
        window: usize,
    ) -> usize {
        REPLIED.fetch_add(1, Ordering::SeqCst);
        note(pane, app, message, window);
        0
    }

    static APP_WORD: AtomicUsize = AtomicUsize::new(0);
    static WINDOW_SEEN: AtomicUsize = AtomicUsize::new(0);

    /// Reads its arguments the way the real handler does on 2.0.x: the word at `[cx]` is the
    /// `App` it hands to `update_entity`; `window` is used as it came.
    unsafe extern "C-unwind" fn stand_in_reads_app(
        _pane: *const u8,
        cx: usize,
        _message: *const u64,
        window: usize,
    ) -> usize {
        // SAFETY: `run_pending` passes the address of a live slot.
        unsafe {
            APP_WORD.store(*(cx as *const usize), Ordering::SeqCst);
        }
        WINDOW_SEEN.store(window, Ordering::SeqCst);
        0
    }

    #[test]
    fn the_handler_finds_the_listeners_app_one_dereference_away() {
        let commands = Commands::default();
        commands.configure(
            stand_in_reads_app as unsafe extern "C-unwind" fn(_, _, _, _) -> usize as usize,
            stand_in_reads_app as unsafe extern "C-unwind" fn(_, _, _, _) -> usize as usize,
            PANE,
        );
        let row = row_with(0x200, handle(5, 0x2000_0000, PANE));
        assert!(commands.scan(&row, row.at));
        // The listener's `&mut App` and `&mut Window`: the handler must see the app itself at
        // `[cx]` (not the first word of the `App`) and the window as it came.
        let app: usize = 0xA991_0000;
        let window: usize = 0x31D0_0000;
        commands.queue(MessageCommand::Reply, 7).unwrap();
        // SAFETY: the handler is the stand-in above, which reads only the slot it is given.
        let ran = unsafe { commands.run_pending(window, app) };
        assert_eq!(ran, 1);
        assert_eq!(APP_WORD.load(Ordering::SeqCst), app);
        assert_eq!(WINDOW_SEEN.load(Ordering::SeqCst), window);
        // Without a window or an app nothing is called.
        commands.queue(MessageCommand::Reply, 7).unwrap();
        // SAFETY: as above; nothing is called.
        assert_eq!(unsafe { commands.run_pending(0, app) }, 0);
    }

    #[test]
    fn the_queued_commands_call_the_clients_handlers_with_the_clicks_window_and_app() {
        let commands = Commands::default();
        commands.configure(
            stand_in_reply as unsafe extern "C-unwind" fn(_, _, _, _) -> usize as usize,
            stand_in_edit as unsafe extern "C-unwind" fn(_, _, _, _) -> usize as usize,
            PANE,
        );
        let row = row_with(0x200, handle(5, 0x2000_0000, PANE));
        assert!(commands.scan(&row, row.at));
        commands.queue(MessageCommand::Edit, 111).unwrap();
        // SAFETY: the handlers are the stand-ins above.
        let ran = unsafe { commands.run_pending(0xaaaa, 0xbbbb) };
        assert_eq!(ran, 1);
        assert_eq!(EDITED.load(Ordering::SeqCst), 1);
        assert_eq!(REPLIED.load(Ordering::SeqCst), 0);
        assert_eq!(WINDOW.load(Ordering::SeqCst), 0xaaaa);
        assert_eq!(APP.load(Ordering::SeqCst), 0xbbbb);
        assert_eq!(ID_SEEN.load(Ordering::SeqCst), 111);
        assert_eq!(TYPE_SEEN.load(Ordering::SeqCst), usize::from(PANE[0]));
        commands.queue(MessageCommand::Reply, 222).unwrap();
        // SAFETY: as above.
        assert_eq!(unsafe { commands.run_pending(1, 2) }, 1);
        assert_eq!(REPLIED.load(Ordering::SeqCst), 1);
        assert_eq!(ID_SEEN.load(Ordering::SeqCst), 222);
        // Nothing left: a second click calls nothing.
        // SAFETY: as above.
        assert_eq!(unsafe { commands.run_pending(1, 2) }, 0);
        assert_eq!(commands.waiting(), 0);
    }
}
