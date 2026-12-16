//! PhoeCord's settings pages as the client's elements (task 2.3.24): the [`Node`]s of
//! [`crate::ui::section`] drawn with PhoeCord's own `div`s ([`Builders::block`]: layout, colours,
//! a click) and the client's switch rows ([`crate::hooks::switch`]), after Vencord's pages:
//! cards with padding, a border and rounded corners, buttons as filled blocks, the plugin cards
//! all of one size ([`PLUGIN_CARD_HEIGHT`]) two to a row, and a page's modal ([`Draw::modal`]) as
//! a dimming scrim with a centred panel, which the caller puts over the page.
//!
//! The page is as high as the pane that holds it and scrolls by itself ([`PAGE_SCROLL`]), so a
//! modal covering it stays in sight wherever the list was scrolled to. Where the pane gives no
//! height the page is as long as its content and the pane scrolls it, as in 0.9.2.
//!
//! Without the style functions the blocks are unstyled and still clickable. The colours are
//! greys with an alpha, so they sit on a light theme as on a dark one; text without a colour of
//! its own takes the client's. A [`Node::Field`] is the client's text input where it is located,
//! else its text.
//!
//! **Not run on Phoenix** (2.5.1): the 0.9.3 layout has not been seen painted.

use super::abi::Memory;
use super::element::{Block, Builders, Child, Click, Hover, intern};
use super::input::{self, Fields};
use super::style::{Align, Border, Direction, Edges, Hsla, Justify, Length, Style};
use super::switch::Switches;
use crate::ui::section::{
    Button, ButtonTone, CardTone, FieldId, Modal, Node, PluginTile, Press, has_dropdown,
    split_modal,
};
use std::collections::HashMap;

/// The numbers the pages' clicks report: one for each distinct [`Press`], kept for the life of
/// the process.
#[derive(Default)]
pub struct Presses {
    all: Vec<Press>,
    keys: HashMap<Press, usize>,
    fields: HashMap<FieldId, usize>,
    /// The side picked when opening a filter. Selecting a tag must not move its list.
    filter_above: bool,
}

impl Presses {
    pub fn key(&mut self, press: &Press) -> usize {
        if let Some(key) = self.keys.get(press) {
            return *key;
        }
        let key = self.all.len();
        self.all.push(press.clone());
        self.keys.insert(press.clone(), key);
        key
    }

    /// The number of a text field's state, one for each distinct field (from 1), kept for the
    /// life of the process.
    pub fn field_key(&mut self, id: &FieldId) -> usize {
        let next = self.fields.len() + 1;
        *self.fields.entry(id.clone()).or_insert(next)
    }

    /// Keep the click position decision across redraws, not the event or its pointers.
    #[cfg(native_hooks)]
    pub(super) fn clicked(&mut self, key: usize) -> Option<Press> {
        let press = self.get(key)?.clone();
        if filter_popup(&press).is_some() {
            self.filter_above = super::click::last_position()
                .is_some_and(|(_, y)| opens_above(y, super::modal::client_height()));
        }
        Some(press)
    }

    pub fn get(&self, key: usize) -> Option<&Press> {
        self.all.get(key)
    }
}

/// The switch rows of the pages report keys from here up, apart from the keys of the switches
/// on the account panel and the toolbox, which share the switch handler.
pub const SWITCH_KEYS: usize = 1 << 24;

const BLURPLE: u32 = 0x5865F2;
const RED: u32 = 0xDA373C;
const AMBER: u32 = 0xF0B232;
const GREY: u32 = 0x808080;
const MUTED_TEXT: u32 = 0x949BA4;
const ALERT_TEXT: u32 = 0xE5A50A;
const WHITE: u32 = 0xFFFFFF;
/// The modal's panel, as the plugins' modals have it (`hooks::modal`).
const PANEL_BACKGROUND: u32 = 0x313338;
const PANEL_TEXT: u32 = 0xDBDEE1;

/// Every plugin card's least height: the name and switch, two lines of description and the
/// padding, as Vencord's equal cards. A longer description makes its row higher, never cut off.
pub const PLUGIN_CARD_HEIGHT: f32 = 96.0;
/// A quick action tile's width, a fraction of the row (Vencord's three to a row on its settings
/// page).
const TILE_WIDTH: f32 = 0.31;
/// A quick action tile's least height: one line of label, or two, in the same tile.
const TILE_HEIGHT: f32 = 52.0;
/// The banner's tint: rose glass (Vencord's card is lilac), light text on it, and the dark ink of
/// its white button.
const BANNER_BACKGROUND: u32 = 0xF07A90;
const BANNER_TEXT: u32 = 0xFFF1F3;
const BANNER_INK: u32 = 0x3B1420;
/// Rounder, as Apple's: cards, the banner, the modal, and pills for buttons and tags.
const RADIUS: f32 = 14.0;
const BANNER_RADIUS: f32 = 18.0;
const MODAL_RADIUS: f32 = 20.0;
const PILL: f32 = 999.0;
/// The banner's least height, its buttons' least width and the mascot's circle.
const BANNER_HEIGHT: f32 = 128.0;
const BANNER_BUTTON_WIDTH: f32 = 170.0;
const MASCOT_SIZE: f32 = 96.0;
/// The mascot's flame, its lighter heart and its face.
const FLAME: u32 = 0xE0485F;
const FLAME_LIGHT: u32 = 0xFFC6A8;
const FACE: u32 = 0x3A0F1E;
const BLUSH: u32 = 0xFF8FA3;
/// The space between the two cells of a [`Node::Columns`] row.
const CELL_GAP: f32 = 12.0;
/// The modal's panel width; narrower where the pane is.
const MODAL_WIDTH: f32 = 560.0;
/// What the window shows besides the panel: the title bar, the pane's header and the space
/// above and below the panel.
const MODAL_MARGIN: f32 = 160.0;
/// What the modal grows from and how far below its place it starts, as it opens.
const MODAL_SCALE: f32 = 0.96;
const MODAL_RISE: f32 = 10.0;
/// How opaque a clickable block and a plugin's card are until the pointer is over them.
const RESTING: f32 = 0.86;
const CARD_RESTING: f32 = 0.92;
/// The Plugins filters open over the cards. Give the scrolling page enough room below the
/// bars to reach the last option even when a search or a filter returned no cards.
const FILTER_HEIGHT: f32 = 300.0;

/// Prefer below if the window has room. Without a viewport measurement, use the space
/// known to be above the click once the full list, bar and settings header fit there.
#[cfg(any(native_hooks, test))]
fn opens_above(y: f32, viewport: Option<f32>) -> bool {
    const HEADER_AND_BAR: f32 = 160.0;
    const FOOTER_AND_BAR: f32 = 104.0;
    y >= FILTER_HEIGHT + HEADER_AND_BAR
        && viewport.is_none_or(|height| height - y < FILTER_HEIGHT + FOOTER_AND_BAR)
}

fn filter_popup(toggle: &Press) -> Option<&'static str> {
    match toggle {
        Press::FilterMenu => Some("phoecord-plugin-filter"),
        Press::TagMenu => Some("phoecord-plugin-tags"),
        _ => None,
    }
}

/// How far above its place the filter's list starts.
const LIST_DROP: f32 = 8.0;
/// The panel's most height when the window cannot be asked, and its least on a small one.
const MODAL_HEIGHT: f32 = 520.0;
const MODAL_LEAST: f32 = 260.0;

/// The most height of the modal's panel in a window `viewport` logical pixels high: what does
/// not fit scrolls in the body, so the header stays in sight.
pub fn modal_max_height(viewport: Option<f32>) -> f32 {
    viewport.map_or(MODAL_HEIGHT, |h| (h - MODAL_MARGIN).max(MODAL_LEAST))
}
/// The padding above and below the panel, inside the shade.
const SHADE_PADDING: f32 = 24.0;

