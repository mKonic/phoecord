//! PhoeCord's pages on Phoenix's native settings (tasks 2.3.3 and 2.3.24): an inline detour on
//! the user settings section render. While one of PhoeCord's pages is selected in the sidebar
//! ([`crate::hooks::settings_sidebar`]), the client shows its developer page
//! (`page = 16`, `byte [self+0x61f]` on 0.1.0.2208 and `[self+0x5bc]` on 0.1.0.2498,
//! `ken-static-2.3.3-2026-11-28.md`, 2.4.21), and the hook puts
//! PhoeCord's page in the output in its place: since 0.9.3 the page's own element, written over
//! the client's (so it can be as high as the pane); when the page is not one element, a new
//! unstyled `div` holding an empty one and then what [`draw_phoecord_page`] gives, through the
//! shared [`Builders::append`]. The client's element is left to the frame's arena, undrawn.
//! With no selection the developer page is the client's, untouched.
//!
//! It runs on every render of the section (each frame builds a new tree), synchronously right
//! after the original, so everything lives in the same per-frame arena.
//!
//! [`draw_phoecord_page`] gives one element, the page: what
//! [`crate::hooks::settings_host::Host::section`] lays out ([`crate::ui::section`]), drawn by
//! [`crate::hooks::section_draw`] with what [`Page`] holds.
//!
//! **Redraw (0.9.3).** The settings view is not rendered again by a click on one of PhoeCord's
//! blocks: on 0.1.0.2498 a tester saw a plugin's settings open only every other click, each click
//! showing what the one before it did. The render records its view's entity ([`redraw`]), and a
//! click on the page notifies it, as the account panel's switches do (2.3.17).
//!
//! **The page's modal (0.9.3).** A plugin's modal and the confirm steps are drawn over the page
//! ([`Builders::cover`] on the page's element; [`Draw::modal`]). The client's key dispatch is not
//! reached, so Escape is read once per render ([`super::modal::escape_down`]); while a modal is
//! open the view asks for the next frame after each render ([`Frames::request`]), so a press is
//! seen without other input, and a gap of [`GONE`] between two renders means the page was not on
//! screen (the settings closed, the client's own Escape among them): the modal is closed then
//! too, so it does not come back with the settings.
//!
//! **Not run on Phoenix** (2.5.1): the 0.9.3 page and modal have not been seen painted; that a
//! page redraws after one of Windows' dialogs closes rests on the window getting the focus back.

use super::ProcessMemory;
use super::abi::Memory;
use super::dismiss::Dismiss;
use super::element::{ANY_ELEMENT_WORDS, Builders, Child, ElementError, holds_element};
use super::frames::{self, Frames};
use super::guard::{Breaker, LogFn};
use super::input;
use super::section_draw::{Draw, InputDraw, Motion};
use super::settings_host::Host;
use super::settings_sidebar::{PhoeCordPage, SELECTION, Selection};
use super::switch::Switches;
use crate::hook::{HookError, HookSet};
use crate::ui::section::{Node, SectionPage, has_dropdown, split_modal};
use crate::ui::transitions::Transitions;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// Longer than this between two renders while a modal is open (which asks for every frame) means
/// the page was not on screen in between.
pub const GONE: Duration = Duration::from_secs(2);

/// The entity of the settings view whose render drew PhoeCord's page last; 0 before.
static ENTITY: AtomicU64 = AtomicU64::new(0);

/// Asks the client to render the settings view again, from a click on one of PhoeCord's pages
/// (`app` is the client's `&mut App`). Nothing happens before the page was drawn once, or without
/// the client's notify function ([`Frames::at`]).
pub fn redraw(app: usize) {
    let entity = ENTITY.load(Ordering::Acquire);
    if entity != 0 && app != 0 {
        // SAFETY: called from a click on the UI thread with the client's own app, outside a
        // draw; the id is one the client gave the settings render.
        unsafe { frames::notify(app, entity) };
    }
}

/// The dismiss stack's closure: Escape with a modal of the page on top.
///
/// # Safety
/// Called by the client alone, on its UI thread, with its own `&mut App`.
pub unsafe extern "C-unwind" fn on_dismiss(_closure: usize, _window: usize, app: usize) {
    let Some(state) = STATE.get() else { return };
    state.breaker.guard(
        &state.log,
        || (),
        || {
            // An entry lives until the next frame, so this may find no modal open.
            if state.page.host.close_modal() {
                (state.log)("settings page: Escape closed the modal");
                redraw(app);
            }
        },
    );
}

