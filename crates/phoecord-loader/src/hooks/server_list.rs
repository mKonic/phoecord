//! Plugin buttons under Home in the server list (task 2.4.24): the entries plugins declare with
//! `MenuKind::ServerList` (`kind = "server_list"` in a package's `plugin.toml`), drawn in a
//! column under Home's element, at most [`MAX_BUTTONS`], asked of the [`MenuSink`] every few
//! seconds as the chat bar's are. A click delivers `UiEvent::ServerListAction` to the declaring
//! plugin on a thread of its own.
//!
//! Two detours, as Sunbird's server list does (its own GPUI detour layer; found here by
//! `phoecord_sigs::locate::rail`, [`phoecord_sigs::targets::Rail`]):
//!
//! - on the function that draws the list's entry `index` (`fn(out, &Rail, index, ..) -> out`),
//!   which puts Home's element (entry 0) and the buttons in one root `div`;
//! - on the list's render (`fn(out, &Rail, window, cx) -> out`), which first makes the list
//!   measure its entries anew when the buttons came or went (the list keeps the height it
//!   measured for each entry, and Home is taller now). The measuring is skipped, to the next
//!   render, while the list's state is borrowed (the client would panic). The render also asks for
//!   itself to be drawn again every few seconds, so a button that appears later is drawn.
//!
//! Checked on Linux x86-64 Stable 2.0.101652: both buttons fit under Home, with the other
//! entries moved down. The Read All action itself was not invoked.

// The detours run on x86-64 Windows and Linux; elsewhere they are never called.
#![cfg_attr(not(all(native_hooks, target_arch = "x86_64")), allow(dead_code))]

use crate::hooks::abi::Memory;
use crate::hooks::element::{Block, Builders, Child, Composed};
use crate::hooks::frames::Frames;
use crate::hooks::hover_card::{self, Tip};
use crate::hooks::kit_draw::{KitDraw, surface_style};
use crate::hooks::menu_sink::{Item, MenuSink};
use crate::hooks::style::{Length, Style};
use crate::ui::kit::{Axis, Node, Press, Size, Surface, Tone};
use phoecord_core::MenuKind;
use phoecord_transport::menu::MenuClick;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, PoisonError, RwLock};
use std::time::Duration;

/// The click keys of the server list's buttons: past the chat bar's.
pub const RAIL_KEYS: usize = crate::hooks::click::ROUTED_KEYS + (7 << 20);

/// Buttons shown at most: the list has room for few under Home.
pub const MAX_BUTTONS: usize = 4;

/// How often the plugin buttons are asked for, and the rail drawn again.
const REFRESH: Duration = Duration::from_secs(3);

/// Home's index among the entries.
const HOME: usize = 0;

/// One plugin button.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Button {
    /// The declaring plugin's id.
    pub plugin: String,
    /// Its entry id, as the click event's `entry`.
    pub entry: String,
    /// Its label, already in the user's language (or the plugin's live text, [`Texts`]).
    pub label: String,
    /// The client icon it is drawn as, by name (`UserCircle`); `None`: its [`compact`] text.
    pub icon: Option<String>,
}

/// The server list's plugin buttons among a sink's menu entries, in order, at most
/// [`MAX_BUTTONS`].
pub fn buttons_of(items: Vec<Item>) -> Vec<Button> {
    items
        .into_iter()
        .filter(|i| MenuKind::from_name(&i.menu) == Some(MenuKind::ServerList))
        .take(MAX_BUTTONS)
        .map(|i| Button {
            plugin: i.plugin,
            entry: i.entry,
            label: i.label,
            icon: i.icon,
        })
        .collect()
}

/// The text of a plugin button the loader can read: `(plugin, entry)` to `None` for its own
/// label, `Some(text)` for that text (ServerListIndicators' counts, 2.4.27). Called by the
/// refresh thread, never the UI thread.
pub type Texts = Box<dyn Fn(&str, &str) -> Option<String> + Send + Sync>;

/// ReadAllNotificationsButton: a round icon button, as Vencord's sits among the servers.
const READ_ALL: &str = "read_all_notifications_button";