/// The least height of the area that closes the modal on a click: about the window's. A share
/// of the pane is not enough: where the pane gives no height it comes to nothing, the area ends
/// with the panel, and a click below it reaches no element of PhoeCord's.
pub fn shade_min_height(viewport: Option<f32>) -> f32 {
    modal_max_height(viewport) + 2.0 * SHADE_PADDING
}
/// The element ids the page's and the modal body's scrolling keep their offset under.
pub const PAGE_SCROLL: &str = "phoecord-page-scroll";
/// The least a fading element shows.
const LEAST_SHOWN: f32 = 0.4;

/// The opacity of something `p` of the way in.
fn faded(p: f32) -> f32 {
    LEAST_SHOWN + (1.0 - LEAST_SHOWN) * p
}
/// The restart card's button and border, as Vencord's warm ones.
const RESTART_BUTTON: u32 = 0xE8C39E;
const RESTART_BORDER: u32 = 0xE0A458;
/// The "\u{21ba}" pill of a switch row with a reset: its size, its distance from the row's top,
/// and the gap after the label (whose width [`label_width`] estimates).
const RESET_WIDTH: f32 = 30.0;
const RESET_HEIGHT: f32 = 24.0;
const RESET_TOP: f32 = 4.0;
const RESET_GAP: f32 = 8.0;
/// A character of a switch label, in pixels (the client's 14 px semibold).
const LABEL_CHAR: f32 = 7.6;

/// About how wide the client's switch row draws `label`.
fn label_width(label: &str) -> f32 {
    label.chars().count() as f32 * LABEL_CHAR
}
const MODAL_BODY: &str = "phoecord-page-modal-body";
/// The scrim's id: the X has the same key, so it needs another id.
const SCRIM: &str = "phoecord-page-scrim";

fn column(gap: f32) -> Style {
    Style {
        flex: Some(Direction::Column),
        gap: Some(gap),
        ..Style::default()
    }
}

fn row(gap: f32) -> Style {
    Style {
        flex: Some(Direction::Row),
        wrap: true,
        align: Some(Align::Center),
        gap: Some(gap),
        ..Style::default()
    }
}

fn card_style(tone: CardTone) -> Style {
    let (border, background) = match tone {
        // Tinted glass: a faint fill of the tone and a hairline of it, over the client's own
        // background, so a light theme and a dark one both show through.
        CardTone::Plain => (Hsla::rgb(GREY, 0.18), Hsla::rgb(GREY, 0.07)),
        CardTone::Warning => (Hsla::rgb(AMBER, 0.45), Hsla::rgb(AMBER, 0.1)),
        CardTone::Active => (Hsla::rgb(BLURPLE, 0.45), Hsla::rgb(BLURPLE, 0.14)),
    };
    Style {
        padding: Some(Edges::all(12.0)),
        border: Some(Border {
            width: 1.0,
            color: border,
        }),
        background: Some(background),
        radius: Some(RADIUS),
        ..column(6.0)
    }
}

fn button_style(tone: ButtonTone) -> Style {
    let (background, text) = match tone {
        ButtonTone::Primary | ButtonTone::Selected => {
            (Hsla::rgb(BLURPLE, 1.0), Some(Hsla::rgb(WHITE, 1.0)))
        }
        ButtonTone::Danger => (Hsla::rgb(RED, 1.0), Some(Hsla::rgb(WHITE, 1.0))),
        ButtonTone::Plain => (Hsla::rgb(GREY, 0.18), None),
    };
    Style {
        padding: Some(Edges::xy(16.0, 7.0)),
        background: Some(background),
        text_color: text,
        text_size: Some(14.0),
        radius: Some(PILL),
        ..Style::default()
    }
}

/// A small rounded label or button: a tag, a link in a modal's header.
fn pill_style() -> Style {
    Style {
        padding: Some(Edges::xy(10.0, 3.0)),
        radius: Some(PILL),
        background: Some(Hsla::rgb(GREY, 0.16)),
        text_size: Some(12.0),
        ..Style::default()
    }
}

/// A block placed at `top`/`left` in its parent, `w` by `h`, with `style`'s looks.
fn at(top: f32, left: f32, w: f32, h: f32, style: Style) -> Style {
    Style {
        inset: Some([Some(top), None, None, Some(left)]),
        width: Some(Length::Px(w)),
        height: Some(Length::Px(h)),
        ..style
    }
}

/// A filled shape: `color` at `alpha`, all corners `radius`.
fn shape(color: u32, alpha: f32, radius: f32) -> Style {
    Style {
        background: Some(Hsla::rgb(color, alpha)),
        radius: Some(radius),
        ..Style::default()
    }
}

fn text_style(size: Option<f32>, color: Option<u32>) -> Style {
    Style {
        text_size: size,
        text_color: color.map(|c| Hsla::rgb(c, 1.0)),
        ..Style::default()
    }
}

/// The client's text fields on a page being drawn.
pub struct InputDraw<'a> {
    pub mem: &'a dyn Memory,
    /// The draw the fields are part of.
    pub at: input::Draw,
    pub fields: &'a mut Fields,
    /// What the user typed since the last draw, by field, for the caller to act on.
    pub typed: Vec<(FieldId, String)>,
}

/// What a page is drawn with.
pub struct Draw<'a> {
    pub builders: &'a Builders,
    pub switches: &'a Switches,
    pub presses: &'a mut Presses,
    /// `None` when the client's text fields are not located: a field is drawn as its text.
    pub input: Option<InputDraw<'a>>,
    pub motion: Motion,
}

/// How far in the moving parts of a page are ([`crate::ui::transitions`]): 1 is at rest.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion {
    pub modal: f32,
    pub list: f32,
}

impl Default for Motion {
    fn default() -> Motion {
        Motion {
            modal: 1.0,
            list: 1.0,
        }
    }
}

