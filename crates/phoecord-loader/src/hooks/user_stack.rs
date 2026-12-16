//! The call time inside the user area's panel stack (CallTimer, 2.3.16; the way Sunbird's
//! `call-timer` plugin reaches the same stack, EUPL-1.2, github.com/sunbird-tools/sunbird,
//! `crates/runtime-desktop/src/user_panel.rs` and `crates/sigs/src/locate/user_panel.rs`).
//!
//! Sunbird does not hook the "Voice Connected" text. It joins the div the user panel render names
//! `user-panels` (from 2.0.101321 `user-panels-host`), the stack that holds the voice, activity
//! and account panels, at the render's last call, which wraps the finished stack `Div` into the
//! element the render returns. Whatever is pushed onto the stack there is laid out against the
//! stack, not against the window, so it does not depend on how tall the voice panel is.
//!
//! PhoeCord does the same with two inline hooks, both found structurally (`user_panel_render`
//! and `user_panel_wrap` of `phoecord_sigs::table`):
//!
//! - the **render** is only marked: while it runs, the slot it returns its element through is
//!   remembered for the thread;
//! - the **wrapper** the render's last call reaches takes `(slot, stack, rc)`. Other code calls
//!   it too, so it is the render's own call only when `slot` is the remembered slot (the last
//!   call hands the wrapper the render's return slot, which the locator checks). There the time
//!   is pinned onto `stack` ([`Builders::pin_into`]), after the client's children, so it is
//!   painted over the account area's background, and the original is called.
//!
//! The time sits at [`AT`] from the stack's top left edge: the voice panel's first line is the
//! top of the stack, whatever the panel holds under it. The overlay on `PanelView`'s root at
//! fixed pixels from the bottom ([`crate::hooks::call_timer`]) stays as the fallback: it draws
//! when this does not (the locators missed, a hook was refused, or a frame where the wrapper did
//! not draw), see [`take_drawn`].

use crate::hooks::abi::Memory;
use crate::hooks::call_timer::{Elapsed, row_style};
use crate::hooks::element::{Block, Builders, Child, ElementError, Placement};
use crate::hooks::guard::LogFn;
use crate::ui::call_timer::{Format, pieces};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Where the time goes, from the stack's top and right edges: on the voice panel's first line,
/// just left of its two icons (noise suppression, disconnect). Anchored to the right edge, not
/// after the "Voice Connected" text: that text is wider with another font (Luna's screenshot of
/// 2026-12-13 had the time over "Connected" at 156 from the left), while the icons keep their
/// place at the panel's right edge whatever its width. 80 leaves the two icons and a gap.
pub const AT: Placement = Placement {
    top: 8.0,
    right: 80.0,
    from_bottom: false,
    from_left: false,
};

/// How tall the stream's panel ("Screen 1", resolution and fps) is: while you share your screen
/// the client draws it at the top of the stack, above the voice panel, so the time moves down by
/// it to stay on the "Voice Connected" line. Measured on a 1920x1080 screenshot at 100% (Luna,
/// 2026-12-13): the stream's line and the voice line are 60 pixels apart.
pub const STREAM_PANEL: f32 = 60.0;

/// Where the time goes in a stack whose top holds the stream's panel when `streaming`, and
/// `room` pixels of PhoeCord's own (the Spotify card's room, first in the stack).
pub fn at(streaming: bool, room: f32) -> Placement {
    Placement {
        top: AT.top + room + if streaming { STREAM_PANEL } else { 0.0 },
        ..AT
    }
}

/// Both hooks are in: the wrapper may draw.
static ARMED: AtomicBool = AtomicBool::new(false);
/// The wrapper drew since the panel was last looked at.
static DREW: AtomicBool = AtomicBool::new(false);

/// Whether the stack hooks are installed, so [`take_drawn`] says anything.
pub fn armed() -> bool {
    ARMED.load(Ordering::Acquire)
}

/// Whether the time was drawn into the stack during the render that has just run; clears it.
/// `PanelView`'s render calls the user panel render, so this is read right after both.
pub fn take_drawn() -> bool {
    DREW.swap(false, Ordering::AcqRel)
}

