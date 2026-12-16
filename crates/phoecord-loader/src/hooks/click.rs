//! A click on a `Div` PhoeCord built (task 2.3.24), from the static pass on Phoenix `0.1.0.2208`
//! (private recon note `gpui-primitives-2.3.24-2026-12-01.md`).
//!
//! GPUI calls a `Div`'s click listeners on a left click that went down and up on it. It keeps the
//! press between the two under the element's id, so a `Div` without an id gets no click. So
//! [`Clicks::attach`] writes both into the `Div`'s interactivity: an id at [`ELEMENT_ID`] and one
//! `Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>` at [`CLICK_LISTENERS`].
//!
//! The listener list is a `Vec` the client frees, so its buffer comes from the client's
//! allocator. The `Rc` is built as in [`crate::hooks::switch`]: a box of PhoeCord's memory with a
//! strong count the client can never bring to zero, so it is never dropped or freed there. A click
//! only tells [`set_handler`]'s handler the key. The page shows a change at its next render, which
//! GPUI's click handling asks for; that is **not confirmed on a running Phoenix** (2.5.1), and
//! neither is the click itself.
//!
//! **What the click carried** (2.4.18): the listener's second argument is the client's
//! `ClickEvent`, whose first part is the mouse-up (`click_count`, then the button and the
//! modifiers). [`read_event`] decodes it and [`last_click`] gives the click being dispatched to
//! a handler (private recon note `re-2-4-18-click-event-2026-12-06.md`; the layout is read from
//! the up-closure `0x8439be0`, not run live).
//!
//! Locators: [`crate::found::ElementClicks`] (`element_click`, `element_id`: the two offsets).

use super::element::{Accessor, SharedString};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock, PoisonError};

/// In a `Div`'s interactivity: `Option<ElementId>`, [`ID_LEN`] bytes whose first is
/// [`NO_ID`] for `None`.
pub const ELEMENT_ID: usize = 0x390;
const ID_LEN: usize = 0x28;
const NO_ID: u8 = 0xff;
/// `ElementId::Name`: this tag byte, then at 8 its `SharedString`.
const NAME: u8 = 2;
/// In a `Div`'s interactivity: the click listeners, a `Vec` (capacity, pointer, length).
pub const CLICK_LISTENERS: usize = 0x2e8;
/// An empty `Vec`'s pointer: the element's alignment.
const NOTHING: usize = 8;
/// One listener: the `Rc` pointer, then the vtable.
const LISTENER: usize = 16;
/// The most distinct keys [`callback`] makes boxes for; each is a few words, never freed.
pub const CALLBACKS: usize = 4096;
/// So large that the client's counting never reaches zero.
const STRONG: usize = 1 << 60;

/// In the count-first `ClickEvent`: the click count, a `usize` (1 single, 2 double).
pub const EVENT_COUNT: usize = 0x00;
/// In the `ClickEvent`: the five modifier bytes, `control, alt, shift, platform, function`.
pub const EVENT_MODIFIERS: usize = 0x11;

/// Window position (two `f32`s) in a count-first event. On Linux Stable 2.0.101652
/// the position and count words are swapped. The modifiers follow both words.
pub const EVENT_POSITION: usize = 0x08;

/// The count and the modifiers of one click.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Detail {
    pub count: u32,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

/// Decodes the `ClickEvent` at `event`. `None` for no event (a null or low address) or bytes
/// that cannot be a count and five flags: a layout this does not know is not trusted.
///
/// # Safety
/// `event` must be null, a small number, or point at memory readable for [`EVENT_MODIFIERS`] + 5
/// bytes: the client's `&ClickEvent` while it calls a listener.
pub unsafe fn read_event(event: usize) -> Option<Detail> {
    // SAFETY: the caller's contract.
    unsafe { event_fields(event) }.map(|(detail, _)| detail)
}

