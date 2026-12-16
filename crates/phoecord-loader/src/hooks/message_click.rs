//! MessageClickActions' click on a message row (task 2.4.18), on the view-render wrap of 2.3.10.
//!
//! Vencord's plugin listens to a click on any message and to Backspace. Phoenix draws a row with
//! `RowView` ([`View::MessageRow`]); after its render the hook puts the row's element in a
//! `div` that takes the click ([`Builders::clickable`], as 2.4.16 does for avatars). The `div`'s
//! listener gets GPUI's `ClickEvent`, so the click count and Ctrl/Shift come from the client's
//! own click ([`crate::hooks::click::last_click`]); Backspace is not part of a click, so it is
//! the keyboard's state at that moment (`GetAsyncKeyState`; Vencord tracks the same thing with
//! its own key listener). When the event cannot be read (a layout the loader does not know) the
//! count comes from the time between clicks on the row and the system's double click time, and
//! Ctrl and Shift from the keyboard.
//!
//! A click that cannot do anything (a single click without Backspace) stops here. Any other is
//! sent to the `message_click_actions` plugin as a [`phoecord_core::UiEvent::MessageClick`] on a
//! thread of its own (the UI thread must not wait for the plugin's REST call); the plugin
//! decides ([`phoecord_plugins::message_click_actions::decide`]) and acts.
//!
//! A double click that is no delete (no Backspace) is carried out inside the click's listener,
//! on the UI thread: the plugin decides at once (it calls no REST for a reply or an edit), and
//! what it asks of the client's own reply and edit commands ([`super::message_command`]) runs
//! with the listener's window and app, as the client's own menu items run it. On the proxy
//! transport the plugin runs in the proxy: the click goes there by pipe (`message.click`), and
//! the listener waits a moment for the commands the plugin answers with
//! (`crate::worker::message_click_to_proxy`).
//!
//! The row's message id is read as in [`super::message_row::row_message`]. Not run on Phoenix
//! (2.5.1): whether the wrapper changes the row's layout, and the click event's layout.

use crate::found::View;
use crate::hooks::abi::Memory;
use crate::hooks::click::{self, Detail};
use crate::hooks::element::{Builders, Click, ElementError, intern};
use crate::hooks::guard::LogFn;
use crate::hooks::message_row::row_message;
use crate::hooks::view_wrap::{RenderCall, ViewHook, ViewHooks};
use crate::ui::actions::Actions;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The click keys of the message rows: past the avatars'.
pub const ROW_CLICK_KEYS: usize = click::ROUTED_KEYS + (5 << 20);

/// Windows' virtual-key codes the hook reads.
pub const VK_BACK: u16 = 0x08;
pub const VK_SHIFT: u16 = 0x10;
pub const VK_CONTROL: u16 = 0x11;

/// A click that can do something, as the plugin gets it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Press {
    pub message: u64,
    pub count: u32,
    pub ctrl: bool,
    pub shift: bool,
    pub backspace: bool,
}

/// Whether a key is down now.
pub type Held = fn(u16) -> bool;

/// The keyboard's state, for real.
#[cfg(windows)]
pub fn held(vk: u16) -> bool {
    // SAFETY: a plain query of the key state.
    unsafe {
        windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(i32::from(vk)) as u16
            & 0x8000
            != 0
    }
}

#[cfg(not(windows))]
pub fn held(_vk: u16) -> bool {
    false
}

/// The system's double click time.
#[cfg(windows)]
pub fn double_click_time() -> Duration {
    // SAFETY: a plain query.
    let ms = unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() };
    Duration::from_millis(u64::from(ms))
}

#[cfg(not(windows))]
pub fn double_click_time() -> Duration {
    Duration::from_millis(500)
}

/// Counts clicks on one row in a row, for when the client's own count cannot be read.
#[derive(Default)]
struct Counter {
    last: Option<(u64, Instant, u32)>,
}

impl Counter {
    fn count(&mut self, message: u64, now: Instant, within: Duration) -> u32 {
        let count = match self.last {
            Some((m, at, n)) if m == message && now.duration_since(at) <= within => n + 1,
            _ => 1,
        };
        self.last = Some((message, now, count));
        count
    }
}