/// What the page's modal remembers between renders.
#[derive(Default)]
struct Watch {
    /// Escape was down at the last render.
    escape: bool,
    /// The last render that showed a page of PhoeCord's, and whether a modal was open then (it
    /// asked for the next frame).
    drawn: Option<(Instant, bool)>,
}

/// What a render that shows PhoeCord's page does with the modal before drawing: `true` when the
/// modal is to be closed. `escape` is whether the key is down now, `asks_frames` whether open
/// modals ask for every frame: only then does a gap since a render with the modal open mean the
/// page was gone. A modal opened on an idle page (not rendered for a while) is not closed.
fn closes_modal(
    watch: &mut Watch,
    open: bool,
    escape: bool,
    asks_frames: bool,
    now: Instant,
) -> bool {
    let pressed = escape && !watch.escape;
    watch.escape = escape;
    let gone = watch
        .drawn
        .replace((now, open))
        .is_some_and(|(last, was_open)| was_open && now.saturating_duration_since(last) > GONE);
    open && (pressed || (asks_frames && gone))
}

/// Whether an open modal is rendered every frame: only to poll Escape, so not with the dismiss
/// stack. A modal that was redrawn all the time got no click (the live run of 2026-12-09: the X
/// and a click outside did nothing, while the page's own clicks arrived).
fn polls_modal(frames: bool, dismiss: bool) -> bool {
    frames && !dismiss
}

/// Where the section's view keeps the client's page byte: `+0x61f` on 0.1.0.2208, `+0x5bc` on
/// 0.1.0.2498 (read from the render's own `cmp byte [r15+..], 0x19` and jump table on both; the
/// developer page, `page = 16`, is the one with the `set-devmode` row in both).
pub fn page_byte_for_build(file_version: Option<&str>) -> Option<usize> {
    match file_version? {
        "0.1.0.2208" => Some(0x61f),
        "0.1.0.2498" => Some(0x5bc),
        // Other builds: the byte decoded from the section's own code (2.0.101321: 0x65c,
        // 2.0.101329: 0x64c).
        _ => crate::structural::layouts()?
            .settings_page_byte
            .as_ref()
            .ok()
            .copied(),
    }
}

/// The page byte of the client's state at `this`, read as the byte of the aligned word that holds
/// it.
fn page_of(mem: &dyn Memory, this: usize, byte_at: usize) -> Option<u8> {
    let word = mem.word(this.checked_add(byte_at & !7)?)?;
    Some(((word >> ((byte_at & 7) * 8)) & 0xff) as u8)
}

struct State {
    page_byte: usize,
    /// Where `self`, the window and the context are in the render's captures, when the render
    /// takes them so (Linux 2.0.101652, `phoecord_sigs`' `settings_render_captures`).
    #[cfg_attr(windows, allow(dead_code))]
    captures: Option<phoecord_sigs::locate::settings::RenderCaptures>,
    log: LogFn,
    breaker: Breaker,
    page: Page,
    watch: Mutex<Watch>,
}

static STATE: OnceLock<State> = OnceLock::new();
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static LOGGED: AtomicBool = AtomicBool::new(false);

/// What the hook draws with and for.
pub struct Page {
    /// The states of PhoeCord's text fields; used on the client's UI thread only.
    pub fields: Mutex<input::Fields>,
    pub builders: Builders,
    pub switches: Switches,
    pub host: Arc<Host>,
    /// The client's frame functions: without them Escape is seen at the next render only.
    pub frames: Option<Frames>,
    /// Whether Escape is down in the client's window now.
    pub escape: fn() -> bool,
    /// The client's dismiss stack: an open modal joins it, and Escape closes the modal alone.
    /// Without it [`Page::escape`] is watched, and the client's own Escape acts as well.
    pub dismiss: Option<Dismiss>,
    /// The client window's height in logical pixels now.
    pub viewport: fn() -> Option<f32>,
    /// The modal's and the filter list's transitions; they run only with [`Page::frames`].
    pub transitions: Mutex<Transitions>,
}