/// Mouse-up position in window pixels, if this is a recognised click.
///
/// # Safety
/// As [`read_event`].
pub unsafe fn read_position(event: usize) -> Option<(f32, f32)> {
    // SAFETY: the caller's contract.
    unsafe { event_fields(event) }?.1
}

/// # Safety
/// As [`read_event`].
unsafe fn event_fields(event: usize) -> Option<(Detail, Option<(f32, f32)>)> {
    if event < 0x10000 {
        return None;
    }
    // SAFETY: the caller's contract. Both layouts use the same first 22 bytes.
    let (first, second, mods) = unsafe {
        let base = event as *const u8;
        (
            base.add(EVENT_COUNT).cast::<usize>().read_unaligned(),
            base.add(EVENT_POSITION).cast::<usize>().read_unaligned(),
            base.add(EVENT_MODIFIERS).cast::<[u8; 5]>().read_unaligned(),
        )
    };
    let position = |word: usize| {
        let x = f32::from_bits(word as u32);
        let y = f32::from_bits((word as u64 >> 32) as u32);
        let plausible = |v: f32| v.is_finite() && (-1.0..=20_000.0).contains(&v);
        (plausible(x) && plausible(y)).then_some((x, y))
    };
    if let Some(detail) = decode(first, mods) {
        return Some((detail, position(second)));
    }
    // Linux Stable 2.0.101652 puts the position first. Only trust that alternative when
    // both the position and the count/modifiers are plausible.
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        return Some((decode(second, mods)?, Some(position(first)?)));
    }
    None
}

fn decode(count: usize, mods: [u8; 5]) -> Option<Detail> {
    if !(1..=64).contains(&count) || mods.iter().any(|b| *b > 1) {
        return None;
    }
    Some(Detail {
        count: count as u32,
        ctrl: mods[0] == 1,
        alt: mods[1] == 1,
        shift: mods[2] == 1,
    })
}

thread_local! {
    /// The click a handler is being called for.
    static LAST: std::cell::Cell<Option<Detail>> = const { std::cell::Cell::new(None) };
    /// Where that click's mouse-up was, in window pixels, when it could be read.
    static POSITION: std::cell::Cell<Option<(f32, f32)>> = const { std::cell::Cell::new(None) };
    /// The `&mut Window` and `&mut App` of that click's listener call.
    static CONTEXT: std::cell::Cell<Option<(usize, usize)>> = const { std::cell::Cell::new(None) };
}

/// The count and modifiers of the click whose handler is running, on the client's UI thread;
/// `None` outside a handler or when the event could not be read.
pub fn last_click() -> Option<Detail> {
    LAST.with(|l| l.get())
}

/// The window position of the current mouse-up, for popup placement and diagnostics.
/// `None` outside a handler or when it could not be read.
pub fn last_position() -> Option<(f32, f32)> {
    POSITION.with(|p| p.get())
}

/// The window and app of the click whose handler is running, on the client's UI thread, as the
/// client passed them to the listener; `None` outside a handler. What the client's own listeners
/// (a menu item's) are called with, so a handler may call the client's commands with them.
pub fn last_context() -> Option<(usize, usize)> {
    CONTEXT.with(|c| c.get())
}

/// The client's `__rust_alloc(size, align)`.
pub type Alloc = unsafe extern "C-unwind" fn(usize, usize) -> usize;
/// `Fn::call(data, event, window, app)`.
type CallFn = unsafe extern "C-unwind" fn(*const usize, usize, usize, usize);

/// A Rust `dyn Fn` vtable: no drop glue, size, alignment, `call_once`, `call_mut`, `call`.
#[repr(C)]
struct VTable {
    drop_in_place: usize,
    size: usize,
    align: usize,
    call_once: CallFn,
    call_mut: CallFn,
    call: CallFn,
}

static VTABLE: VTable = VTable {
    drop_in_place: 0,
    size: size_of::<usize>(),
    align: align_of::<usize>(),
    call_once: on_click,
    call_mut: on_click,
    call: on_click,
};