/// The click keys and what a click does, shared by the draws and the clicks.
pub struct RowClicks {
    messages: Mutex<Actions<u64>>,
    counter: Mutex<Counter>,
    held: Held,
    double_click: fn() -> Duration,
    send: Box<dyn Fn(Press) + Send + Sync>,
}

impl RowClicks {
    /// `send` takes each click that can do something, off the UI thread's time.
    pub fn new(send: impl Fn(Press) + Send + Sync + 'static) -> Arc<RowClicks> {
        RowClicks::with(held, double_click_time, send)
    }

    pub fn with(
        held: Held,
        double_click: fn() -> Duration,
        send: impl Fn(Press) + Send + Sync + 'static,
    ) -> Arc<RowClicks> {
        Arc::new(RowClicks {
            messages: Mutex::default(),
            counter: Mutex::default(),
            held,
            double_click,
            send: Box::new(send),
        })
    }

    fn key(&self, message: u64) -> usize {
        self.messages
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .key(&message)
    }

    /// The click of `key` (less [`ROW_CLICK_KEYS`]); `detail` is the client's own count and
    /// modifiers, when they could be read.
    pub fn press(&self, key: usize, detail: Option<Detail>, now: Instant) {
        let message = self
            .messages
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .copied();
        let Some(message) = message else { return };
        let backspace = (self.held)(VK_BACK);
        let (count, ctrl, shift) = match detail {
            Some(d) => (d.count, d.ctrl, d.shift),
            None => {
                let within = (self.double_click)();
                let count = self
                    .counter
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .count(message, now, within);
                (count, (self.held)(VK_CONTROL), (self.held)(VK_SHIFT))
            }
        };
        // Nothing is done for a single click without Backspace: do not wake the plugin.
        if !backspace && count < 2 {
            return;
        }
        (self.send)(Press {
            message,
            count,
            ctrl,
            shift,
            backspace,
        });
    }

    /// Routes the rows' clicks here.
    pub fn route(self: &Arc<RowClicks>) -> bool {
        let clicks = self.clone();
        click::route(ROW_CLICK_KEYS, move |key, _app| {
            clicks.press(key, click::last_click(), Instant::now());
        })
    }
}

/// The row surface.
pub struct RowClickHook<M> {
    memory: M,
    builders: Builders,
    clicks: Arc<RowClicks>,
    log: LogFn,
    off: AtomicBool,
    /// Rows drawn, so the pane handle is looked for again now and then.
    drawn: AtomicU32,
    /// Whether a handle found in a row was said.
    pane_said: AtomicBool,
}

/// The row and the composer look for the chat pane's handle on their first [`SCAN_FIRST`] draws,
/// then once every this many: a deep search is a few hundred small reads, not for every frame.
const RESCAN_EVERY: u32 = 64;
/// Draws searched one after another at the start.
const SCAN_FIRST: u32 = 16;

/// Whether the `nth` draw searches for the pane's handle.
fn rescan(nth: u32) -> bool {
    nth < SCAN_FIRST || nth.is_multiple_of(RESCAN_EVERY)
}

impl<M: Memory + Send + Sync + 'static> RowClickHook<M> {
    /// # Safety
    /// `builders` must be the client's own functions (with the click functions), and the hook
    /// may run only around `RowView`'s render, on the thread that draws it, with the
    /// [`RenderCall`] of that call.
    pub unsafe fn new(
        memory: M,
        builders: Builders,
        clicks: Arc<RowClicks>,
        log: LogFn,
    ) -> RowClickHook<M> {
        RowClickHook {
            memory,
            builders,
            clicks,
            log,
            off: AtomicBool::new(false),
            drawn: AtomicU32::new(0),
            pane_said: AtomicBool::new(false),
        }
    }
}