/// # Safety
/// `render` must be the user settings section render of this running client
/// ([`crate::locators::settings_page::find`]), and `page`'s functions the client's own, with
/// text ([`Builders::with_text`]).
pub unsafe fn prepare(
    set: &mut HookSet,
    render: usize,
    page_byte: usize,
    page: Page,
    log: LogFn,
) -> Result<(), HookError> {
    let captures = crate::structural::layouts()
        .and_then(|layouts| layouts.settings_render_captures.as_ref().ok().copied())
        .flatten();
    #[cfg(windows)]
    if captures.is_some() {
        return Err(HookError::Detour(
            "the settings render takes its captures struct; the Windows entry passes arguments"
                .into(),
        ));
    }
    let state = State {
        page_byte,
        captures,
        log,
        breaker: Breaker::new("settings_page"),
        page,
        watch: Mutex::default(),
    };
    if STATE.set(state).is_err() {
        return Err(HookError::Detour(
            "the settings page hook is already prepared".into(),
        ));
    }
    // macOS (P.89): the render returns through `x8`. A stub moves the slot to the first argument
    // so [`entry`] takes the render as System V passes it, and the original is called back
    // through a thunk that moves it to `x8` again.
    #[cfg(target_os = "macos")]
    let detour = crate::macos::call::sret_entry(entry as *const () as usize)?;
    #[cfg(not(target_os = "macos"))]
    let detour = entry as *const () as usize;
    // SAFETY: forwarded from the caller's contract; `entry` calls the original with every
    // argument register and both stack arguments re-homed, then runs the hook.
    let hook = unsafe { set.add(render as *const (), detour as *const ()) }?;
    #[cfg(target_os = "macos")]
    let original = crate::macos::call::sret_thunk(hook.original() as usize)?;
    #[cfg(not(target_os = "macos"))]
    let original = hook.original() as usize;
    ORIGINAL.store(original, Ordering::Release);
    Ok(())
}

/// `rcx` = sret output, `rdx` = self, `r8`/`r9` kept. The render takes **two** stack arguments, at
/// `[entry_rsp + 0x28]` and `[entry_rsp + 0x30]` (`[rbp + 0x8e0]` and `[rbp + 0x8e8]`, the
/// `Context`, in its frame; live run beside Sunbird, 2026-12-01: passing only the first crashed
/// the client on a bad `Context`). Two pushes and `sub rsp, 0x48` put them at `[rsp + 0x80]` and
/// `[rsp + 0x88]`, and both are copied to `[rsp + 0x20]` and `[rsp + 0x28]`, where the original
/// finds them once `call` has pushed its return address. `r8`/`r9` wait at `[rsp + 0x38]`
/// and `[rsp + 0x40]` while [`on_enter`] runs, which logs the first entry (a crash after it is
/// the original's, or Sunbird's, not ours). The frame keeps the stack 16-byte aligned at calls.
#[cfg(windows)]
#[unsafe(naked)]
unsafe extern "C" fn entry() {
    std::arch::naked_asm!(
        "push rsi",
        "push rdi",
        "sub rsp, 0x48",
        "mov rsi, rcx",
        "mov rdi, rdx",
        "mov [rsp + 0x38], r8",
        "mov [rsp + 0x40], r9",
        "call {enter}",
        "mov rcx, rsi",
        "mov rdx, rdi",
        "mov r8, [rsp + 0x38]",
        "mov r9, [rsp + 0x40]",
        "mov rax, [rsp + 0x80]",
        "mov [rsp + 0x20], rax",
        "mov rax, [rsp + 0x88]",
        "mov [rsp + 0x28], rax",
        "call qword ptr [rip + {original}]",
        "mov [rsp + 0x30], rax",
        "mov rcx, rsi",
        "mov rdx, rdi",
        "mov r8, [rsp + 0x80]",
        "mov r9, [rsp + 0x88]",
        "call {hook}",
        "mov rax, [rsp + 0x30]",
        "add rsp, 0x48",
        "pop rdi",
        "pop rsi",
        "ret",
        enter = sym on_enter,
        hook = sym on_entry,
        original = sym ORIGINAL,
    );
}

/// The render on Linux (System V, 3.4.4): `(sret, self, _, _, window, cx)`, all six in registers
/// (`rdi`, `rsi`, `rdx`, `rcx`, `r8`, `r9`; Linux 2.0.101321 reads the page byte through `rsi` and
/// the app through `[r9]`), so a plain function takes them, calls the original and then the hook.
/// On macOS (P.89) the same, from the stub that moves `x8` first (macOS 2.0.101321 reads the
/// window from `x3` and the app through `[x4]`).
#[cfg(any(target_os = "linux", target_os = "macos"))]
unsafe extern "C-unwind" fn entry(
    sret: usize,
    this: usize,
    third: usize,
    fourth: usize,
    window: usize,
    cx: usize,
) -> usize {
    type Render = unsafe extern "C-unwind" fn(usize, usize, usize, usize, usize, usize) -> usize;
    on_enter();
    // SAFETY: `ORIGINAL` is the relocated render, stored before the hook was enabled; it takes
    // what the client called this with.
    let out = unsafe {
        std::mem::transmute::<usize, Render>(ORIGINAL.load(Ordering::Acquire))(
            sret, this, third, fourth, window, cx,
        )
    };
    // Linux 2.0.101652 renders `(sret, u16, &captures)`: `self`, the window and the context
    // are words of the captures.
    match STATE.get().and_then(|state| state.captures) {
        Some(at) => {
            let mem = ProcessMemory;
            let word = |offset: usize| third.checked_add(offset).and_then(|at| mem.word(at));
            if let (Some(this), Some(window), Some(cx)) =
                (word(at.this), word(at.window), word(at.cx))
            {
                on_entry(sret, this, window, cx);
            }
        }
        None => on_entry(sret, this, window, cx),
    }
    out
}