/// The `RcBox` behind a listener: both counts, then the closure's data (the key).
#[repr(C)]
struct RcBox {
    strong: usize,
    weak: usize,
    key: usize,
}

type Handler = Box<dyn Fn(usize) + Send + Sync>;
static HANDLER: OnceLock<Handler> = OnceLock::new();

/// What a click does: `handler(key)`, on the client's UI thread, inside its click dispatch. The
/// first call wins. A key a [`route`] covers goes there instead.
pub fn set_handler(handler: impl Fn(usize) + Send + Sync + 'static) {
    let _ = HANDLER.set(Box::new(handler));
}

/// The keys from here up are routed ([`route`]); the settings pages' keys stay far below.
pub const ROUTED_KEYS: usize = 1 << 40;

/// A routed click: its key less the route's base, and the client's `&mut App` (to notify a view,
/// `crate::hooks::frames::notify`).
type Routed = std::sync::Arc<dyn Fn(usize, usize) + Send + Sync>;

fn routes() -> &'static Mutex<Vec<(usize, Routed)>> {
    static ROUTES: OnceLock<Mutex<Vec<(usize, Routed)>>> = OnceLock::new();
    ROUTES.get_or_init(Mutex::default)
}

/// Sends the clicks of keys from `base` (at least [`ROUTED_KEYS`]) up to the next routed base to
/// `handler`, which is told the key less `base` and the client's `&mut App`: a surface other than
/// the settings pages (the message rows of 2.4.9) gets clicks of its own. A second route at the
/// same base replaces the first. `false` for a base below [`ROUTED_KEYS`].
pub fn route(base: usize, handler: impl Fn(usize, usize) + Send + Sync + 'static) -> bool {
    if base < ROUTED_KEYS {
        return false;
    }
    let mut routes = routes().lock().unwrap_or_else(PoisonError::into_inner);
    routes.retain(|(b, _)| *b != base);
    routes.push((base, std::sync::Arc::new(handler)));
    routes.sort_by_key(|(b, _)| *b);
    true
}

/// Calls the handler `key` goes to.
fn dispatch(key: usize, app: usize) {
    if key >= ROUTED_KEYS {
        let handler = {
            let routes = routes().lock().unwrap_or_else(PoisonError::into_inner);
            routes
                .iter()
                .rev()
                .find(|(base, _)| *base <= key)
                .map(|(base, h)| (*base, h.clone()))
        };
        // Called with the lock released: a handler may route again.
        if let Some((base, handler)) = handler {
            handler(key - base, app);
        }
        return;
    }
    if let Some(handler) = HANDLER.get() {
        handler(key);
    }
}

unsafe extern "C-unwind" fn on_click(data: *const usize, event: usize, window: usize, app: usize) {
    // SAFETY: the client calls this through `VTABLE` only, with `data` pointing at the `key` of
    // one of the boxes `callback` leaked.
    let key = unsafe { *data };
    // Nothing may unwind into the client's click dispatch.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: `event` is the `&ClickEvent` the client passes its listeners.
        let fields = unsafe { event_fields(event) };
        LAST.with(|l| l.set(fields.map(|(click, _)| click)));
        POSITION.with(|p| p.set(fields.and_then(|(_, position)| position)));
        CONTEXT.with(|c| c.set(Some((window, app))));
        dispatch(key, app);
        CONTEXT.with(|c| c.set(None));
        POSITION.with(|p| p.set(None));
        LAST.with(|l| l.set(None));
    }));
}