/// The hover group of Read All's tooltip.
const TIP_GROUP: &str = "phoecord-rail-tip";
/// The tooltip's width: within the server list's.
const TIP_WIDTH: f32 = 72.0;

/// What a button too small for words shows of `label`: the first word of each line (`3 online`
/// is `3`), at most [`COMPACT_CHARS`] letters each, at most two lines.
pub fn compact(label: &str) -> Vec<String> {
    label
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .take(2)
        .map(|w| w.chars().take(COMPACT_CHARS).collect())
        .collect()
}

/// The letters of a [`compact`] line a round button has room for.
const COMPACT_CHARS: usize = 3;

/// The rail clips the tooltip to its width. Keep the counts on separate lines: the client's
/// text element does not wrap a comma-separated label.
fn tip_text(label: &str) -> String {
    label
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The rail clips long text instead of wrapping it. Allow a 19 px line box per explicit
/// line plus the tooltip's padding and a gap above the button.
fn tip_top(text: &str) -> f32 {
    -(10.0 + 19.0 * text.lines().count().max(1) as f32)
}

/// The `index`th button as a kit node, and the name its tooltip shows. Every button is a round
/// [`Surface::RailIcon`], as wide as the list's own icons, so none is wider than the list:
/// the plugin's icon when it names one (Read All has its own), else the first words of its text
/// ([`compact`]). The tooltip carries the full label.
pub fn node(index: usize, b: &Button) -> (Node, Option<String>) {
    let press = Press {
        id: format!("server-list-{}-{}", b.plugin, b.entry),
        key: index,
    };
    let own = b.icon.as_deref().and_then(crate::ui::kit::icon_path);
    let icon = own.or((b.plugin == READ_ALL).then_some("icons/DoubleCheckmark.svg"));
    let inner = match icon {
        Some(path) => Node::Icon {
            path,
            size: 18.0,
            color: 0x00b5_bac1,
            text: if b.plugin == READ_ALL {
                "\u{2713}\u{2713}".into()
            } else {
                crate::ui::kit::icon_fallback(&b.label)
            },
        },
        None => {
            let lines = compact(&b.label);
            let texts: Vec<Node> = if lines.is_empty() {
                vec![Node::text(
                    crate::ui::kit::icon_fallback(&b.label),
                    Tone::Text,
                    Size::Caption,
                )]
            } else {
                lines
                    .into_iter()
                    .map(|l| Node::text(l, Tone::Text, Size::Caption))
                    .collect()
            };
            Node::stack(Axis::Column, 0.0, texts)
        }
    };
    let button = Node::stack(Axis::Row, 0.0, vec![inner])
        .surface(Surface::RailIcon)
        .press(press);
    (button, Some(tip_text(&b.label)))
}

/// What the buttons read and do.
pub struct RailButtons {
    sink: Option<Arc<dyn MenuSink>>,
    texts: Texts,
    buttons: RwLock<Vec<Button>>,
    /// Set when the buttons came or went since the list last measured its entries.
    remeasure: AtomicBool,
}

impl RailButtons {
    /// Buttons of `sink`'s entries (when set; call [`RailButtons::refresh`] or
    /// [`RailButtons::start`] to fill them).
    pub fn new(sink: Option<Arc<dyn MenuSink>>) -> Arc<RailButtons> {
        RailButtons::with_texts(sink, Box::new(|_, _| None))
    }

    /// [`RailButtons::new`] whose buttons can take their text from `texts`.
    pub fn with_texts(sink: Option<Arc<dyn MenuSink>>, texts: Texts) -> Arc<RailButtons> {
        Arc::new(RailButtons {
            sink,
            texts,
            buttons: RwLock::new(Vec::new()),
            remeasure: AtomicBool::new(false),
        })
    }

    /// Asks the sink for the buttons. May block (IPC): never on the UI thread.
    pub fn refresh(&self) {
        let Some(sink) = &self.sink else { return };
        // A failed ask keeps what is shown, so the buttons do not blink.
        let Some(items) = sink.try_items() else {
            return;
        };
        let mut now = buttons_of(items);
        for b in &mut now {
            if let Some(text) = (self.texts)(&b.plugin, &b.entry).filter(|t| !t.is_empty()) {
                b.label = text;
            }
        }
        let mut buttons = self.buttons.write().unwrap_or_else(PoisonError::into_inner);
        if *buttons != now {
            *buttons = now;
            self.remeasure.store(true, Ordering::Release);
        }
    }

    /// Refreshes the buttons now and every few seconds, on a thread of its own; `false` when it
    /// cannot start.
    pub fn start(self: &Arc<RailButtons>) -> bool {
        if self.sink.is_none() {
            return true;
        }
        let me = self.clone();
        std::thread::Builder::new()
            .name("phoecord-server-list".into())
            .spawn(move || {
                loop {
                    me.refresh();
                    std::thread::sleep(REFRESH);
                }
            })
            .is_ok()
    }

    /// The buttons now; a frame never waits for a refresh.
    pub fn now(&self) -> Vec<(Node, Option<String>)> {
        // The writer only swaps the list in, so a frame's wait is nothing.
        self.buttons
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .enumerate()
            .map(|(i, b)| node(i, b))
            .collect()
    }

    /// Whether the list has to measure its entries anew; clears the flag.
    fn take_remeasure(&self) -> bool {
        self.remeasure.swap(false, Ordering::AcqRel)
    }

    /// Asks for the measuring again (it could not run now).
    fn remeasure_again(&self) {
        self.remeasure.store(true, Ordering::Release);
    }

    /// The click of `key` (less [`RAIL_KEYS`]): delivered to the plugin on a thread of its own.
    pub fn press(&self, key: usize) {
        let Some(button) = self
            .buttons
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .cloned()
        else {
            return;
        };
        let Some(sink) = self.sink.clone() else {
            return;
        };
        // The plugin may take its time (kv store, IPC): never on the UI thread.
        let _ = std::thread::Builder::new()
            .name("phoecord-server-list-click".into())
            .spawn(move || sink.click(&button.plugin, &button.entry, MenuClick::ServerList));
    }

    /// Routes the buttons' clicks here.
    pub fn route(self: &Arc<RailButtons>) -> bool {
        let me = self.clone();
        crate::hooks::click::route(RAIL_KEYS, move |key, _app| {
            me.press(key);
            // The plugin may open a window from its own thread or from the proxy.
            // SAFETY: a click runs on the client's UI thread, outside a draw.
            unsafe { crate::hooks::modal::watch(0) };
        })
    }
}

/// Where the list keeps its state, and how it is made to measure again.
#[derive(Clone, Copy, Debug)]
pub struct ListState {
    /// Where `Rail` keeps its `ListState`: a pointer to the box of an `Rc<RefCell<_>>`.
    pub field: isize,
    /// Where that box keeps the `RefCell`'s borrow count.
    pub borrow: isize,
    /// `ListState::remeasure(&self)`, as an address in this process.
    pub remeasure: usize,
}

/// Whether the list's state at `rail` is free to be measured (not borrowed), read through
/// `memory`: the box is a pointer at `rail + field`, 8-aligned, whose borrow count is 0.
pub fn measurable(memory: &dyn Memory, rail: usize, state: &ListState) -> Option<usize> {
    let field = rail.checked_add_signed(state.field)?;
    let boxed = memory.word(field)?;
    if boxed == 0 || !boxed.is_multiple_of(std::mem::align_of::<usize>()) {
        return None;
    }
    let borrow = memory.word(boxed.checked_add_signed(state.borrow)?)?;
    (borrow == 0).then_some(field)
}

/// Home's element with the buttons under it, at `out` (Home's entry): a root `div` holding both.
/// `Ok(false)` and the element as it was when there is nothing to add or no way to add it.
///
/// # Safety
/// `builders` are the client's own functions (or stand-ins with their effects); `out` holds the
/// element the entry function just returned, on the thread that is drawing.
pub unsafe fn decorate(
    builders: &Builders,
    memory: &dyn Memory,
    buttons: &RailButtons,
    out: usize,
) -> bool {
    let nodes = buttons.now();
    if nodes.is_empty() {
        return false;
    }
    let kit = KitDraw {
        builders,
        key_base: RAIL_KEYS,
    };
    let mut drawn = Vec::with_capacity(nodes.len());
    for (node, name) in &nodes {
        // SAFETY: forwarded from the caller's contract.
        let Some(element) = (unsafe { kit.draw(node) }) else {
            continue;
        };
        drawn.push(match name {
            // Over the button, on what is painted before it: what follows would cover a tooltip
            // under it, and room kept for one would move the servers.
            // SAFETY: as above; the element is used once.
            Some(text) => unsafe {
                hover_card::tipped(
                    builders,
                    memory,
                    element,
                    &Tip {
                        group: TIP_GROUP,
                        text,
                        width: TIP_WIDTH,
                        top: tip_top(text),
                    },
                )
            },
            None => element,
        });
    }
    let column = Block {
        style: Style {
            width: Some(Length::Fraction(1.0)),
            ..surface_style(Surface::Centered, Axis::Column, 4.0)
        },
        children: &drawn,
        ..Block::default()
    };
    // SAFETY: as above.
    let children: Vec<Child> = unsafe { builders.block(&column) }
        .map(|built| built.element)
        .into_iter()
        .collect();
    let composed = Composed {
        below: &children,
        ..Composed::default()
    };
    // SAFETY: as above. A refusal leaves Home as the client drew it.
    matches!(
        unsafe { builders.compose(memory, out, &composed) },
        Ok(true)
    )
}

/// The one rail the detours serve.
struct Live {
    memory: Box<dyn Memory + Send + Sync>,
    builders: Builders,
    buttons: Arc<RailButtons>,
    state: ListState,
    frames: Option<Frames>,
}

static LIVE: OnceLock<Live> = OnceLock::new();
static ENTRY: AtomicUsize = AtomicUsize::new(0);
static RENDER: AtomicUsize = AtomicUsize::new(0);
static ENTITY: AtomicU64 = AtomicU64::new(0);

/// The entry function: `(out, &Rail, index, a3, a4, a5, a6, a7) -> out`. The small arguments
/// ride in whole registers or stack slots, so all pass through as `usize`; older builds never
/// read the extra last one.
type EntryFn =
    unsafe extern "C-unwind" fn(usize, usize, usize, usize, usize, usize, usize, usize) -> usize;

/// The list's render: `(out, &Rail, window, cx) -> out`.
type RenderFn = unsafe extern "C-unwind" fn(usize, usize, usize, usize) -> usize;

unsafe extern "C-unwind" fn entry_detour(
    out: usize,
    rail: usize,
    index: usize,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
    a7: usize,
) -> usize {
    // SAFETY: `prepare` stored the trampoline before the detour could be installed; it has the
    // target's signature.
    let original: EntryFn = unsafe { std::mem::transmute(ENTRY.load(Ordering::Acquire)) };
    // The open server, for the member list's marks, when they read it here (nothing otherwise).
    if let Some(live) = LIVE.get() {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::hooks::open_server::note(live.memory.as_ref(), rail);
        }));
    }
    // SAFETY: the client's own call, with the arguments it made it with.
    let returned = unsafe { original(out, rail, index, a3, a4, a5, a6, a7) };
    if index == HOME
        && returned != 0
        && let Some(live) = LIVE.get()
    {
        // A panic here must not unwind through the client's frame.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: what `prepare` requires of the builders; the element is the one just
            // returned, on the drawing thread.
            unsafe {
                decorate(
                    &live.builders,
                    live.memory.as_ref(),
                    &live.buttons,
                    returned,
                )
            }
        }));
    }
    returned
}