impl Draw<'_> {
    /// The page: a column as high as the pane holding one scrolling column with `nodes`, less
    /// a modal at their end ([`Draw::modal`] draws that).
    ///
    /// # Safety
    /// The builders' and switches' functions must be the client's own, and the call made on its
    /// UI thread inside a draw; the result must be used once, in that draw.
    pub unsafe fn page(&mut self, nodes: &[Node]) -> Option<Child> {
        let (nodes, _) = split_modal(nodes);
        let list = Style {
            padding: Some(Edges::xy(0.0, 8.0)),
            width: Some(Length::Fraction(1.0)),
            grow: Some(1.0),
            shrink: Some(1.0),
            min_height: Some(Length::Px(0.0)),
            scroll_y: true,
            ..column(12.0)
        };
        let root = Style {
            width: Some(Length::Fraction(1.0)),
            height: Some(Length::Fraction(1.0)),
            ..column(0.0)
        };
        // SAFETY: forwarded from the caller's contract.
        unsafe {
            // What is above and with the dropdowns is painted after what is below them, so an
            // open list lies over the page instead of under it.
            let split = nodes.iter().rposition(|n| has_dropdown(n, false));
            let children = match split {
                Some(at) => {
                    let (head, rest) = nodes.split_at(at + 1);
                    // Extra scroll room belongs at the end, not between the filters and cards.
                    let popup = matches!(&nodes[at], Node::Columns(cells) if cells.iter().any(|cell| {
                        matches!(cell, Node::Dropdown { open: true, toggle, .. } if filter_popup(toggle).is_some())
                    }));
                    let rest = self.nodes(rest);
                    let rest = self.block(
                        Style {
                            min_height: (popup && !self.presses.filter_above)
                                .then_some(Length::Px(FILTER_HEIGHT)),
                            ..column(12.0)
                        },
                        None,
                        &rest,
                    );
                    let head = self.nodes(head);
                    let head = self.block(column(12.0), None, &head);
                    let both: Vec<Child> = rest.into_iter().chain(head).collect();
                    let style = Style {
                        flex: Some(Direction::ColumnReverse),
                        shrink: Some(0.0),
                        ..column(12.0)
                    };
                    self.block(style, None, &both).into_iter().collect()
                }
                None => self.nodes(nodes),
            };
            let list = self.named(list, PAGE_SCROLL, &children)?;
            // Over the page's top edge and out of the flow: nothing moves when it appears.
            let card = nodes.iter().find_map(|node| match node {
                Node::Restart {
                    title,
                    body,
                    button,
                } => self.restart(title, body, button),
                _ => None,
            });
            let parts: Vec<Child> = [list].into_iter().chain(card).collect();
            self.block(root, None, &parts)
        }
    }

    /// The modal at the end of `nodes`, if there is one: an unpainted area as large as it can
    /// be (a click on it closes the modal) with the panel near its top: the title and the X,
    /// then the body. The caller shows it in the page's place. The panel is at most as high as
    /// a window `viewport` pixels high allows; its body scrolls.
    ///
    /// # Safety
    /// As [`Draw::page`].
    pub unsafe fn modal(&mut self, nodes: &[Node], viewport: Option<f32>) -> Option<Child> {
        let (
            _,
            Some(Modal {
                title,
                close,
                links,
                children,
            }),
        ) = split_modal(nodes)
        else {
            return None;
        };
        // SAFETY (every call below): forwarded from the caller's contract.
        unsafe {
            let title = self.text(title, text_style(Some(20.0), None));
            let x = self.button(
                "✕",
                Style {
                    padding: Some(Edges::xy(9.0, 4.0)),
                    radius: Some(PILL),
                    background: Some(Hsla::rgb(GREY, 0.16)),
                    text_size: Some(16.0),
                    ..Style::default()
                },
                close,
            );
            let header_style = Style {
                shrink: Some(0.0),
                flex: Some(Direction::Row),
                align: Some(Align::Center),
                justify: Some(Justify::SpaceBetween),
                gap: Some(8.0),
                ..Style::default()
            };
            // Vencord's website and source icons sit before the X.
            let mut ends = Vec::with_capacity(links.len() + 1);
            for link in links {
                ends.extend(self.button(&link.label, pill_style(), &link.press));
            }
            ends.extend(x);
            let ends_style = Style {
                flex: Some(Direction::Row),
                align: Some(Align::Center),
                gap: Some(6.0),
                ..Style::default()
            };
            let ends = self.block(ends_style, None, &ends);
            let header: Vec<Child> = title.into_iter().chain(ends).collect();
            let header = self.block(header_style, None, &header);
            let body = self.nodes(children);
            let body_style = Style {
                min_height: Some(Length::Px(0.0)),
                shrink: Some(1.0),
                scroll_y: true,
                ..column(12.0)
            };
            let body = self.named(body_style, MODAL_BODY, &body);
            // Fades in, grows the last few percent and rises into place.
            let p = self.motion.modal;
            let panel = Style {
                opacity: (p < 1.0).then_some(faded(p)),
                width: Some(Length::Px(
                    MODAL_WIDTH * (MODAL_SCALE + (1.0 - MODAL_SCALE) * p),
                )),
                margin: (p < 1.0).then(|| Edges {
                    top: MODAL_RISE * (1.0 - p),
                    ..Edges::all(0.0)
                }),
                min_width: Some(Length::Px(0.0)),
                max_height: Some(Length::Px(modal_max_height(viewport))),
                shrink: Some(1.0),
                padding: Some(Edges::all(20.0)),
                background: Some(Hsla::rgb(PANEL_BACKGROUND, 0.94)),
                border: Some(Border {
                    width: 1.0,
                    color: Hsla::rgb(WHITE, 0.12),
                }),
                radius: Some(MODAL_RADIUS),
                text_color: Some(Hsla::rgb(PANEL_TEXT, 1.0)),
                blocks_hits: true,
                ..column(14.0)
            };
            let parts: Vec<Child> = header.into_iter().chain(body).collect();
            let panel = self.block(panel, None, &parts)?;
            // The panel near the top of what the modal is drawn as, never in the middle: on a
            // pane that scrolls the page itself, the middle of a long page is out of sight (0.9.4,
            // a dimmed pane and no panel).
            let shade = Style {
                width: Some(Length::Fraction(1.0)),
                min_height: Some(Length::Px(shade_min_height(viewport))),
                padding: Some(Edges::xy(16.0, SHADE_PADDING)),
                align: Some(Align::Center),
                justify: Some(Justify::Start),
                blocks_hits: true,
                ..column(0.0)
            };
            let key = self.presses.key(close);
            let block = Block {
                style: shade,
                click: Some(Click { id: SCRIM, key }),
                children: &[panel],
                ..Block::default()
            };
            self.builders.block(&block).ok().map(|built| built.element)
        }
    }

    /// Vencord's restart card: amber border, title, line, and a button as wide as the card.
    ///
    /// # Safety
    /// As [`Draw::page`].
    unsafe fn restart(&mut self, title: &str, body: &str, button: &Button) -> Option<Child> {
        // SAFETY (every call below): forwarded from the caller's contract.
        unsafe {
            let title = self.text(title, text_style(Some(16.0), None));
            let body = self.text(body, text_style(Some(13.0), None));
            let go = self.button(
                &button.label,
                Style {
                    width: Some(Length::Fraction(1.0)),
                    padding: Some(Edges::xy(12.0, 6.0)),
                    radius: Some(RADIUS),
                    background: Some(Hsla::rgb(RESTART_BUTTON, 1.0)),
                    text_color: Some(Hsla::rgb(WHITE, 1.0)),
                    justify: Some(Justify::Center),
                    align: Some(Align::Center),
                    ..column(0.0)
                },
                &button.press,
            );
            let parts: Vec<Child> = title.into_iter().chain(body).chain(go).collect();
            let style = Style {
                inset: Some([Some(0.0), Some(0.0), None, Some(0.0)]),
                padding: Some(Edges::all(14.0)),
                background: Some(Hsla::rgb(PANEL_BACKGROUND, 1.0)),
                border: Some(Border {
                    width: 1.0,
                    color: Hsla::rgb(RESTART_BORDER, 0.7),
                }),
                radius: Some(RADIUS),
                text_color: Some(Hsla::rgb(PANEL_TEXT, 1.0)),
                blocks_hits: true,
                ..column(6.0)
            };
            self.block(style, None, &parts)
        }
    }

    /// A block that keeps its scroll offset under `id`.
    ///
    /// # Safety
    /// As [`Draw::page`].
    unsafe fn named(
        &mut self,
        style: Style,
        id: &'static str,
        children: &[Child],
    ) -> Option<Child> {
        let block = Block {
            style,
            children,
            id: Some(id),
            ..Block::default()
        };
        // SAFETY: forwarded from the caller's contract.
        unsafe { self.builders.block(&block) }
            .ok()
            .map(|built| built.element)
    }

    /// A button: `label` in a block of `style` that reports `press`.
    ///
    /// # Safety
    /// As [`Draw::page`].
    unsafe fn button(&mut self, label: &str, style: Style, press: &Press) -> Option<Child> {
        let text = Child::Text(intern(label)?);
        // SAFETY: forwarded from the caller's contract.
        unsafe { self.block(style, Some(press), &[text]) }
    }

    /// A plugin's card: the switch row with its name and the icon beside it, the description
    /// under them; at least [`PLUGIN_CARD_HEIGHT`] high, as high as its row.
    ///
    /// # Safety
    /// As [`Draw::page`].
    unsafe fn plugin(&mut self, tile: &PluginTile) -> Option<Child> {
        // SAFETY (every call below): forwarded from the caller's contract.
        unsafe {
            let switch = self.switch(&tile.name, tile.on, &tile.enable);
            let grow = Style {
                grow: Some(1.0),
                shrink: Some(1.0),
                ..Style::default()
            };
            let switch = switch.and_then(|s| self.block(grow, None, &[s]));
            let icon_style = Style {
                padding: Some(Edges::xy(6.0, 2.0)),
                radius: Some(PILL),
                text_size: Some(18.0),
                text_color: Some(Hsla::rgb(MUTED_TEXT, 1.0)),
                ..Style::default()
            };
            let icon = self.button(tile.icon.glyph(), icon_style, &tile.open);
            let header_style = Style {
                flex: Some(Direction::Row),
                align: Some(Align::Center),
                gap: Some(6.0),
                ..Style::default()
            };
            let star_style = Style {
                text_color: Some(match tile.favorite {
                    true => Hsla::rgb(AMBER, 1.0),
                    false => Hsla::rgb(MUTED_TEXT, 1.0),
                }),
                ..icon_style
            };
            let star = if tile.favorite { "★" } else { "☆" };
            let star = self.button(star, star_style, &tile.star);
            let header: Vec<Child> = switch.into_iter().chain(star).chain(icon).collect();
            let header = self.block(header_style, None, &header);
            let description =
                self.text(&tile.description, text_style(Some(13.0), Some(MUTED_TEXT)));
            let alert = match &tile.alert {
                Some(alert) => self.text(alert, text_style(Some(13.0), Some(ALERT_TEXT))),
                None => None,
            };
            // At least one height for all; a longer description makes its whole row higher (the
            // row stretches both cells), so nothing is cut off.
            let style = Style {
                min_height: Some(Length::Px(PLUGIN_CARD_HEIGHT)),
                min_width: Some(Length::Px(0.0)),
                grow: Some(1.0),
                ..card_style(CardTone::Plain)
            };
            let children: Vec<Child> = header.into_iter().chain(description).chain(alert).collect();
            let key = self.presses.key(&tile.open);
            let block = Block {
                hover: Hover::Lift {
                    group: intern(&format!("phoecord-card{key}"))?,
                    until: CARD_RESTING,
                },
                style,
                children: &children,
                ..Block::default()
            };
            self.builders.block(&block).ok().map(|built| built.element)
        }
    }

    /// Vencord's "Support the Project" card: a coloured banner, scattered hearts and bubbles behind
    /// the text, its buttons of one size, and PhoeCord's mascot in a white circle on the right.
    ///
    /// # Safety
    /// As [`Draw::page`].
    unsafe fn banner(&mut self, title: &str, body: &str, buttons: &[Button]) -> Option<Child> {
        // SAFETY (every call below): forwarded from the caller's contract.
        unsafe {
            // The decoration, drawn first so the text is over it: bubbles and hearts, white and
            // faint, as Vencord's flowers.
            let mut decor = Vec::new();
            // Only at the corners and around the mascot, never over the text or the buttons
            // (0.9.5's first look had a bubble on "Community Discord").
            for &(top, left, size) in &[
                (-22.0, -18.0, 48.0),
                (-26.0, 470.0, 44.0),
                (96.0, 600.0, 46.0),
                (104.0, 455.0, 20.0),
            ] {
                decor.extend(self.block(
                    at(top, left, size, size, shape(WHITE, 0.22, size / 2.0)),
                    None,
                    &[],
                ));
            }
            for &(top, left, size) in
                &[(8.0, 462.0, 16.0), (70.0, 478.0, 13.0), (10.0, 612.0, 14.0)]
            {
                let heart = Style {
                    inset: Some([Some(top), None, None, Some(left)]),
                    text_size: Some(size),
                    text_color: Some(Hsla::rgb(WHITE, 0.45)),
                    ..Style::default()
                };
                decor.extend(self.text("♥", heart));
            }

            let title = self.text(title, text_style(Some(16.0), Some(BANNER_TEXT)));
            let body = self.text(body, text_style(Some(13.0), Some(BANNER_TEXT)));
            let mut row_children = Vec::with_capacity(buttons.len());
            for (i, b) in buttons.iter().enumerate() {
                let style = Style {
                    min_width: Some(Length::Px(BANNER_BUTTON_WIDTH)),
                    padding: Some(Edges::xy(14.0, 7.0)),
                    background: Some(Hsla::rgb(WHITE, if i == 0 { 0.92 } else { 0.16 })),
                    text_color: Some(Hsla::rgb(
                        if i == 0 { BANNER_INK } else { BANNER_TEXT },
                        1.0,
                    )),
                    text_size: Some(14.0),
                    radius: Some(PILL),
                    align: Some(Align::Center),
                    justify: Some(Justify::Center),
                    flex: Some(Direction::Row),
                    ..Style::default()
                };
                let label = if i == 0 {
                    format!("♡  {}", b.label)
                } else {
                    b.label.clone()
                };
                row_children.extend(self.button(&label, style, &b.press));
            }
            let buttons = self.block(row(8.0), None, &row_children);
            let words: Vec<Child> = title.into_iter().chain(body).chain(buttons).collect();
            let words_style = Style {
                grow: Some(1.0),
                shrink: Some(1.0),
                min_width: Some(Length::Px(0.0)),
                ..column(8.0)
            };
            let words = self.block(words_style, None, &words);
            let mascot = self.mascot();
            let content_style = Style {
                flex: Some(Direction::Row),
                align: Some(Align::Center),
                gap: Some(16.0),
                ..Style::default()
            };
            let content: Vec<Child> = words.into_iter().chain(mascot).collect();
            let content = self.block(content_style, None, &content);

            let style = Style {
                padding: Some(Edges::xy(20.0, 16.0)),
                background: Some(Hsla::rgb(BANNER_BACKGROUND, 0.30)),
                border: Some(Border {
                    width: 1.0,
                    color: Hsla::rgb(BANNER_BACKGROUND, 0.55),
                }),
                radius: Some(BANNER_RADIUS),
                min_height: Some(Length::Px(BANNER_HEIGHT)),
                justify: Some(Justify::Center),
                // Cuts the decoration off at the banner's edge.
                scroll_y: true,
                ..column(0.0)
            };
            let children: Vec<Child> = decor.into_iter().chain(content).collect();
            self.block(style, None, &children)
        }
    }

    /// PhoeCord's mascot, a little flame with a face, in a white circle: built from blocks, since
    /// the client draws no picture of PhoeCord's on 0.1.0.2498 (`element_image_into_any`).
    ///
    /// # Safety
    /// As [`Draw::page`].
    unsafe fn mascot(&mut self) -> Option<Child> {
        // SAFETY (every call below): forwarded from the caller's contract.
        unsafe {
            let mut parts = Vec::new();
            // The flame: a drop with its point up and to the left, and its lighter heart.
            let flame = Style {
                corners: Some([3.0, 30.0, 30.0, 30.0]),
                ..at(16.0, 18.0, 60.0, 60.0, shape(FLAME, 1.0, 0.0))
            };
            parts.extend(self.block(flame, None, &[]));
            // A lighter belly at the bottom of the flame, under the smile.
            let heart = Style {
                corners: Some([10.0, 10.0, 14.0, 14.0]),
                ..at(62.0, 30.0, 38.0, 13.0, shape(FLAME_LIGHT, 0.9, 0.0))
            };
            parts.extend(self.block(heart, None, &[]));
            // The face: eyes with a shine, cheeks, a smile.
            for left in [34.0, 54.0] {
                parts.extend(self.block(
                    at(40.0, left, 8.0, 10.0, shape(FACE, 1.0, 4.0)),
                    None,
                    &[],
                ));
                parts.extend(self.block(
                    at(41.0, left + 4.0, 3.0, 3.0, shape(WHITE, 1.0, 1.5)),
                    None,
                    &[],
                ));
            }
            for left in [27.0, 61.0] {
                parts.extend(self.block(
                    at(52.0, left, 9.0, 5.0, shape(BLUSH, 0.85, 2.5)),
                    None,
                    &[],
                ));
            }
            let smile = Style {
                corners: Some([0.0, 0.0, 5.0, 5.0]),
                ..at(53.0, 44.0, 10.0, 5.0, shape(FACE, 1.0, 0.0))
            };
            parts.extend(self.block(smile, None, &[]));
            let circle = Style {
                width: Some(Length::Px(MASCOT_SIZE)),
                height: Some(Length::Px(MASCOT_SIZE)),
                min_width: Some(Length::Px(MASCOT_SIZE)),
                shrink: Some(0.0),
                ..shape(WHITE, 0.9, MASCOT_SIZE / 2.0)
            };
            self.block(circle, None, &parts)
        }
    }

    /// Vencord's filter: a bar with the picked option and an arrow, and under it, when open,
    /// every option, the picked one ticked.
    ///
    /// # Safety
    /// As [`Draw::page`].
    unsafe fn dropdown(
        &mut self,
        label: &str,
        open: bool,
        toggle: &Press,
        options: &[Button],
    ) -> Option<Child> {
        // SAFETY (every call below): forwarded from the caller's contract.
        unsafe {
            let row = Style {
                flex: Some(Direction::Row),
                align: Some(Align::Center),
                justify: Some(Justify::SpaceBetween),
                padding: Some(Edges::xy(12.0, 8.0)),
                text_size: Some(14.0),
                radius: Some(10.0),
                pointer: true,
                ..Style::default()
            };
            let bar = Style {
                background: Some(Hsla::rgb(GREY, 0.12)),
                border: Some(Border {
                    width: 1.0,
                    color: Hsla::rgb(if open { BLURPLE } else { GREY }, 0.5),
                }),
                ..row
            };
            let name = self.text(label, Style::default());
            let arrow = self.text(
                if open { "▴" } else { "▾" },
                text_style(None, Some(MUTED_TEXT)),
            );
            let bar_children: Vec<Child> = name.into_iter().chain(arrow).collect();
            let bar = self.block(bar, Some(toggle), &bar_children);
            let popup = filter_popup(toggle);
            let list = if open {
                let mut items = Vec::with_capacity(options.len());
                for option in options {
                    let picked = option.tone == ButtonTone::Selected;
                    let name = self.text(&option.label, Style::default());
                    let tick = self.text(if picked { "✓" } else { " " }, Style::default());
                    let children: Vec<Child> = name.into_iter().chain(tick).collect();
                    let style = Style {
                        background: picked.then(|| Hsla::rgb(GREY, 0.14)),
                        shrink: popup.map(|_| 0.0),
                        ..row
                    };
                    items.extend(self.block(style, Some(&option.press), &children));
                }
                let p = self.motion.list;
                let list = Style {
                    // Never wholly clear: a fade that gets no frames still shows its options.
                    opacity: (p < 1.0).then_some(faded(p)),
                    margin: (p < 1.0).then(|| Edges {
                        bottom: LIST_DROP * (1.0 - p),
                        top: -LIST_DROP * (1.0 - p),
                        ..Edges::all(0.0)
                    }),
                    padding: Some(Edges::all(4.0)),
                    background: Some(Hsla::rgb(PANEL_BACKGROUND, 1.0)),
                    border: Some(Border {
                        width: 1.0,
                        color: Hsla::rgb(GREY, 0.18),
                    }),
                    radius: Some(RADIUS),
                    text_color: Some(Hsla::rgb(PANEL_TEXT, 1.0)),
                    blocks_hits: true,
                    ..column(2.0)
                };
                if let Some(id) = popup {
                    // A zero-height anchor at the bar's edge. The gap is part of the inset,
                    // so opening a list never adds any height to the filter row.
                    let (top, bottom) = if self.presses.filter_above {
                        (None, Some(4.0))
                    } else {
                        (Some(4.0), None)
                    };
                    let panel = Style {
                        inset: Some([top, Some(0.0), bottom, Some(0.0)]),
                        max_height: Some(Length::Px(FILTER_HEIGHT)),
                        scroll_y: true,
                        ..list
                    };
                    let anchor = Style {
                        height: Some(Length::Px(0.0)),
                        ..column(0.0)
                    };
                    self.named(panel, id, &items)
                        .and_then(|list| self.block(anchor, None, &[list]))
                } else {
                    // Experiments and modal choices can be at the bottom of a scrolling
                    // pane. Leave them in flow so the pane can scroll to every option.
                    self.block(list, None, &items)
                }
            } else {
                None
            };
            let mut children: Vec<Child> = bar.into_iter().chain(list).collect();
            if popup.is_some() && self.presses.filter_above {
                children.reverse();
            }
            self.block(
                column(if popup.is_some() { 0.0 } else { 4.0 }),
                None,
                &children,
            )
        }
    }

    /// An author: a round badge with the first letter of the name, in a colour of its own, and
    /// the name.
    ///
    /// # Safety
    /// As [`Draw::page`].
    unsafe fn person(&mut self, name: &str) -> Option<Child> {
        const COLOURS: [u32; 6] = [0x5865F2, 0xEB459E, 0x57F287, 0xFEE75C, 0xED4245, 0x3BA55C];
        let hash = name
            .bytes()
            .fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(b.into()));
        let colour = COLOURS[hash as usize % COLOURS.len()];
        let initial: String = name
            .chars()
            .next()
            .map(|c| c.to_uppercase().collect())
            .unwrap_or_default();
        // SAFETY (every call below): forwarded from the caller's contract.
        unsafe {
            let letter = Child::Text(intern(&initial)?);
            let badge = Style {
                width: Some(Length::Px(24.0)),
                height: Some(Length::Px(24.0)),
                align: Some(Align::Center),
                justify: Some(Justify::Center),
                text_color: Some(Hsla::rgb(WHITE, 1.0)),
                text_size: Some(12.0),
                ..Style {
                    flex: Some(Direction::Row),
                    ..shape(colour, 1.0, 12.0)
                }
            };
            let badge = self.block(badge, None, &[letter]);
            let name = self.text(name, text_style(Some(13.0), None));
            let style = Style {
                flex: Some(Direction::Row),
                align: Some(Align::Center),
                gap: Some(6.0),
                ..Style::default()
            };
            let both: Vec<Child> = badge.into_iter().chain(name).collect();
            self.block(style, None, &both)
        }
    }

    /// The client's switch row reporting `press`.
    ///
    /// # Safety
    /// As [`Draw::page`].
    unsafe fn switch(&mut self, label: &str, on: bool, press: &Press) -> Option<Child> {
        let key = self.presses.key(press);
        let id = intern(&format!("phoecord-s{key}"))?;
        let label = intern(label)?;
        // SAFETY: forwarded from the caller's contract.
        unsafe {
            self.switches
                .element(id, label, on, SWITCH_KEYS + key)
                .map(Child::Ready)
        }
    }

    /// # Safety
    /// As [`Draw::page`]; each [`Child::Ready`] in `children` is used here only.
    unsafe fn block(
        &mut self,
        style: Style,
        press: Option<&Press>,
        children: &[Child],
    ) -> Option<Child> {
        let click = match press {
            Some(press) => {
                let key = self.presses.key(press);
                Some(Click {
                    id: intern(&format!("phoecord-b{key}"))?,
                    key,
                })
            }
            None => None,
        };
        let block = Block {
            hover: click.map_or(Hover::None, |click| Hover::Lift {
                group: click.id,
                until: RESTING,
            }),
            style,
            click,
            children,
            ..Block::default()
        };
        // SAFETY: forwarded from the caller's contract.
        unsafe { self.builders.block(&block) }
            .ok()
            .map(|built| built.element)
    }

    /// # Safety
    /// As [`Draw::page`].
    unsafe fn text(&mut self, text: &str, style: Style) -> Option<Child> {
        if text.is_empty() {
            return None;
        }
        let child = Child::Text(intern(text)?);
        if style == Style::default() {
            return Some(child);
        }
        // SAFETY: forwarded from the caller's contract.
        unsafe { self.block(style, None, &[child]) }
    }

    /// The client's text field of `id`, holding `value` when it is new; what the user typed is
    /// kept in [`InputDraw::typed`]. `None` without input states or when the field cannot be made.
    ///
    /// # Safety
    /// As [`Draw::page`].
    unsafe fn input_field(&mut self, id: &FieldId, value: &str, shown: &str) -> Option<Child> {
        // What the field says while it is empty: that there is no value, or that it is hidden.
        let placeholder = if value.is_empty() { shown } else { "" };
        let key = self.presses.field_key(id);
        let input = self.input.as_mut()?;
        let mut said = None;
        // SAFETY: forwarded from the caller's contract.
        let field = unsafe {
            self.builders.text_input(
                input.mem,
                &mut *input.fields,
                input.at,
                key,
                value,
                placeholder,
                |text| said = Some(text.to_string()),
            )
        };
        if let Some(text) = said {
            input.typed.push((id.clone(), text));
        }
        field
    }

    /// # Safety
    /// As [`Draw::page`].
    /// A node in a cell of [`Node::Columns`]: a card grows to the cell's height, so the two cards
    /// of a row are of one height.
    ///
    /// # Safety
    /// As [`Draw::page`].
    unsafe fn cell(&mut self, node: &Node) -> Option<Child> {
        // SAFETY (both calls): forwarded from the caller's contract.
        match node {
            Node::Card {
                tone,
                press,
                children,
            } => {
                let children = unsafe { self.nodes(children) };
                let style = Style {
                    grow: Some(1.0),
                    min_width: Some(Length::Px(0.0)),
                    ..card_style(*tone)
                };
                unsafe { self.block(style, press.as_ref(), &children) }
            }
            other => unsafe { self.node(other) },
        }
    }

    unsafe fn nodes(&mut self, nodes: &[Node]) -> Vec<Child> {
        // SAFETY: forwarded from the caller's contract.
        nodes
            .iter()
            .filter_map(|node| unsafe { self.node(node) })
            .collect()
    }

    /// One node as an element; `None` for one that draws nothing, or whose strings or callback
    /// cannot be kept.
    ///
    /// # Safety
    /// As [`Draw::page`].
    unsafe fn node(&mut self, node: &Node) -> Option<Child> {
        // SAFETY (every call below): forwarded from the caller's contract.
        match node {
            Node::Title(t) => unsafe { self.text(t, text_style(Some(20.0), None)) },
            Node::Heading(t) => unsafe { self.text(t, text_style(Some(16.0), None)) },
            Node::Text(t) => unsafe { self.text(t, Style::default()) },
            Node::Muted(t) => unsafe { self.text(t, text_style(Some(13.0), Some(MUTED_TEXT))) },
            Node::Alert(t) => unsafe { self.text(t, text_style(None, Some(ALERT_TEXT))) },
            Node::Field { id, value, shown } => {
                if let Some(field) = unsafe { self.input_field(id, value, shown) } {
                    if self.builders.fields_hold_values() {
                        return Some(field);
                    }
                    // The search bar starts empty: what it holds is said above it.
                    let now = unsafe { self.text(shown, text_style(Some(13.0), Some(MUTED_TEXT))) };
                    let children: Vec<Child> = now.into_iter().chain([field]).collect();
                    return unsafe { self.block(column(4.0), None, &children) };
                }
                let style = Style {
                    padding: Some(Edges::xy(10.0, 6.0)),
                    background: Some(Hsla::rgb(GREY, 0.12)),
                    radius: Some(10.0),
                    ..Style::default()
                };
                unsafe { self.text(shown, style) }
            }
            Node::NoInput(t) if self.input.is_none() => unsafe {
                self.text(t, text_style(Some(13.0), Some(MUTED_TEXT)))
            },
            Node::NoInput(_) => None,
            Node::Switch { label, on, press } => unsafe { self.switch(label, *on, press) },
            Node::ResetSwitch {
                label,
                on,
                press,
                reset,
            } => {
                // The client's own switch row, label and all, so the label has its weight and
                // the switch its column; the "\u{21ba}" is laid over the row, just past the
                // label's end, because a pill in the row's flow would push the switch left.
                let row = unsafe { self.switch(label, *on, press) };
                let pill = Style {
                    align: Some(Align::Center),
                    justify: Some(Justify::Center),
                    ..pill_style()
                };
                let reset_at = at(
                    RESET_TOP,
                    label_width(label) + RESET_GAP,
                    RESET_WIDTH,
                    RESET_HEIGHT,
                    pill,
                );
                let mut children = Vec::from_iter(row);
                children.extend(unsafe { self.button("\u{21ba}", reset_at, reset) });
                let style = Style {
                    width: Some(Length::Fraction(1.0)),
                    ..column(0.0)
                };
                unsafe { self.block(style, None, &children) }
            }
            Node::Plugin(tile) => unsafe { self.plugin(tile) },
            // Drawn over the page by `page` and `modal`, never in it.
            Node::Restart { .. } => None,
            Node::Modal(_) => None,
            Node::Tiles(tiles) => {
                // One size for all, as Vencord's: a third of the row each, one height (the row
                // stretches them to the tallest), the label in the middle.
                let style = Style {
                    width: Some(Length::Fraction(TILE_WIDTH)),
                    min_width: Some(Length::Px(0.0)),
                    min_height: Some(Length::Px(TILE_HEIGHT)),
                    padding: Some(Edges::xy(12.0, 8.0)),
                    background: Some(Hsla::rgb(GREY, 0.10)),
                    border: Some(Border {
                        width: 1.0,
                        color: Hsla::rgb(GREY, 0.16),
                    }),
                    radius: Some(RADIUS),
                    text_size: Some(14.0),
                    align: Some(Align::Center),
                    justify: Some(Justify::Center),
                    ..column(0.0)
                };
                let mut children = Vec::with_capacity(tiles.len());
                for tile in tiles {
                    children.extend(unsafe { self.button(&tile.label, style, &tile.press) });
                }
                let tiles_row = Style {
                    align: Some(Align::Stretch),
                    ..row(8.0)
                };
                unsafe { self.block(tiles_row, None, &children) }
            }
            Node::Banner {
                title,
                body,
                buttons,
            } => unsafe { self.banner(title, body, buttons) },
            Node::Dropdown {
                label,
                open,
                toggle,
                options,
            } => unsafe { self.dropdown(label, *open, toggle, options) },
            Node::Chips(chips) => {
                let mut children = Vec::with_capacity(chips.len());
                for chip in chips {
                    children.extend(unsafe { self.text(chip, pill_style()) });
                }
                unsafe { self.block(row(6.0), None, &children) }
            }
            Node::People(people) => {
                let mut children = Vec::with_capacity(people.len());
                for name in people {
                    children.extend(unsafe { self.person(name) });
                }
                unsafe { self.block(row(10.0), None, &children) }
            }
            Node::Label { text, reset } => {
                // The label, and a small "↺" right after its text.
                let mut children = Vec::new();
                let label = Style {
                    min_width: Some(Length::Px(0.0)),
                    ..Style::default()
                };
                children.extend(unsafe { self.text(text, label) });
                if let Some(press) = reset {
                    children.extend(unsafe { self.button("\u{21ba}", pill_style(), press) });
                }
                let style = Style {
                    wrap: false,
                    align: Some(Align::Center),
                    ..row(6.0)
                };
                unsafe { self.block(style, None, &children) }
            }
            Node::Buttons(buttons) => {
                let mut children = Vec::with_capacity(buttons.len());
                for Button { label, tone, press } in buttons {
                    let text = Child::Text(intern(label)?);
                    children
                        .extend(unsafe { self.block(button_style(*tone), Some(press), &[text]) });
                }
                unsafe { self.block(row(8.0), None, &children) }
            }
            Node::Swatches(colours) => {
                let mut children = Vec::with_capacity(colours.len());
                for c in colours {
                    let style = Style {
                        width: Some(Length::Px(20.0)),
                        height: Some(Length::Px(20.0)),
                        background: Some(Hsla {
                            h: c.h,
                            s: c.s,
                            l: c.l,
                            a: c.a,
                        }),
                        border: Some(Border {
                            width: 1.0,
                            color: Hsla::rgb(GREY, 0.5),
                        }),
                        radius: Some(4.0),
                        ..Style::default()
                    };
                    children.extend(unsafe { self.block(style, None, &[]) });
                }
                unsafe { self.block(row(6.0), None, &children) }
            }
            Node::Card {
                tone,
                press,
                children,
            } => {
                let children = unsafe { self.nodes(children) };
                unsafe { self.block(card_style(*tone), press.as_ref(), &children) }
            }
            Node::Columns(cards) => {
                // Two cells of exactly half the row each, whatever they hold: `min_width: 0`
                // keeps a long name or description from widening its cell, and the space between
                // them is padding inside the cells, not a gap added to 100 %. The row stretches
                // both cells to the higher one, and a card grows to its cell.
                let mut halves = Vec::with_capacity(cards.len());
                for (i, card) in cards.iter().enumerate() {
                    let inside = unsafe { self.cell(card) }?;
                    let half = Style {
                        width: Some(Length::Fraction(0.5)),
                        min_width: Some(Length::Px(0.0)),
                        shrink: Some(0.0),
                        padding: Some(if i == 0 {
                            Edges {
                                right: CELL_GAP / 2.0,
                                ..Edges::all(0.0)
                            }
                        } else {
                            Edges {
                                left: CELL_GAP / 2.0,
                                ..Edges::all(0.0)
                            }
                        }),
                        ..column(0.0)
                    };
                    halves.extend(unsafe { self.block(half, None, &[inside]) });
                }
                let both = Style {
                    flex: Some(Direction::Row),
                    width: Some(Length::Fraction(1.0)),
                    ..Style::default()
                };
                unsafe { self.block(both, None, &halves) }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hooks::element::stand_in::{self as elements, Call};
    use crate::hooks::switch::stand_in as switches;
    use crate::ui::section::FieldId;

    fn field(id: FieldId, value: &str, shown: &str) -> Vec<Node> {
        vec![
            Node::Field {
                id,
                value: value.into(),
                shown: shown.into(),
            },
            Node::NoInput("only shown here".into()),
        ]
    }

    #[test]
    fn a_field_is_a_text_input_with_what_it_holds_and_a_note_only_without_one() {
        use crate::hooks::input::{self, Fields};
        let builders = elements::BUILDERS;
        let mem = input::stand_in::All;
        // Without input states: the text shown, and the note.
        let mut presses = Presses::default();
        elements::take();
        let mut draw = Draw {
            builders: &builders,
            switches: &switches::SWITCHES,
            presses: &mut presses,
            input: None,
            motion: Motion::default(),
        };
        // SAFETY: the stand-ins.
        unsafe { draw.page(&field(FieldId::Upstream, "http://x", "http://x")) };
        assert_eq!(texts(&elements::take()), ["http://x", "only shown here"]);
        // With them: the field, what it holds now above it, no note; what is typed is returned.
        let mut fields = Fields::default();
        let mut presses = Presses::default();
        input::stand_in::STATES_MADE.with(|s| s.borrow_mut().clear());
        let mut draw = Draw {
            builders: &builders,
            switches: &switches::SWITCHES,
            presses: &mut presses,
            input: Some(InputDraw {
                mem: &mem,
                at: input::Draw {
                    app: 0xA99,
                    window: 0x31,
                },
                fields: &mut fields,
                typed: Vec::new(),
            }),
            motion: Motion::default(),
        };
        elements::take();
        // SAFETY: the stand-ins.
        unsafe { draw.page(&field(FieldId::Upstream, "http://x", "http://x")) };
        assert_eq!(texts(&elements::take()), ["http://x"]);
        assert_eq!(input::stand_in::made().len(), 1, "one state for the field");
        input::stand_in::type_into(0, "http://y");
        // SAFETY: the stand-ins.
        unsafe { draw.page(&field(FieldId::Upstream, "http://x", "http://x")) };
        let said = draw.input.take().map(|i| i.typed);
        assert_eq!(
            said,
            Some(vec![(FieldId::Upstream, "http://y".to_string())]),
            "what the user typed is handed back with the field's id"
        );
    }

    fn texts(calls: &[Call]) -> Vec<String> {
        calls
            .iter()
            .filter_map(|c| match c {
                Call::Text { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    fn button(label: &str, press: Press) -> Button {
        Button {
            label: label.into(),
            tone: ButtonTone::Plain,
            press,
        }
    }

    #[test]
    fn plugin_cards_split_the_row_in_halves_and_the_modal_is_drawn_apart_from_the_page() {
        use crate::ui::section::{CardIcon, Modal, PluginTile};
        let tile = |name: &str, id: &str| {
            Node::Plugin(PluginTile {
                name: name.into(),
                on: false,
                enable: Press::Enable(id.into()),
                favorite: false,
                star: Press::Favorite(id.into()),
                icon: CardIcon::Settings,
                open: Press::Cog(id.into()),
                description: "Removes tracking".into(),
                alert: None,
            })
        };
        let nodes = vec![
            Node::Title("Plugins".into()),
            Node::Columns(vec![
                tile("ClearURLs", "clear_urls"),
                tile("AVeryLongPluginNameThatWouldWidenItsCell", "long"),
            ]),
            Node::Modal(Modal {
                title: "ClearURLs".into(),
                close: Press::Close,
                links: vec![button("Vencord", Press::Link("https://vencord.dev".into()))],
                children: vec![Node::Text("the whole description".into())],
            }),
        ];
        let builders = elements::BUILDERS;
        let mut presses = Presses::default();
        elements::take();
        elements::take_looks();
        switches::take();
        let mut draw = Draw {
            builders: &builders,
            switches: &switches::SWITCHES,
            presses: &mut presses,
            input: None,
            motion: Motion::default(),
        };
        // SAFETY: the builders and switches are the stand-ins.
        let page = unsafe { draw.page(&nodes) };
        assert!(page.is_some());
        let page_texts = texts(&elements::take());
        assert_eq!(
            page_texts,
            [
                "Plugins",
                "⚙",
                "☆",
                "Removes tracking",
                "⚙",
                "☆",
                "Removes tracking"
            ]
        );
        let rows = switches::take();
        assert_eq!((rows.len(), rows[0].label.as_str()), (2, "ClearURLs"));
        let looks = elements::take_looks();
        let fraction = |v: f32| looks.iter().filter(|l| l.layout.width == (2, v)).count();
        assert_eq!(
            fraction(0.5),
            2,
            "both cells are half the row, whatever their names"
        );
        // No card has a fixed height any more: a long description makes its row higher.
        assert!(
            !looks
                .iter()
                .any(|l| l.layout.height.1 == PLUGIN_CARD_HEIGHT && l.layout.height.0 != u32::MAX),
            "a card with a fixed height cuts its text off"
        );
        // SAFETY: as above.
        let modal = unsafe { draw.modal(&nodes, Some(900.0)) };
        assert!(modal.is_some());
        assert_eq!(
            texts(&elements::take()),
            ["ClearURLs", "✕", "Vencord", "the whole description"]
        );
        let close = presses.key(&Press::Close);
        assert_eq!(presses.get(close), Some(&Press::Close));
        // A page without a modal at its end has none to draw.
        let mut draw = Draw {
            builders: &builders,
            switches: &switches::SWITCHES,
            presses: &mut presses,
            input: None,
            motion: Motion::default(),
        };
        // SAFETY: as above.
        assert!(unsafe { draw.modal(&nodes[..2], None) }.is_none());
    }

    #[test]
    fn an_open_dropdown_on_a_page_stays_in_the_flow_so_the_page_scrolls_to_every_option() {
        let options = ["No override", "Not Eligible", "Control", "Variant 1"];
        let dropdown = Node::Dropdown {
            label: "No override".into(),
            open: true,
            toggle: Press::Window {
                plugin: "experiments".into(),
                action: "variant".into(),
            },
            options: options
                .iter()
                .map(|o| button(o, Press::Filter(crate::ui::plugins_page::Filter::On)))
                .collect(),
        };
        // As the Experiments page: a dropdown that is a node of the page itself.
        let nodes = vec![Node::Title("Experiments".into()), dropdown];
        let builders = elements::BUILDERS;
        let mut presses = Presses::default();
        elements::take();
        elements::take_looks();
        let mut draw = Draw {
            builders: &builders,
            switches: &switches::SWITCHES,
            presses: &mut presses,
            input: None,
            motion: Motion::default(),
        };
        // SAFETY: the stand-ins.
        assert!(unsafe { draw.page(&nodes) }.is_some());
        let drawn = texts(&elements::take());
        let out_of_flow = elements::take_looks()
            .iter()
            .filter(|l| l.layout.position == crate::hooks::element::ABSOLUTE)
            .count();
        for o in options {
            assert!(drawn.iter().any(|t| t == o), "{o}: {drawn:?}");
        }
        assert_eq!(
            out_of_flow, 0,
            "an absolute list is clipped by the scrolling page"
        );
    }

    #[test]
    fn the_modals_panel_fits_the_window() {
        assert_eq!(modal_max_height(Some(900.0)), 900.0 - MODAL_MARGIN);
        assert_eq!(modal_max_height(Some(300.0)), MODAL_LEAST);
        assert_eq!(modal_max_height(None), MODAL_HEIGHT);
        // The area that closes on a click reaches past the tallest panel, in any window.
        for viewport in [None, Some(300.0), Some(900.0)] {
            assert!(shade_min_height(viewport) > modal_max_height(viewport));
        }
    }

    #[test]
    fn a_filter_near_the_bottom_opens_up_when_it_fits() {
        assert!(opens_above(500.0, Some(720.0)));
        assert!(opens_above(500.0, None));
        assert!(!opens_above(500.0, Some(1080.0)));
        assert!(!opens_above(180.0, None));
    }

    #[test]
    fn plugin_filters_float_above_the_cards_without_taking_row_height() {
        for (toggle, above) in [(Press::FilterMenu, false), (Press::TagMenu, true)] {
            let nodes = vec![
                Node::Columns(vec![Node::Dropdown {
                    label: "Show All".into(),
                    open: true,
                    toggle,
                    options: vec![button(
                        "Show Enabled",
                        Press::Filter(crate::ui::plugins_page::Filter::On),
                    )],
                }]),
                Node::Text("a card".into()),
            ];
            let builders = elements::BUILDERS;
            let mut presses = Presses {
                filter_above: above,
                ..Presses::default()
            };
            elements::take_looks();
            elements::take();
            let mut draw = Draw {
                builders: &builders,
                switches: &switches::SWITCHES,
                presses: &mut presses,
                input: None,
                motion: Motion::default(),
            };
            // SAFETY: the stand-ins.
            unsafe { draw.page(&nodes) };
            let drawn = texts(&elements::take());
            let at = |text: &str| drawn.iter().position(|t| t == text).expect(text);
            assert!(at("a card") < at("Show Enabled"), "{drawn:?}");
            let looks = elements::take_looks();
            let mut panels = looks
                .iter()
                .filter(|l| l.layout.position == crate::hooks::element::ABSOLUTE);
            let panel = &panels.next().expect("floating list").layout;
            let inset = if above { panel.bottom } else { panel.top };
            assert_eq!(inset, (crate::hooks::element::PIXELS, 4.0));
            assert_eq!(panel.left, (crate::hooks::element::PIXELS, 0.0));
            assert_eq!(panel.right, panel.left);
            assert!(panels.next().is_none());
            assert!(
                looks
                    .iter()
                    .any(|l| l.layout.height == (crate::hooks::element::PIXELS, 0.0))
            );
        }
    }

    #[test]
    fn every_node_is_drawn_and_each_clickable_one_gets_its_own_key() {
        let nodes = vec![
            Node::Title("Title".into()),
            Node::Muted("muted".into()),
            Node::Field {
                id: crate::ui::section::FieldId::Search,
                value: "typed".into(),
                shown: String::new(),
            },
            Node::Columns(vec![Node::Card {
                tone: CardTone::Plain,
                press: None,
                children: vec![Node::Switch {
                    label: "ClearURLs".into(),
                    on: true,
                    press: Press::Enable("clear_urls".into()),
                }],
            }]),
            Node::Buttons(vec![
                button("Export", Press::Export),
                button("Import", Press::Import),
            ]),
            Node::Card {
                tone: CardTone::Active,
                press: Some(Press::Theme("light".into())),
                children: vec![
                    Node::Alert("alert".into()),
                    Node::Swatches(vec![crate::theme::Hsla {
                        h: 0.0,
                        s: 0.0,
                        l: 1.0,
                        a: 1.0,
                    }]),
                ],
            },
        ];
        let builders = elements::BUILDERS;
        let mut presses = Presses::default();
        elements::take();
        switches::take();
        let mut draw = Draw {
            builders: &builders,
            switches: &switches::SWITCHES,
            presses: &mut presses,
            input: None,
            motion: Motion::default(),
        };
        // SAFETY: the builders and switches are the stand-ins.
        let page = unsafe { draw.page(&nodes) };
        assert!(matches!(page, Some(Child::Ready(_))));
        let calls = elements::take();
        assert_eq!(
            texts(&calls),
            ["Title", "muted", "Export", "Import", "alert"],
            "the empty field draws nothing"
        );
        let rows = switches::take();
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].label.as_str(), rows[0].on), ("ClearURLs", true));
        let switch_key = presses.key(&Press::Enable("clear_urls".into()));
        assert_eq!(rows[0].id, format!("phoecord-s{switch_key}"));
        for press in [Press::Export, Press::Import, Press::Theme("light".into())] {
            let key = presses.key(&press);
            assert_eq!(presses.get(key), Some(&press));
        }
        assert_eq!(presses.get(4), None, "four clickable things, four keys");
    }
}