impl<M: Memory + Send + Sync + 'static> ViewHook for RowClickHook<M> {
    fn after(&self, call: &RenderCall) {
        if self.off.load(Ordering::Acquire) || self.builders.clicks.is_none() {
            return;
        }
        let Some(message) = row_message(&self.memory, call.state) else {
            return;
        };
        // The reply and edit commands of the double click need the chat pane's handle, which a
        // row may hold, or a struct it points to (`message_command`); the composer and a message
        // menu's build give it too.
        let commands = crate::hooks::message_command::shared();
        if commands.is_configured() {
            let nth = self.drawn.fetch_add(1, Ordering::Relaxed);
            if rescan(nth)
                && commands.scan_deep(&self.memory, call.state)
                && !self.pane_said.swap(true, Ordering::Relaxed)
            {
                (self.log)("message row clicks: chat pane found from a message row");
            }
        }
        let key = self.clicks.key(message);
        let Some(id) = intern(&format!("phoecord-row-click-{key}")) else {
            return;
        };
        let click = Click {
            id,
            key: ROW_CLICK_KEYS + key,
        };
        // SAFETY: what `new` requires: the client's builders, right after the row's render
        // wrote its element to `out`, on the UI thread.
        let done = unsafe { self.builders.clickable(&self.memory, call.out, click) };
        if let Err(e) = done
            && !self.off.swap(true, Ordering::AcqRel)
        {
            let why = match e {
                ElementError::Unreadable => "the render's output cannot be read",
                ElementError::NotAnElement => "the render's output is not an element",
                ElementError::NoText => "no text element",
            };
            (self.log)(&format!("message row clicks: off ({why})"));
        }
    }
}

/// Registers the surface on [`View::MessageRow`]. Add it after the other row surfaces, so the
/// `div` takes the row as they left it. The composer, drawn with the chat pane, looks for the
/// pane's handle too ([`PaneScan`]), so a double click works before any message menu was opened.
///
/// # Safety
/// As [`RowClickHook::new`].
pub unsafe fn add<M: Memory + Clone + Send + Sync + 'static>(
    hooks: &mut ViewHooks,
    memory: M,
    builders: Builders,
    clicks: Arc<RowClicks>,
    log: LogFn,
) {
    // SAFETY: forwarded from the caller's contract.
    let hook = unsafe { RowClickHook::new(memory.clone(), builders, clicks, log.clone()) };
    hooks.add(View::MessageRow, hook);
    hooks.add(
        View::Composer,
        PaneScan {
            memory,
            log,
            said: AtomicBool::new(false),
            drawn: AtomicU32::new(0),
        },
    );
}

/// Looks for the chat pane's handle in the composer's state (and one pointer away), until one is
/// known. Reads only.
pub struct PaneScan<M> {
    memory: M,
    log: LogFn,
    said: AtomicBool,
    drawn: AtomicU32,
}