/// The `Rc<dyn Fn>` that reports `key`: the address of its box. One box per key, kept for the life
/// of the process; `None` once [`CALLBACKS`] keys have one.
fn callback(key: usize) -> Option<usize> {
    static BOXES: OnceLock<Mutex<HashMap<usize, usize>>> = OnceLock::new();
    let mut boxes = BOXES
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(at) = boxes.get(&key) {
        return Some(*at);
    }
    if boxes.len() >= CALLBACKS {
        return None;
    }
    let boxed: &'static mut RcBox = Box::leak(Box::new(RcBox {
        strong: STRONG,
        weak: 1,
        key,
    }));
    let at = (&raw mut *boxed) as usize;
    boxes.insert(key, at);
    Some(at)
}

/// What a click needs of the client.
#[derive(Clone, Copy)]
pub struct Clicks {
    /// A `Div`'s interactivity.
    pub interactivity: Accessor,
    /// The client's `__rust_alloc`.
    pub alloc: Alloc,
}

impl Clicks {
    /// The functions at these addresses.
    ///
    /// # Safety
    /// Each address must be the entry of that client function in this process, and
    /// [`crate::found::ElementClicks`] must have been located in its build.
    #[cfg(target_pointer_width = "64")]
    pub unsafe fn at(interactivity: usize, alloc: usize) -> Clicks {
        // SAFETY: forwarded from the caller's contract; a function pointer is one address.
        unsafe {
            Clicks {
                interactivity: std::mem::transmute::<usize, Accessor>(interactivity),
                alloc: std::mem::transmute::<usize, Alloc>(alloc),
            }
        }
    }

    /// Gives the `Div` the id `id` and a listener reporting `key`. `false`, leaving it as it was,
    /// when it already has an id or a listener (or does not look fresh), the client has no memory
    /// or no box is left for `key`.
    ///
    /// `id` must differ between all the clickable `Div`s drawn at once: GPUI keeps a press under
    /// the ids from the root down, and a parent without an id adds nothing to that path. For one
    /// made at run time see [`super::element::intern`].
    ///
    /// # Safety
    /// The functions must be the client's own, `div` a `Div` `div()` has just made, and the call
    /// made on the client's UI thread during that draw.
    pub unsafe fn attach(&self, div: usize, id: &'static str, key: usize) -> bool {
        let Some(listener) = callback(key) else {
            return false;
        };
        // SAFETY: the caller's contract. Both fields are inside the interactivity and aligned to
        // 8; an unset id and an empty list own nothing; the buffer is the client's own
        // allocation of one listener, which it frees with the list.
        unsafe {
            let interactivity = (self.interactivity)(div) as *mut u8;
            let element_id = interactivity.add(ELEMENT_ID);
            let list = interactivity.add(CLICK_LISTENERS).cast::<[usize; 3]>();
            if element_id.read() != NO_ID || list.read() != [0, NOTHING, 0] {
                return false;
            }
            let buffer = (self.alloc)(LISTENER, 8) as *mut [usize; 2];
            if buffer.is_null() {
                return false;
            }
            buffer.write([listener, (&raw const VTABLE) as usize]);
            element_id.write_bytes(0, ID_LEN);
            element_id.write(NAME);
            element_id
                .add(8)
                .cast::<SharedString>()
                .write(SharedString::of(id));
            list.write([1, buffer as usize, 1]);
        }
        true
    }

    /// Gives the `Div` the element id `id` and no listener (2.4.10: a scrolling block keeps its
    /// offset under it). `false`, with nothing written, when it already has an id.
    ///
    /// # Safety
    /// As [`Clicks::attach`].
    pub unsafe fn name(&self, div: usize, id: &'static str) -> bool {
        // SAFETY: the caller's contract; the id is inside the interactivity, and an unset id
        // owns nothing.
        unsafe {
            let element_id = ((self.interactivity)(div) as *mut u8).add(ELEMENT_ID);
            if element_id.read() != NO_ID {
                return false;
            }
            element_id.write_bytes(0, ID_LEN);
            element_id.write(NAME);
            element_id
                .add(8)
                .cast::<SharedString>()
                .write(SharedString::of(id));
        }
        true
    }
}