unsafe extern "C-unwind" fn render_detour(
    out: usize,
    rail: usize,
    window: usize,
    cx: usize,
) -> usize {
    if let Some(live) = LIVE.get() {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if let Some(entity) = crate::hooks::frames::entity_of(live.memory.as_ref(), cx) {
                ENTITY.store(entity, Ordering::Relaxed);
            }
            if rail != 0 && live.buttons.take_remeasure() {
                match measurable(live.memory.as_ref(), rail, &live.state) {
                    Some(field) => {
                        // SAFETY: `remeasure` is `ListState::remeasure(&self)` of the list at
                        // `field`, whose state is not borrowed (checked just now, on the thread
                        // that holds it).
                        let remeasure: unsafe extern "C-unwind" fn(usize) =
                            unsafe { std::mem::transmute(live.state.remeasure) };
                        unsafe { remeasure(field) };
                    }
                    None => live.buttons.remeasure_again(),
                }
            }
            if let Some(frames) = &live.frames {
                // SAFETY: a render's own window and context, on the UI thread.
                let _ = unsafe { frames.request_in(live.memory.as_ref(), window, cx, REFRESH) };
            }
        }));
    }
    // SAFETY: `prepare` stored the trampoline before the detour could be installed.
    let original: RenderFn = unsafe { std::mem::transmute(RENDER.load(Ordering::Acquire)) };
    // SAFETY: the client's own call, with the arguments it made it with.
    unsafe { original(out, rail, window, cx) }
}