/// Pins the time of `elapsed` onto the stack `Div` at `stack`.
///
/// # Safety
/// `builders` are the client's own functions and `stack` is the live `Div` of the user panel
/// render that is running, on its thread, as the wrapper takes it.
pub unsafe fn draw(
    builders: &Builders,
    mem: &dyn Memory,
    stack: usize,
    elapsed: Duration,
    streaming: bool,
    room: f32,
    format: Format,
) -> Result<bool, ElementError> {
    // A pointer to a `Div` is readable and aligned; anything else is not the stack.
    if stack == 0 || !stack.is_multiple_of(8) || mem.word(stack).is_none() {
        return Err(ElementError::Unreadable);
    }
    let children: Vec<Child> = pieces(elapsed.as_secs(), format)
        .into_iter()
        .map(Child::Text)
        .collect();
    let block = Block {
        style: row_style(),
        children: &children,
        ..Block::default()
    };
    // SAFETY: forwarded from the caller's contract; the row is used once, right here.
    unsafe {
        match builders.block(&block)? {
            built if built.styled => {
                builders.pin_into(stack, &[built.element], at(streaming, room))
            }
            _ => Ok(false),
        }
    }
}

/// What the wrapper's detour draws with.
pub struct Drawing<M> {
    pub memory: M,
    pub builders: Builders,
    pub elapsed: std::sync::Arc<dyn Elapsed>,
    pub format: Format,
    pub log: LogFn,
    failed: AtomicBool,
    said: std::sync::atomic::AtomicU32,
}

impl<M: Memory> Drawing<M> {
    pub fn new(
        memory: M,
        builders: Builders,
        elapsed: std::sync::Arc<dyn Elapsed>,
        format: Format,
        log: LogFn,
    ) -> Drawing<M> {
        Drawing {
            memory,
            builders,
            elapsed,
            format,
            log,
            failed: AtomicBool::new(false),
            said: std::sync::atomic::AtomicU32::new(0),
        }
    }

    /// The wrapper's own call: draws when you are in a call, and says so in [`take_drawn`]. A
    /// refusal is logged once and leaves the stack as the client built it.
    ///
    /// # Safety
    /// As [`draw`].
    pub unsafe fn on_wrap(&self, stack: usize, room: f32) {
        let Some(elapsed) = self.elapsed.elapsed() else {
            return;
        };
        // SAFETY: forwarded from the caller's contract.
        let streaming = self.elapsed.streaming();
        match unsafe {
            draw(
                &self.builders,
                &self.memory,
                stack,
                elapsed,
                streaming,
                room,
                self.format,
            )
        } {
            Ok(true) => {
                DREW.store(true, Ordering::Release);
                // Said when the place changes (a stream or the card's room came or went), with
                // the stack's own style, so a live run shows where and why.
                let top = at(streaming, room).top;
                if self.said.swap(top.to_bits(), Ordering::AcqRel) != top.to_bits() {
                    // SAFETY: as above.
                    let style = unsafe { self.builders.describe_div(&self.memory, stack) }
                        .unwrap_or_default();
                    (self.log)(&format!(
                        "call timer: pinned in the panel stack at top {top} right {} (streaming {streaming}, room {room}); stack style: {style}",
                        AT.right
                    ));
                }
            }
            Ok(false) => self.fail("the stack cannot be pinned onto in this client".into()),
            Err(e) => self.fail(format!("nothing added: {e:?}")),
        }
    }

    fn fail(&self, why: String) {
        if !self.failed.swap(true, Ordering::AcqRel) {
            (self.log)(&format!(
                "call timer: panel stack: {why}, the overlay draws the time"
            ));
        }
    }
}

/// Something put at the top of the stack, as its topmost item (the Spotify card): the wrapper
/// asks it before the client's own call turns the stack into an element, while the stack is
/// still a `Div`, and lets it look at what the call returned after.
pub trait StackTop: Send + Sync {
    /// Puts what goes at the top into the stack `stack`.
    ///
    /// # Safety
    /// `stack` is the live `Div` of the user panel render that is running, on its thread.
    unsafe fn begin(&self, stack: usize);

    /// How many pixels `begin` adds at the top of the stack in this render (0 for none), asked
    /// before the call time is pinned, which moves down by it.
    fn room(&self) -> f32;