#[cfg(test)]
pub(crate) mod stand_in {
    use super::*;

    /// What the client does on a left click: for each listener, call through the vtable with the
    /// data behind the two counts.
    ///
    /// # Safety
    /// `list` must be the three words of a list [`Clicks::attach`] wrote.
    pub unsafe fn click(list: [usize; 3]) {
        // SAFETY: forwarded; 0xE7 is no address, the event is unreadable.
        unsafe { click_with(list, 0xE7) }
    }

    /// As [`click`], with `event` the address of the `ClickEvent`.
    ///
    /// # Safety
    /// As [`click`]; `event` must be readable as [`read_event`] says, or a small number.
    pub unsafe fn click_with(list: [usize; 3], event: usize) {
        let [_, buffer, len] = list;
        for i in 0..len {
            // SAFETY: forwarded from the caller's contract.
            unsafe {
                let [rc, vtable] = *((buffer + i * LISTENER) as *const [usize; 2]);
                let vtable = vtable as *const VTable;
                assert_eq!((*vtable).align, 8, "the data follows the two counts");
                ((*vtable).call)((rc + 16) as *const usize, event, 0x71, 0xA9);
            }
        }
    }
}

#[cfg(test)]
mod tests {

    /// Every surface's click keys start at a base of their own: [`route`] keeps one handler per
    /// base, so two surfaces sharing one lose the first one's clicks.
    #[test]
    fn the_surfaces_key_bases_differ() {
        let mut bases = vec![
            ("profile", crate::hooks::profile::PROFILE_KEYS),
            ("modal", crate::hooks::modal::KEYS),
            ("avatar", crate::hooks::avatar::AVATAR_KEYS),
            ("message click", crate::hooks::message_click::ROW_CLICK_KEYS),
            ("spotify", crate::hooks::spotify_player::SPOTIFY_KEYS),
            ("toolbox", crate::hooks::toolbox::TOOLBOX_KEYS),
            (
                "gif provider",
                crate::hooks::gif_provider::GIF_PROVIDER_KEYS,
            ),
            ("role button", crate::hooks::role_button::ROLE_KEYS),
            ("role dots", crate::hooks::role_dots::DOT_KEYS),
            ("media buttons", crate::hooks::media_buttons::MEDIA_KEYS),
        ];
        #[cfg(feature = "dll")]
        bases.extend([
            ("chat bar", crate::hooks::chat_bar::CHAT_BAR_KEYS),
            ("server list", crate::hooks::server_list::RAIL_KEYS),
            ("dm headers", crate::hooks::lists::DM_HEADER_KEYS),
            ("title bar", crate::hooks::title_bar::TITLE_BAR_KEYS),
        ]);
        for (i, (a, base)) in bases.iter().enumerate() {
            assert!(*base >= ROUTED_KEYS, "{a}");
            for (b, other) in &bases[i + 1..] {
                assert_ne!(base, other, "{a} and {b} share a key base");
            }
        }
    }
    use super::*;

    #[repr(C, align(8))]
    struct Interactivity([u8; 0x4e8]);

    /// A stand-in `Div` handle is the interactivity's own address.
    unsafe extern "C-unwind" fn interactivity(div: usize) -> usize {
        div
    }

    unsafe extern "C-unwind" fn alloc(size: usize, align: usize) -> usize {
        assert_eq!((size, align), (16, 8));
        Box::leak(Box::new([0u64; 2])).as_mut_ptr() as usize
    }

    unsafe extern "C-unwind" fn no_memory(_: usize, _: usize) -> usize {
        0
    }

    const CLICKS: Clicks = Clicks {
        interactivity,
        alloc,
    };

    fn fresh() -> Box<Interactivity> {
        let mut data = Box::new(Interactivity([0; 0x4e8]));
        data.0[ELEMENT_ID] = NO_ID;
        data.0[CLICK_LISTENERS + 8] = 8;
        data
    }