/// Prepares both detours (not active until the set is installed). One rail per process.
///
/// # Safety
/// `entry` and `render` are the entry functions of the server list's entries and render in this
/// process ([`phoecord_sigs::targets::Rail`]), `state.remeasure` its `ListState::remeasure`, and
/// `builders` the client's own functions.
#[cfg(all(native_hooks, target_arch = "x86_64"))]
#[allow(clippy::too_many_arguments)]
pub unsafe fn prepare(
    set: &mut crate::hook::HookSet,
    entry: usize,
    render: usize,
    memory: impl Memory + Send + Sync + 'static,
    builders: Builders,
    buttons: Arc<RailButtons>,
    state: ListState,
    frames: Option<Frames>,
) -> Result<(), String> {
    if LIVE
        .set(Live {
            memory: Box::new(memory),
            builders,
            buttons,
            state,
            frames,
        })
        .is_err()
    {
        return Err("the server list is already wrapped".into());
    }
    // SAFETY: forwarded from the caller's contract; each detour has its target's signature and
    // calls the original with the same arguments.
    let first = unsafe { set.add(entry as *const (), entry_detour as *const ()) }
        .map_err(|e| e.to_string())?;
    // SAFETY: as above.
    let second = unsafe { set.add(render as *const (), render_detour as *const ()) }
        .map_err(|e| e.to_string())?;
    // Both stored before the set is installed, so a detour never runs without them.
    ENTRY.store(first.original() as usize, Ordering::Release);
    RENDER.store(second.original() as usize, Ordering::Release);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn item(plugin: &str, entry: &str, menu: &str) -> Item {
        Item {
            plugin: plugin.into(),
            entry: entry.into(),
            label: format!("{plugin}-{entry}"),
            menu: menu.into(),
            icon: None,
            when: None,
        }
    }

    fn button(plugin: &str, label: &str, icon: Option<&str>) -> Button {
        Button {
            plugin: plugin.into(),
            entry: "e".into(),
            label: label.into(),
            icon: icon.map(Into::into),
        }
    }

    #[test]
    fn every_rail_button_is_a_round_icon_never_a_wide_pill() {
        for b in [
            button("friends", "Friend Requests", Some("UserCircle")),
            button("indicators", "12 online\n340 servers", None),
            button("rpc", "RPC", None),
            button("rpc", "Some very long name indeed", Some("../bad")),
            button(READ_ALL, "Read all", None),
        ] {
            let (node, tip) = node(0, &b);
            let Node::Box(boxed) = &node else {
                panic!("a box: {node:?}");
            };
            assert_eq!(boxed.surface, Surface::RailIcon, "{b:?}");
            assert!(tip.is_some(), "{b:?}");
            // Only icons and short texts inside: nothing that could widen the list.
            let shown = format!("{node:?}");
            assert!(!shown.contains("Friend Requests"), "{shown}");
            assert!(!shown.contains("Some very long name"), "{shown}");
        }
        let (node, tip) = node(0, &button("friends", "Friend Requests", Some("UserCircle")));
        assert!(format!("{node:?}").contains("icons/UserCircle.svg"));
        assert_eq!(tip.as_deref(), Some("Friend Requests"));
    }

    #[test]
    fn counts_show_their_numbers_and_the_tooltip_the_whole_text() {
        assert_eq!(compact("12 online\n340 servers"), ["12", "340"]);
        assert_eq!(compact("1234567 online"), ["123"]);
        assert!(compact("").is_empty());
        let (node, tip) = node(0, &button("i", "12 online\n340 servers", None));
        let shown = format!("{node:?}");
        assert!(
            shown.contains("\"12\"") && shown.contains("\"340\""),
            "{shown}"
        );
        assert!(!shown.contains("online"), "{shown}");
        assert_eq!(tip.as_deref(), Some("12 online\n340 servers"));
        assert!(tip_top("RPC") > tip_top("12 online\n340 servers"));
    }

    #[derive(Default)]
    struct Words(HashMap<usize, u64>);
    impl Memory for Words {
        fn read(&self, addr: usize, buf: &mut [u8]) -> bool {
            buf.chunks_mut(8).enumerate().all(|(i, chunk)| {
                self.0.get(&(addr + i * 8)).is_some_and(|w| {
                    chunk.copy_from_slice(&w.to_le_bytes()[..chunk.len()]);
                    true
                })
            })
        }
    }

    const STATE: ListState = ListState {
        field: 0x40,
        borrow: 0x10,
        remeasure: 0,
    };

    #[test]
    fn only_the_server_list_entries_are_buttons_and_at_most_four() {
        let mut items = vec![item("a", "x", "chat_bar"), item("b", "y", "message")];
        items.extend((0..6).map(|i| item("c", &format!("e{i}"), "server_list")));
        let buttons = buttons_of(items);
        assert_eq!(buttons.len(), MAX_BUTTONS);
        assert!(buttons.iter().all(|b| b.plugin == "c"));
        assert_eq!(buttons[0].entry, "e0");
    }

    #[test]
    fn a_changed_list_asks_for_the_measuring_once() {
        struct Fixed(Vec<Item>);
        impl MenuSink for Fixed {
            fn items(&self) -> Vec<Item> {
                self.0.clone()
            }
            fn click(&self, _: &str, _: &str, _: MenuClick) {}
        }
        let bar = RailButtons::new(Some(Arc::new(Fixed(vec![item("a", "x", "server_list")]))));
        assert!(!bar.take_remeasure());
        bar.refresh();
        assert!(bar.take_remeasure());
        assert!(!bar.take_remeasure(), "taken");
        bar.refresh();
        assert!(!bar.take_remeasure(), "the same buttons");
        assert_eq!(bar.now().len(), 1);
    }

    #[test]
    fn a_click_reaches_the_declaring_plugin_with_the_server_list_menu() {
        use std::sync::Mutex;
        use std::sync::mpsc;
        struct Spy(Mutex<mpsc::Sender<(String, String, MenuClick)>>);
        impl MenuSink for Spy {
            fn items(&self) -> Vec<Item> {
                vec![item("a", "x", "server_list"), item("b", "y", "server_list")]
            }
            fn click(&self, plugin: &str, entry: &str, click: MenuClick) {
                let _ = self
                    .0
                    .lock()
                    .unwrap()
                    .send((plugin.into(), entry.into(), click));
            }
        }
        let (tx, rx) = mpsc::channel();
        let bar = RailButtons::new(Some(Arc::new(Spy(Mutex::new(tx)))));
        bar.refresh();
        bar.press(1);
        let (plugin, entry, click) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!((plugin.as_str(), entry.as_str()), ("b", "y"));
        assert_eq!(click.kind(), MenuKind::ServerList);
        bar.press(9);
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
    }

    #[test]
    fn the_list_is_measured_only_while_its_state_is_not_borrowed() {
        let rail = 0x1000;
        let boxed = 0x2000;
        let mut w = Words::default();
        w.0.insert(rail + 0x40, boxed as u64);
        w.0.insert(boxed + 0x10, 0);
        assert_eq!(measurable(&w, rail, &STATE), Some(rail + 0x40));
        w.0.insert(boxed + 0x10, 1);
        assert_eq!(measurable(&w, rail, &STATE), None, "borrowed");
        w.0.insert(boxed + 0x10, 0);
        w.0.insert(rail + 0x40, (boxed + 1) as u64);
        assert_eq!(measurable(&w, rail, &STATE), None, "misaligned");
        w.0.insert(rail + 0x40, 0);
        assert_eq!(measurable(&w, rail, &STATE), None, "null");
        assert_eq!(
            measurable(&Words::default(), rail, &STATE),
            None,
            "unreadable"
        );
    }
}