    /// Sees the words of the return slot the client's call has filled (for the log; nothing is
    /// written there).
    ///
    /// # Safety
    /// `slot` is that render's return slot, filled by the client's own call just now.
    unsafe fn end(&self, slot: usize);
}

#[cfg(all(any(windows, target_os = "linux"), target_arch = "x86_64"))]
pub use install::{prepare, set_drawing, set_top};

#[cfg(all(any(windows, target_os = "linux"), target_arch = "x86_64"))]
mod install {
    use super::*;
    use crate::hook::{HookError, HookSet};
    use crate::hooks::ProcessMemory;
    use std::cell::Cell;
    use std::sync::OnceLock;
    use std::sync::atomic::AtomicUsize;

    /// Windows x64: the render takes the return slot, the view's parts and `&mut App` last,
    /// five to seven arguments by build; eight words are passed on so none it reads is lost (the
    /// spare ones are the caller's own stack, which it never looks at). Linux x86-64 2.0.101652
    /// takes seven integer words the same way (six registers and one stack word); the wrapper's
    /// three are registers on both.
    type RenderFn = unsafe extern "C-unwind" fn(
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
    ) -> usize;
    /// The wrapper: the return slot, the finished stack `Div` and an `Rc` it clones. It returns
    /// the slot.
    type WrapFn = unsafe extern "C-unwind" fn(usize, usize, usize) -> usize;

    static RENDER: AtomicUsize = AtomicUsize::new(0);
    static WRAP: AtomicUsize = AtomicUsize::new(0);
    static DRAWING: OnceLock<Drawing<ProcessMemory>> = OnceLock::new();
    static TOP: OnceLock<std::sync::Arc<dyn StackTop>> = OnceLock::new();

    /// What draws the call time into the stack; set once.
    pub fn set_drawing(drawing: Drawing<ProcessMemory>) {
        let _ = DRAWING.set(drawing);
    }

    /// What goes above the stack; set once.
    pub fn set_top(top: std::sync::Arc<dyn StackTop>) {
        let _ = TOP.set(top);
    }

    thread_local! {
        /// The slot the user panel render running on this thread returns through, until the
        /// wrapper has drawn for it (0: none, or already drawn).
        static SLOT: Cell<usize> = const { Cell::new(0) };
    }

    /// Restores the thread's slot when the render returns or unwinds.
    struct Marked(usize);

    impl Drop for Marked {
        fn drop(&mut self) {
            SLOT.set(self.0);
        }
    }