    fn list(data: &Interactivity) -> [usize; 3] {
        [0, 8, 16].map(|o| {
            let at = CLICK_LISTENERS + o;
            usize::from_le_bytes(data.0[at..at + 8].try_into().unwrap())
        })
    }

    fn name(data: &Interactivity) -> (u8, u8, String) {
        // SAFETY: a static-form `SharedString` `attach` wrote at the id's eighth byte.
        unsafe {
            let id = data.0.as_ptr().add(ELEMENT_ID);
            let text = id.add(16).cast::<*const u8>().read();
            let len = id.add(24).cast::<usize>().read();
            let text = std::slice::from_raw_parts(text, len);
            (
                id.read(),
                id.add(8).read(),
                String::from_utf8_lossy(text).into_owned(),
            )
        }
    }

    #[test]
    fn a_fresh_div_gets_a_name_and_one_listener_that_reports_its_key() {
        static CLICKED: Mutex<Vec<usize>> = Mutex::new(Vec::new());
        set_handler(|key| {
            CLICKED.lock().unwrap().push(key);
            assert_ne!(key, 7002, "a panic stays on this side");
        });
        let (mut first, mut second) = (fresh(), fresh());
        for (data, id, key) in [(&mut first, "a", 7001), (&mut second, "b", 7002)] {
            let div = data.0.as_mut_ptr() as usize;
            // SAFETY: stand-in functions over a stand-in interactivity.
            assert!(unsafe { CLICKS.attach(div, id, key) });
        }
        assert_eq!(name(&first), (NAME, 0x18, "a".to_string()));
        let words = list(&first);
        assert_eq!((words[0], words[2]), (1, 1), "one listener, room for one");
        // SAFETY: the lists `attach` wrote.
        unsafe {
            stand_in::click(words);
            stand_in::click(list(&second));
            stand_in::click(words);
        }
        assert_eq!(*CLICKED.lock().unwrap(), [7001, 7002, 7001]);
    }