impl<M: Memory + Send + Sync + 'static> ViewHook for PaneScan<M> {
    fn after(&self, call: &RenderCall) {
        let commands = crate::hooks::message_command::shared();
        if commands.is_configured()
            && !commands.has_handle()
            && rescan(self.drawn.fetch_add(1, Ordering::Relaxed))
            && commands.scan_deep(&self.memory, call.state)
            && !self.said.swap(true, Ordering::Relaxed)
        {
            (self.log)("message row clicks: chat pane found from the composer");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hooks::element::stand_in;
    use crate::hooks::message_row::ROW_MESSAGE_ID;
    use std::collections::HashMap;

    const MESSAGE: u64 = 715_548_813_896_581_222;

    fn nothing_held(_: u16) -> bool {
        false
    }
    fn backspace_held(vk: u16) -> bool {
        vk == VK_BACK
    }
    fn ctrl_held(vk: u16) -> bool {
        vk == VK_CONTROL
    }
    fn half_a_second() -> Duration {
        Duration::from_millis(500)
    }

    fn recorder(held: Held) -> (Arc<RowClicks>, Arc<Mutex<Vec<Press>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        let clicks = RowClicks::with(held, half_a_second, move |p| sink.lock().unwrap().push(p));
        (clicks, seen)
    }

    fn double(shift: bool) -> Option<Detail> {
        Some(Detail {
            count: 2,
            ctrl: false,
            alt: false,
            shift,
        })
    }

    #[test]
    fn a_double_click_with_the_clients_count_and_modifiers_is_sent() {
        let (clicks, seen) = recorder(nothing_held);
        let key = clicks.key(MESSAGE);
        clicks.press(key, double(true), Instant::now());
        assert_eq!(
            *seen.lock().unwrap(),
            [Press {
                message: MESSAGE,
                count: 2,
                ctrl: false,
                shift: true,
                backspace: false
            }]
        );
    }

    #[test]
    fn a_single_click_is_sent_only_with_backspace_held() {
        let single = Some(Detail {
            count: 1,
            ..Detail::default()
        });
        let (clicks, seen) = recorder(nothing_held);
        let key = clicks.key(MESSAGE);
        clicks.press(key, single, Instant::now());
        assert!(seen.lock().unwrap().is_empty());
        let (clicks, seen) = recorder(backspace_held);
        let key = clicks.key(MESSAGE);
        clicks.press(key, single, Instant::now());
        let sent = seen.lock().unwrap();
        assert_eq!((sent.len(), sent[0].backspace, sent[0].count), (1, true, 1));
    }

    #[test]
    fn a_key_that_stands_for_nothing_is_ignored() {
        let (clicks, seen) = recorder(backspace_held);
        clicks.press(7, double(false), Instant::now());
        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    fn without_a_readable_event_the_count_comes_from_the_time_between_clicks() {
        let (clicks, seen) = recorder(ctrl_held);
        let key = clicks.key(MESSAGE);
        let start = Instant::now();
        clicks.press(key, None, start);
        assert!(seen.lock().unwrap().is_empty(), "the first click");
        clicks.press(key, None, start + Duration::from_millis(300));
        let sent = seen.lock().unwrap().clone();
        assert_eq!(sent.len(), 1);
        assert_eq!(
            (sent[0].count, sent[0].ctrl, sent[0].shift),
            (2, true, false)
        );
        // Too late: a new first click; another row: a first click too.
        clicks.press(key, None, start + Duration::from_secs(2));
        let other = clicks.key(MESSAGE + 1);
        clicks.press(other, None, start + Duration::from_secs(2));
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    /// Byte-addressed memory of a test.
    #[derive(Default)]
    struct Bytes(HashMap<usize, u8>);

    impl Memory for Bytes {
        fn read(&self, addr: usize, buf: &mut [u8]) -> bool {
            buf.iter_mut().enumerate().all(|(i, b)| {
                self.0.get(&(addr + i)).is_some_and(|v| {
                    *b = *v;
                    true
                })
            })
        }
    }

    impl Bytes {
        fn put_word(&mut self, at: usize, w: u64) {
            for (i, b) in w.to_le_bytes().iter().enumerate() {
                self.0.insert(at + i, *b);
            }
        }
    }

    const STATE: usize = 0x1000;

    fn call(out: usize) -> RenderCall {
        RenderCall {
            view: View::MessageRow,
            out,
            state: STATE,
            window: 0,
            cx: 0,
        }
    }

    #[test]
    fn a_row_with_a_message_is_wrapped_in_a_clickable_div_and_another_is_left_alone() {
        let log: LogFn = Arc::new(|_| {});
        let original = [0x11usize, 0x22, 0x33, 0];
        for (id, wrapped) in [(MESSAGE, true), (12, false)] {
            let mut out = original;
            let at = (&raw mut out) as usize;
            let mut m = Bytes::default();
            m.put_word(STATE + ROW_MESSAGE_ID, id);
            for (i, w) in original.iter().enumerate() {
                m.put_word(at + 8 * i, *w as u64);
            }
            let (clicks, _) = recorder(nothing_held);
            // SAFETY: the stand-in builders over buffers of this test.
            let hook = unsafe { RowClickHook::new(m, stand_in::BUILDERS, clicks, log.clone()) };
            stand_in::take();
            hook.after(&call(at));
            let calls = stand_in::take();
            assert_eq!(out != original, wrapped, "id {id}");
            assert_eq!(!calls.is_empty(), wrapped, "id {id}");
        }
    }

    #[test]
    fn an_output_that_is_no_element_turns_the_surface_off_once() {
        let said = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = said.clone();
        let log: LogFn = Arc::new(move |l: &str| sink.lock().unwrap().push(l.into()));
        let mut m = Bytes::default();
        m.put_word(STATE + ROW_MESSAGE_ID, MESSAGE);
        let (clicks, _) = recorder(nothing_held);
        // SAFETY: the stand-in builders; `out` is not readable, so nothing is called.
        let hook = unsafe { RowClickHook::new(m, stand_in::BUILDERS, clicks, log) };
        for _ in 0..2 {
            hook.after(&call(0xdead_0000));
        }
        assert_eq!(said.lock().unwrap().len(), 1);
        assert!(hook.off.load(Ordering::Acquire));
    }
}