static ENTERED: AtomicBool = AtomicBool::new(false);
static RETURNED: AtomicBool = AtomicBool::new(false);

/// Before the original render: says so once, so a crash in the log's last lines shows which side
/// of the hook it is on.
extern "C" fn on_enter() {
    if let Some(state) = STATE.get()
        && !ENTERED.swap(true, Ordering::Relaxed)
    {
        (state.log)("settings render: entered (first call, before the original)");
    }
}

/// Called after the original render returns, with the same `sret`/`self` it was entered with,
/// the `&mut Window` (its first stack argument) and the `&mut Context` (its second, whose first
/// word is the `&mut App`).
extern "C" fn on_entry(sret: usize, this: usize, window: usize, cx: usize) {
    let Some(state) = STATE.get() else { return };
    if super::diag::render() == super::diag::Mode::Pass {
        return;
    }
    if !RETURNED.swap(true, Ordering::Relaxed) {
        super::mana_theme::settings_opened();
        (state.log)("settings render: the original returned (first call)");
    }
    state.breaker.guard(
        &state.log,
        || (),
        || after_render(state, sret, this, window, cx),
    );
}

fn after_render(state: &State, sret: usize, this: usize, window: usize, cx: usize) {
    let mem = ProcessMemory;
    let Some(client_page) = page_of(&mem, this, state.page_byte) else {
        return;
    };
    // SAFETY: forwarded from `prepare`'s contract. This is the client's UI thread, inside the
    // render that has just returned `sret`, so the frame's arena is open.
    let at = mem.word(cx).map(|app| input::Draw { app, window });
    if SELECTION.shown(this, client_page).is_some() {
        let page = &state.page;
        let mut watch = state.watch.lock().unwrap_or_else(PoisonError::into_inner);
        let open = page.host.modal_open();
        let escape = open && page.dismiss.is_none() && (page.escape)();
        if closes_modal(
            &mut watch,
            open,
            escape,
            polls_modal(page.frames.is_some(), page.dismiss.is_some()),
            Instant::now(),
        ) {
            page.host.close_modal();
        }
        if let Some(entity) = frames::entity_of(&mem, cx) {
            ENTITY.store(entity, Ordering::Release);
        }
    }
    let shown = unsafe { show(&state.page, &SELECTION, &mem, sret, this, client_page, at) };
    match shown {
        Ok(true) => {
            if !LOGGED.swap(true, Ordering::Relaxed) {
                (state.log)("settings page: PhoeCord's page drawn");
            }
            if state.page.host.modal_open()
                && let (Some(dismiss), Some(at)) = (&state.page.dismiss, at)
                // SAFETY: this render is running on the client's UI thread with its own
                // window and app.
                && !unsafe { dismiss.register(at.window, at.app) }
                && super::dismiss::FAILED.set(()).is_ok()
            {
                (state.log)("settings page: the modal did not join the dismiss stack");
            }
            // While something moves or the page waits for an answer: the next frame. While a modal is open and Escape has to
            // be polled: every frame, so it is seen and a gap means the page was gone.
            let moving = state
                .page
                .transitions
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .moving();
            let polls = polls_modal(true, state.page.dismiss.is_some());
            if (moving || state.page.host.stale() || (polls && state.page.host.modal_open()))
                && let Some(frames) = &state.page.frames
            {
                // SAFETY: this render is running on the client's UI thread with its own window
                // and context; the frames are the client's own.
                let _ = unsafe { frames.request(&mem, window, cx) };
            }
        }
        Ok(false) => {}
        Err(e) => (state.log)(&format!("settings page: nothing drawn ({e:?})")),
    }
}