    #[test]
    fn a_name_alone_adds_no_listener_and_keeps_an_id_already_there() {
        let mut data = fresh();
        let div = data.0.as_mut_ptr() as usize;
        // SAFETY: stand-in functions over a stand-in interactivity.
        assert!(unsafe { CLICKS.name(div, "body") });
        assert_eq!(name(&data), (NAME, 0x18, "body".to_string()));
        assert_eq!(list(&data), [0, NOTHING, 0], "no listener");
        let before = data.0;
        // SAFETY: as above.
        assert!(!unsafe { CLICKS.name(div, "other") });
        assert!(data.0 == before, "the first id stays");
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn a_position_first_linux_click_keeps_its_count_and_modifiers() {
        let mut event = [0u8; 0x18];
        event[..4].copy_from_slice(&532.0f32.to_ne_bytes());
        event[4..8].copy_from_slice(&507.0f32.to_ne_bytes());
        event[8] = 2;
        event[EVENT_MODIFIERS + 2] = 1;
        let at = event.as_ptr() as usize;
        // SAFETY: `event` is a live 24-byte buffer for each call.
        unsafe {
            assert_eq!(read_position(at), Some((532.0, 507.0)));
            assert_eq!(
                read_event(at),
                Some(Detail {
                    count: 2,
                    shift: true,
                    ..Detail::default()
                })
            );
            event[4..8].copy_from_slice(&f32::NAN.to_ne_bytes());
            assert_eq!(read_event(event.as_ptr() as usize), None);
        }
    }

    #[test]
    fn the_click_event_is_decoded_and_given_to_the_handler_while_it_runs() {
        #[repr(C, align(8))]
        struct Event([u8; 0x18]);
        let event = |count: u8, modifier: usize, value: u8| {
            let mut event = Event([0; 0x18]);
            event.0[EVENT_COUNT] = count;
            event.0[EVENT_MODIFIERS + modifier] = value;
            event
        };
        // Shift is the third modifier.
        let double = event(2, 2, 1);
        let at = double.0.as_ptr() as usize;
        let double_shift = Detail {
            count: 2,
            ctrl: false,
            alt: false,
            shift: true,
        };
        // SAFETY: each event is 0x18 readable bytes.
        unsafe {
            assert_eq!(read_event(at), Some(double_shift));
            assert_eq!(read_event(0xE7), None, "no address");
            let odd = event(2, 0, 7);
            assert_eq!(read_event(odd.0.as_ptr() as usize), None, "not a flag");
            let none = event(0, 0, 0);
            assert_eq!(
                read_event(none.0.as_ptr() as usize),
                None,
                "a click is one or more"
            );
        }

        static SEEN: Mutex<Vec<Option<Detail>>> = Mutex::new(Vec::new());
        let base = ROUTED_KEYS + (9 << 20);
        assert!(route(base, |_, _| SEEN.lock().unwrap().push(last_click())));
        let mut data = fresh();
        let div = data.0.as_mut_ptr() as usize;
        // SAFETY: stand-in functions over a stand-in interactivity; the event is readable.
        unsafe {
            assert!(CLICKS.attach(div, "row", base + 1));
            stand_in::click_with(list(&data), at);
            stand_in::click(list(&data));
        }
        assert_eq!(*SEEN.lock().unwrap(), [Some(double_shift), None]);
        assert_eq!(last_click(), None, "nothing outside a handler");
    }

    #[test]
    fn a_routed_key_goes_to_its_route_less_the_base() {
        static ROUTED: Mutex<Vec<(char, usize, usize)>> = Mutex::new(Vec::new());
        let low = ROUTED_KEYS + (1 << 20);
        let high = low + (1 << 20);
        assert!(!route(5, |_, _| ()), "below the routed keys");
        assert!(route(high, |key, app| ROUTED
            .lock()
            .unwrap()
            .push(('h', key, app))));
        assert!(route(low, |key, app| ROUTED
            .lock()
            .unwrap()
            .push(('x', key, app))));
        assert!(route(low, |key, app| ROUTED
            .lock()
            .unwrap()
            .push(('l', key, app))));
        dispatch(low + 3, 7);
        dispatch(high, 7);
        dispatch(high + 9, 8);
        dispatch(ROUTED_KEYS + 1, 7);
        assert_eq!(
            *ROUTED.lock().unwrap(),
            [('l', 3, 7), ('h', 0, 7), ('h', 9, 8)]
        );
    }

    #[test]
    fn a_div_with_an_id_or_a_listener_or_no_memory_is_left_alone() {
        let mut named = fresh();
        named.0[ELEMENT_ID] = NAME;
        let mut listening = fresh();
        listening.0[CLICK_LISTENERS + 16] = 1;
        for data in [&mut named, &mut listening] {
            let before = data.0;
            let div = data.0.as_mut_ptr() as usize;
            // SAFETY: as above.
            assert!(!unsafe { CLICKS.attach(div, "a", 1) });
            assert_eq!(data.0, before);
        }
        let mut data = fresh();
        let before = data.0;
        let div = data.0.as_mut_ptr() as usize;
        let clicks = Clicks {
            alloc: no_memory,
            ..CLICKS
        };
        // SAFETY: as above.
        assert!(!unsafe { clicks.attach(div, "a", 1) });
        assert_eq!(data.0, before);
    }

    #[test]
    fn a_key_keeps_one_box_the_client_cannot_free() {
        let first = callback(8001).unwrap();
        assert_eq!(callback(8001), Some(first));
        assert_ne!(callback(8002), Some(first));
        // SAFETY: a leaked `RcBox`, which starts with its two counts.
        let counts = unsafe { *(first as *const [usize; 2]) };
        assert_eq!(counts, [STRONG, 1]);
    }
}