    /// Prepares the two hooks; the caller installs the set. Both or none: on an error the set
    /// is as it was. What they draw is given by [`set_drawing`] and [`set_top`].
    ///
    /// # Safety
    /// `render` and `wrap` must be the entries `phoecord_sigs::locate::user_panel` found (the
    /// user panel render, and the function its last call reaches).
    pub unsafe fn prepare(set: &mut HookSet, render: usize, wrap: usize) -> Result<(), HookError> {
        let kept = set.len();
        // SAFETY: forwarded from the caller's contract; `marked_render` and `wrapped` have the
        // ABI of the functions they cover and pass their arguments on unchanged.
        let hooks = unsafe {
            set.add(render as *const (), marked_render as RenderFn as *const ())
                .and_then(|hook| {
                    RENDER.store(hook.original() as usize, Ordering::Release);
                    set.add(wrap as *const (), wrapped as WrapFn as *const ())
                })
        };
        match hooks {
            Ok(hook) => {
                WRAP.store(hook.original() as usize, Ordering::Release);
                ARMED.store(true, Ordering::Release);
                Ok(())
            }
            Err(e) => {
                let _ = set.roll_back(kept);
                Err(e)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe extern "C-unwind" fn marked_render(
        out: usize,
        a1: usize,
        a2: usize,
        a3: usize,
        a4: usize,
        a5: usize,
        a6: usize,
        a7: usize,
    ) -> usize {
        let _restore = Marked(SLOT.replace(out));
        // SAFETY: the trampoline stored before install, called with the arguments given here.
        unsafe {
            let original: RenderFn = std::mem::transmute(RENDER.load(Ordering::Acquire));
            original(out, a1, a2, a3, a4, a5, a6, a7)
        }
    }

    unsafe extern "C-unwind" fn wrapped(slot: usize, stack: usize, rc: usize) -> usize {
        // Only the render's own last call, and only once per render.
        let mut top = None;
        if slot != 0 && SLOT.get() == slot {
            SLOT.set(0);
            if let Some(drawing) = DRAWING.get() {
                let room = TOP.get().map_or(0.0, |top| top.room());
                // SAFETY: the render that is running hands the wrapper its finished stack `Div`
                // here, on this thread; the builders are the client's own.
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                    drawing.on_wrap(stack, room)
                }));
            }
            if let Some(placed) = TOP.get() {
                // SAFETY: as above.
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                    placed.begin(stack)
                }));
                top = Some(placed);
            }
        }
        // SAFETY: the trampoline stored before install, called with the arguments given here.
        let returned = unsafe {
            let original: WrapFn = std::mem::transmute(WRAP.load(Ordering::Acquire));
            original(slot, stack, rc)
        };
        if let Some(top) = top {
            // SAFETY: `slot` is the return slot of the render `begin` was told about, which the
            // client's call has just filled.
            let _ =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe { top.end(slot) }));
        }
        returned
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hooks::element::{ABSOLUTE, CHILDREN, PIXELS, stand_in};
    use std::sync::{Arc, Mutex};

    /// Readable everywhere at 8-byte steps: any address is "a live Div".
    struct Anywhere;

    impl Memory for Anywhere {
        fn read(&self, _addr: usize, buf: &mut [u8]) -> bool {
            buf.fill(0);
            true
        }
    }

    struct Nowhere;

    impl Memory for Nowhere {
        fn read(&self, _addr: usize, _buf: &mut [u8]) -> bool {
            false
        }
    }

    /// A stand-in `Div`, leaked: its address is a live stack.
    fn div() -> usize {
        let div = Box::leak(Box::new([0u64; 0x90 / 8]));
        let location = [0u64; 4];
        // SAFETY: the stand-in `div` fills the slot and reads the location's line.
        unsafe { (stand_in::BUILDERS.div)(div.as_mut_ptr() as usize, location.as_ptr() as usize) };
        div.as_ptr() as usize
    }

    fn texts() -> Vec<String> {
        stand_in::take()
            .into_iter()
            .filter_map(|c| match c {
                stand_in::Call::Text { text, .. } => Some(text),
                _ => None,
            })
            .collect()
    }

    fn drawing(
        secs: Option<u64>,
        builders: Builders,
    ) -> (Drawing<Anywhere>, Arc<Mutex<Vec<String>>>) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let sink = lines.clone();
        let log: LogFn = Arc::new(move |line: &str| sink.lock().unwrap().push(line.into()));
        let elapsed: Arc<dyn Elapsed> = Arc::new(move || secs.map(Duration::from_secs));
        (
            Drawing::new(Anywhere, builders, elapsed, Format::Stopwatch, log),
            lines,
        )
    }

    #[test]
    fn the_time_is_pinned_onto_the_stack_from_its_top_left() {
        stand_in::take();
        stand_in::take_looks();
        // SAFETY: the stand-in builders; the stack is only an address they record.
        let drawn = unsafe {
            draw(
                &stand_in::BUILDERS,
                &Anywhere,
                0x2000,
                Duration::from_secs(3600 + 62),
                false,
                0.0,
                Format::Stopwatch,
            )
        };
        assert_eq!(drawn, Ok(true));
        let looks = stand_in::take_looks();
        let pinned = looks
            .iter()
            .find(|l| l.layout.position == ABSOLUTE)
            .expect("one div is pinned");
        assert_eq!(pinned.layout.top, (PIXELS, AT.top));
        assert_eq!(pinned.layout.right, (PIXELS, AT.right));
        let calls = stand_in::take();
        assert!(matches!(
            calls.last(),
            Some(stand_in::Call::Push { children, .. }) if *children == 0x2000 + CHILDREN
        ));
    }

    #[test]
    fn while_streaming_the_time_moves_down_past_the_streams_panel() {
        stand_in::take();
        stand_in::take_looks();
        // SAFETY: as above.
        let drawn = unsafe {
            draw(
                &stand_in::BUILDERS,
                &Anywhere,
                0x2000,
                Duration::from_secs(5),
                true,
                0.0,
                Format::Stopwatch,
            )
        };
        assert_eq!(drawn, Ok(true));
        let looks = stand_in::take_looks();
        let pinned = looks
            .iter()
            .find(|l| l.layout.position == ABSOLUTE)
            .expect("one div is pinned");
        assert_eq!(pinned.layout.top, (PIXELS, AT.top + STREAM_PANEL));
        assert_eq!(pinned.layout.right, (PIXELS, AT.right));
    }

    #[test]
    fn the_time_moves_down_by_the_room_of_the_card_above_the_voice_panel() {
        stand_in::take();
        stand_in::take_looks();
        // SAFETY: as above.
        let drawn = unsafe {
            draw(
                &stand_in::BUILDERS,
                &Anywhere,
                0x2000,
                Duration::from_secs(5),
                false,
                112.0,
                Format::Stopwatch,
            )
        };
        assert_eq!(drawn, Ok(true));
        let looks = stand_in::take_looks();
        let pinned = looks
            .iter()
            .find(|l| l.layout.position == ABSOLUTE)
            .expect("one div is pinned");
        assert_eq!(pinned.layout.top, (PIXELS, AT.top + 112.0));
    }

    #[test]
    fn the_pieces_of_the_time_are_the_calls_pieces() {
        stand_in::take();
        // SAFETY: as above.
        let drawn = unsafe {
            draw(
                &stand_in::BUILDERS,
                &Anywhere,
                0x2000,
                Duration::from_secs(65),
                false,
                0.0,
                Format::Stopwatch,
            )
        };
        assert_eq!(drawn, Ok(true));
        assert_eq!(texts(), ["01", ":", "05"]);
    }

    #[test]
    fn a_stack_that_is_no_pointer_to_a_div_is_not_drawn_on() {
        stand_in::take();
        let at = |stack, mem: &dyn Memory| {
            // SAFETY: as above.
            unsafe {
                draw(
                    &stand_in::BUILDERS,
                    mem,
                    stack,
                    Duration::from_secs(1),
                    false,
                    0.0,
                    Format::Stopwatch,
                )
            }
        };
        assert_eq!(at(0, &Anywhere), Err(ElementError::Unreadable));
        assert_eq!(at(0x2001, &Anywhere), Err(ElementError::Unreadable));
        assert_eq!(at(0x2000, &Nowhere), Err(ElementError::Unreadable));
        assert!(stand_in::take().is_empty());
    }

    #[test]
    fn without_the_style_layout_nothing_is_pinned() {
        stand_in::take();
        let plain = Builders {
            layout: false,
            ..stand_in::BUILDERS
        };
        // SAFETY: as above.
        let drawn = unsafe {
            draw(
                &plain,
                &Anywhere,
                0x2000,
                Duration::from_secs(5),
                false,
                0.0,
                Format::Stopwatch,
            )
        };
        assert_eq!(drawn, Ok(false));
        assert!(!stand_in::take().iter().any(
            |c| matches!(c, stand_in::Call::Push { children, .. } if *children == 0x2000 + CHILDREN)
        ));
    }

    #[test]
    fn the_wrap_draws_only_in_a_call_and_says_so_once() {
        take_drawn();
        let (idle, lines) = drawing(None, stand_in::BUILDERS);
        // SAFETY: the stand-in builders over an address they only record.
        unsafe { idle.on_wrap(div(), 0.0) };
        assert!(!take_drawn());
        let (busy, _) = drawing(Some(7), stand_in::BUILDERS);
        // SAFETY: as above.
        unsafe { busy.on_wrap(div(), 0.0) };
        assert!(take_drawn());
        assert!(!take_drawn(), "reading it clears it");
        assert!(lines.lock().unwrap().is_empty());
    }

    #[test]
    fn a_refusal_is_logged_once_and_leaves_the_overlay_to_draw() {
        take_drawn();
        let plain = Builders {
            layout: false,
            ..stand_in::BUILDERS
        };
        let (hook, lines) = drawing(Some(7), plain);
        // SAFETY: as above.
        unsafe {
            hook.on_wrap(div(), 0.0);
            hook.on_wrap(div(), 0.0);
        }
        assert!(!take_drawn());
        let lines = lines.lock().unwrap();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("the overlay draws the time"));
    }
}