/// What PhoeCord's page `which` holds: one element, the whole page, or, when a modal is open, no
/// page and the modal to show in its place.
///
/// # Safety
/// As [`Draw::page`]: on the client's UI thread inside a draw; each element is used once.
pub unsafe fn draw_phoecord_page(
    which: PhoeCordPage,
    page: &Page,
    mem: &dyn Memory,
    at: Option<input::Draw>,
) -> (Vec<Child>, Option<Child>) {
    let nodes = page.host.section(match which {
        PhoeCordPage::Main => SectionPage::PhoeCord,
        PhoeCordPage::Plugins => SectionPage::Plugins,
        PhoeCordPage::Themes => SectionPage::Themes,
        PhoeCordPage::Backup => SectionPage::Backup,
        PhoeCordPage::Experiments => SectionPage::Experiments,
        PhoeCordPage::Sessions => SectionPage::Sessions,
        PhoeCordPage::Implicit => SectionPage::Implicit,
        PhoeCordPage::Quests => SectionPage::Quests,
    });
    let section = match which {
        PhoeCordPage::Main => SectionPage::PhoeCord,
        PhoeCordPage::Plugins => SectionPage::Plugins,
        PhoeCordPage::Themes => SectionPage::Themes,
        PhoeCordPage::Backup => SectionPage::Backup,
        PhoeCordPage::Experiments => SectionPage::Experiments,
        PhoeCordPage::Sessions => SectionPage::Sessions,
        PhoeCordPage::Implicit => SectionPage::Implicit,
        PhoeCordPage::Quests => SectionPage::Quests,
    };
    let list_open = nodes.iter().any(|n| has_dropdown(n, true));
    let frame = page
        .transitions
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .frame(section, split_modal(&nodes).1, list_open, Instant::now());
    let mut motion = Motion {
        list: frame.list,
        ..Motion::default()
    };
    // The modal to draw: the open one, or the one still leaving.
    let shown: Vec<Node> = match frame.modal {
        Some((modal, p)) => {
            motion.modal = p;
            vec![Node::Modal(modal)]
        }
        None => Vec::new(),
    };
    let (children, modal, typed) = {
        let mut presses = page.host.presses();
        let mut fields = page.fields.lock().unwrap_or_else(PoisonError::into_inner);
        let mut draw = Draw {
            motion,
            builders: &page.builders,
            switches: &page.switches,
            presses: &mut presses,
            input: at
                .filter(|_| page.builders.inputs.is_some())
                .map(|at| InputDraw {
                    mem,
                    at,
                    fields: &mut fields,
                    typed: Vec::new(),
                }),
        };
        // The modal is shown alone (`show`): with one open the page is not built, since an
        // element built and never shown would never be dropped.
        // SAFETY: forwarded from the caller's contract.
        let modal = unsafe { draw.modal(&shown, (page.viewport)()) };
        let children: Vec<Child> = match modal {
            Some(_) => Vec::new(),
            // SAFETY: as above.
            None => unsafe { draw.page(&nodes) }.into_iter().collect(),
        };
        let typed = draw.input.take().map(|i| i.typed).unwrap_or_default();
        (children, modal, typed)
    };
    // What was typed acts after the draw, so a failure's notice is on the next frame.
    for (id, text) in typed {
        page.host.section_typed(&id, &text);
    }
    (children, modal)
}

/// Puts PhoeCord's page at `out`, the output of the render of `view`, which shows the client page
/// `client_page`, if `selection` says one is open there. `Ok(false)` when none is: `out` is then
/// the client's, untouched, as it is on an error.
///
/// # Safety
/// As [`Builders::append`].
unsafe fn show(
    page: &Page,
    selection: &Selection,
    mem: &dyn Memory,
    out: usize,
    view: usize,
    client_page: u8,
    at: Option<input::Draw>,
) -> Result<bool, ElementError> {
    // Asked on every render: leaving the carrier page is what closes PhoeCord's.
    let Some(which) = selection.shown(view, client_page) else {
        return Ok(false);
    };
    // Checked before anything is built: an element made for nothing would never be dropped.
    if !holds_element(mem, out) {
        return Err(ElementError::NotAnElement);
    }
    if page.builders.text.is_none() {
        return Err(ElementError::NoText);
    }
    // SAFETY: forwarded from the caller's contract; the children are appended once, right here.
    unsafe {
        let (children, modal) = draw_phoecord_page(which, page, mem, at);
        // An open modal is shown in the page's place. Drawn over a long page that the pane
        // scrolls, its panel sat in the middle of the page, out of sight (0.9.4 on 0.1.0.2498: a
        // dimmed pane and nothing in it); alone, the page is short and the pane is at its top.
        let children = match modal {
            Some(modal) => vec![modal],
            None => children,
        };
        match children.as_slice() {
            // The page in the client's element's place, with nothing around it, so it can be
            // as high as the pane. The client's element is left to the frame's arena.
            [Child::Ready(page)] => (out as *mut [usize; ANY_ELEMENT_WORDS]).write(*page),
            _ => {
                replace_with_empty_div(&page.builders, out);
                page.builders.append(mem, out, &children)?;
            }
        }
    }
    Ok(true)
}

/// A `core::panic::Location` for `div()`, with a NUL after the file's name as the compiler's own
/// strings have.
#[repr(C)]
struct Location {
    file: *const u8,
    file_len: usize,
    line: u32,
    column: u32,
}

// SAFETY: the one pointer is to a `'static` string, and nothing is ever written.
unsafe impl Sync for Location {}

const FILE: &str = "phoecord\0";

static LOCATION: Location = Location {
    file: FILE.as_ptr(),
    file_len: FILE.len() - 1,
    line: 1,
    column: 1,
};

/// Room for a `Div` handle, aligned like the client's temporaries.
#[repr(C, align(16))]
struct DivSlot([u8; 0x90]);

/// Writes an unstyled, empty `div` over the element at `out`.
///
/// # Safety
/// As [`Builders::append`], and `out` holds an `AnyElement`.
unsafe fn replace_with_empty_div(builders: &Builders, out: usize) {
    let mut div = DivSlot([0; 0x90]);
    let slot = (&raw mut div) as usize;
    // SAFETY: forwarded from the caller's contract. The slot is as large as the handle and
    // aligned; the `Div` is consumed once. The element written over stays in the frame's arena,
    // which drops it with the rest.
    unsafe {
        (builders.div)(slot, (&raw const LOCATION) as usize);
        (builders.into_any)(out, slot);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hooks::element::stand_in::{self as elements, Call};
    use crate::hooks::section_draw::SWITCH_KEYS;
    use crate::hooks::settings_host::Plugins;
    use crate::hooks::settings_sidebar::CARRIER;
    use crate::hooks::switch::stand_in::SWITCHES;
    use crate::ui::section::{Press, presses};
    use phoecord_transport::config::Paths;

    /// A view as a block of bytes at address `0x4000`.
    struct Bytes(Vec<u8>);
    impl Memory for Bytes {
        fn read(&self, addr: usize, buf: &mut [u8]) -> bool {
            addr.checked_sub(0x4000)
                .and_then(|at| self.0.get(at..at + buf.len()))
                .map(|bytes| buf.copy_from_slice(bytes))
                .is_some()
        }
    }

    #[test]
    fn only_a_modal_that_polls_escape_is_redrawn_all_the_time() {
        assert!(polls_modal(true, false));
        assert!(!polls_modal(true, true));
        assert!(!polls_modal(false, false));
    }

    #[test]
    fn the_page_byte_is_read_where_each_build_keeps_it() {
        for (build, at) in [("0.1.0.2208", 0x61f), ("0.1.0.2498", 0x5bc)] {
            assert_eq!(page_byte_for_build(Some(build)), Some(at));
            let mut view = vec![0xEE; 0x700];
            // The neighbours of the page byte must not leak into it.
            view[at - 1] = 0x77;
            view[at] = CARRIER;
            view[at + 1] = 0x66;
            assert_eq!(page_of(&Bytes(view), 0x4000, at), Some(CARRIER), "{build}");
        }
        assert_eq!(page_byte_for_build(Some("0.1.0.1")), None);
        assert_eq!(page_byte_for_build(None), None);
        assert_eq!(
            page_of(&Bytes(vec![0; 0x10]), 0x4000, 0x5bc),
            None,
            "unreadable"
        );
    }

    const ORIGINAL: [usize; 4] = [0x11, 0x22, 0x33, 0];
    /// What the stand-in `into_any` makes of any `Div`.
    const A_DIV: [u64; 4] = [0xA0, 0xD1, 0xA2, 0];

    fn page() -> Page {
        let dir = std::env::temp_dir().join("phoecord-test-no-such-settings");
        let paths = Paths {
            config: dir.join("config.toml"),
            data: dir,
        };
        let log: LogFn = Arc::new(|_| {});
        Page {
            fields: Mutex::default(),
            builders: elements::BUILDERS,
            switches: SWITCHES,
            host: Host::new(Plugins::Proxy("no-such-pipe".into()), paths, log),
            frames: None,
            escape: || false,
            dismiss: None,
            viewport: || None,
            transitions: Mutex::default(),
        }
    }

    /// Renders a view at `0xA` showing `client_page`; what the output holds after, and the calls.
    fn render(selection: &Selection, client_page: u8) -> ([usize; 4], Vec<Call>) {
        let mut out = ORIGINAL;
        elements::take();
        // SAFETY: the builders are the stand-ins and `out` is four writable words.
        let shown = unsafe {
            show(
                &page(),
                selection,
                &ProcessMemory,
                (&raw mut out) as usize,
                0xA,
                client_page,
                None,
            )
        };
        assert_eq!(shown.err(), None);
        (out, elements::take())
    }

    #[test]
    fn a_selected_page_is_drawn_in_place_of_the_clients() {
        for which in PhoeCordPage::ALL {
            let selection = Selection::new();
            selection.select(Some(which));
            let (out, calls) = render(&selection, CARRIER);
            assert_ne!(out, ORIGINAL);
            let name = page().host.sidebar_labels().unwrap().page(which);
            let texts: Vec<&str> = calls
                .iter()
                .filter_map(|c| match c {
                    Call::Text { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            assert!(texts.contains(&name), "{name} in {texts:?}");
            let pushed: Vec<[u64; 4]> = calls
                .iter()
                .filter_map(|c| match c {
                    Call::Push { child, .. } => Some(*child),
                    _ => None,
                })
                .collect();
            // The last two pushes are the root's: the empty div, then PhoeCord's page.
            let root = &pushed[pushed.len() - 2..];
            assert_eq!(root[0], A_DIV, "an empty div, not the client's element");
            assert!(
                !pushed.iter().any(|c| *c == ORIGINAL.map(|w| w as u64)),
                "the client's element is not drawn"
            );
        }
    }

    /// A host over a folder of its own, on the proxy transport with no proxy there.
    fn host_in(dir: &std::path::Path) -> Arc<Host> {
        let paths = Paths {
            config: dir.join("config.toml"),
            data: dir.join("data"),
        };
        Host::new(
            Plugins::Proxy("no-such-pipe".into()),
            paths,
            Arc::new(|_| {}),
        )
    }

    fn says(nodes: &[Node], text: &str) -> bool {
        format!("{nodes:?}").contains(text)
    }

    /// The key `press` was drawn with, clicked.
    fn click(host: &Arc<Host>, press: &Press) {
        let key = host.presses().key(press);
        host.section_press(key, true);
    }

    #[test]
    fn the_page_is_stale_until_what_it_waits_for_is_drawn() {
        let dir = tempfile::tempdir().unwrap();
        let host = host_in(dir.path());
        host.section(SectionPage::PhoeCord);
        // The proxy is not there, so its thread ends without an answer.
        let until = Instant::now() + Duration::from_secs(20);
        while host.stale() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
        click(&host, &Press::Language(Some("ru".into())));
        // The click drops the page: the next draw builds it again.
        assert!(host.stale());
    }

    #[test]
    fn a_click_writes_the_config_and_the_next_draw_shows_it() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "language = \"en\"
",
        )
        .unwrap();
        let host = host_in(dir.path());
        let before = host.section(SectionPage::PhoeCord);
        assert!(says(&before, "Quick actions"));
        let russian = Press::Language(Some("ru".into()));
        assert!(presses(&before).contains(&&russian));
        click(&host, &russian);
        let text = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
        assert!(text.contains("language = \"ru\""), "{text}");
        let after = host.section(SectionPage::PhoeCord);
        assert!(says(&after, "Быстрые действия"), "drawn again, in Russian");
    }

    #[test]
    fn a_switch_of_the_pages_reaches_them_through_the_shared_switch_handler() {
        let dir = tempfile::tempdir().unwrap();
        let host = host_in(dir.path());
        host.section(SectionPage::PhoeCord);
        let key = host.presses().key(&Press::FullReady);
        host.click(SWITCH_KEYS + key, false);
        let text = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
        assert!(text.contains("full_ready = false"), "{text}");
    }

    #[test]
    fn a_theme_card_applies_the_theme() {
        let dir = tempfile::tempdir().unwrap();
        let host = host_in(dir.path());
        let page = host.section(SectionPage::Themes);
        let light = Press::Theme("light".into());
        assert!(presses(&page).contains(&&light), "{page:?}");
        click(&host, &light);
        assert!(dir.path().join("theme.toml").is_file());
        let after = host.section(SectionPage::Themes);
        assert!(!presses(&after).contains(&&light), "it is the active one");
    }

    #[test]
    fn a_failed_click_is_said_on_the_page() {
        let dir = tempfile::tempdir().unwrap();
        let host = host_in(dir.path());
        host.section(SectionPage::Themes);
        click(&host, &Press::Theme("no-such-theme".into()));
        let after = host.section(SectionPage::Themes);
        assert!(presses(&after).contains(&&Press::Dismiss));
        click(&host, &Press::Dismiss);
        let closed = host.section(SectionPage::Themes);
        assert!(!presses(&closed).contains(&&Press::Dismiss));
    }

    #[test]
    fn without_a_selection_or_on_another_page_the_clients_page_stays() {
        let selection = Selection::new();
        let (out, calls) = render(&selection, CARRIER);
        assert_eq!(
            (out, calls.len()),
            (ORIGINAL, 0),
            "the developer page is the client's"
        );

        selection.select(Some(PhoeCordPage::Plugins));
        let (out, calls) = render(&selection, 1);
        assert_eq!((out, calls.len()), (ORIGINAL, 0));
        assert_eq!(selection.current(), None);
    }

    #[test]
    fn an_open_modal_is_shown_in_the_pages_place_and_closed_by_its_x() {
        let dir = tempfile::tempdir().unwrap();
        // The page's texts follow the system language without a config one: pin English.
        std::fs::write(dir.path().join("config.toml"), "language = \"en\"\n").unwrap();
        let page = Page {
            host: host_in(dir.path()),
            ..page()
        };
        let selection = Selection::new();
        selection.select(Some(PhoeCordPage::Main));
        click(&page.host, &Press::AskRestart);
        assert!(page.host.modal_open());
        let draw = |page: &Page| {
            let mut out = ORIGINAL;
            elements::take();
            // SAFETY: the builders are the stand-ins and `out` is four writable words.
            let shown = unsafe {
                show(
                    page,
                    &selection,
                    &ProcessMemory,
                    (&raw mut out) as usize,
                    0xA,
                    CARRIER,
                    None,
                )
            };
            assert_eq!(shown, Ok(true));
            assert_ne!(out, ORIGINAL);
            elements::take()
                .into_iter()
                .filter_map(|c| match c {
                    Call::Text { text, .. } => Some(text),
                    _ => None,
                })
                .collect::<Vec<String>>()
        };
        let texts = draw(&page);
        assert!(texts.contains(&"✕".to_string()), "the modal's X: {texts:?}");
        assert!(
            !texts.contains(&"Quick actions".to_string()),
            "the modal is shown in the page's place, the page is not built: {texts:?}"
        );
        click(&page.host, &Press::Close);
        assert!(!page.host.modal_open());
        let texts = draw(&page);
        assert!(!texts.contains(&"✕".to_string()));
        assert!(
            texts.contains(&"Quick actions".to_string()),
            "the page again: {texts:?}"
        );
    }

    #[test]
    fn escape_closes_a_modal_when_pressed_not_while_held() {
        let mut watch = Watch::default();
        let t = Instant::now();
        assert!(
            !closes_modal(&mut watch, false, true, true, t),
            "nothing open"
        );
        assert!(
            !closes_modal(&mut watch, true, true, true, t),
            "held from before"
        );
        assert!(!closes_modal(&mut watch, true, false, true, t));
        assert!(closes_modal(&mut watch, true, true, true, t), "pressed");
    }

    #[test]
    fn a_gap_after_an_open_modal_closes_it_but_an_idle_page_does_not() {
        let t = Instant::now();
        let later = t + GONE + Duration::from_millis(1);
        // The page sat idle, then a click opened a modal: it stays.
        let mut watch = Watch::default();
        assert!(!closes_modal(&mut watch, false, false, true, t));
        assert!(!closes_modal(&mut watch, true, false, true, later));
        // Open and drawn every frame, then nothing for a while: the settings were closed.
        let mut watch = Watch::default();
        let frame = t + Duration::from_millis(16);
        assert!(!closes_modal(&mut watch, true, false, true, t));
        assert!(!closes_modal(&mut watch, true, false, true, frame));
        assert!(closes_modal(
            &mut watch,
            true,
            false,
            true,
            frame + GONE + Duration::from_millis(1)
        ));
        // Without frame requests a gap means nothing.
        let mut watch = Watch::default();
        assert!(!closes_modal(&mut watch, true, false, false, t));
        assert!(!closes_modal(&mut watch, true, false, false, later));
    }

    #[test]
    fn what_is_not_an_element_is_not_replaced() {
        let selection = Selection::new();
        selection.select(Some(PhoeCordPage::Main));
        let mut out: [usize; 4] = [0x11, 0, 0x33, 0];
        elements::take();
        // SAFETY: as in `render`.
        let shown = unsafe {
            show(
                &page(),
                &selection,
                &ProcessMemory,
                (&raw mut out) as usize,
                0xA,
                CARRIER,
                None,
            )
        };
        assert_eq!(shown, Err(ElementError::NotAnElement));
        assert_eq!(out, [0x11, 0, 0x33, 0]);
        assert!(elements::take().is_empty());
    }
}
