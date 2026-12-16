//! `MenuItem::Submenu`, which plugin message actions copy for their submenus.

#[cfg(desktop_locators)]
use std::collections::{HashMap, HashSet};

#[cfg(desktop_locators)]
use crate::image::Image;

use crate::{
    Found,
    index::{Index, Op, Reg, Step, Value},
};
#[cfg(desktop_locators)]
use crate::{
    index::{
        Func,
        flow::{self, Regs, Val},
    },
    layout,
    locate::{arg_offset, clears, copies, regs_of, seeded_steps},
    one, only,
};

/// `MenuItem::Submenu`, from the constructor Discord's own submenus ("Create
/// Reminder", "Apps") go through.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct SubmenuLayout {
    pub tag: u64,
    /// The `Rc<dyn Fn() -> Vec<MenuItem>>` that builds the items on opening,
    /// its vtable in the next word.
    pub builder: usize,
    /// A word the constructor sets to `kind_value` past the builder.
    pub kind: usize,
    pub kind_value: u64,
    /// `MenuItemProps`, `props_size` bytes.
    pub props: usize,
    pub props_size: usize,
}

/// Instructions a constructor runs before its last store: its frame, the
/// label's conversion, the props copy and the variant's words.
const HEAD: usize = 40;

/// Every copy of `MenuItem::submenu(label, builder)` copies the props it built
/// to `out + props`, then stores the tag at `out`, the builder's `Rc` and
/// vtable, and the kind word. On x86-64:
///
/// ```text
/// lea rdi, [rbx + props]; ..; mov ecx, props_size; rep movsb
/// mov qword ptr [rbx], tag
/// mov [rbx + builder], rax
/// lea rax, [rip + vtable]; mov [rbx + builder + 8], rax
/// mov qword ptr [rbx + kind], kind_value
/// ```
///
/// arm64 copies through an outlined stub that loads the length before its
/// `b memcpy`. Every copy must agree, or [`pick`] settles it by "Add to Group".
pub fn submenu(ix: &Index<'_>) -> Found<SubmenuLayout> {
    let sp = ix.isa.sp();
    let len = ix.isa.arg(2).ok_or("ISA has no arg2 register")?;
    let found = ix
        .heads(HEAD, |head| shape(head, sp, |_| Some(0)).is_some())
        .iter()
        .filter_map(|func| {
            shape(&func.head(HEAD), sp, |target| {
                // The length goes to memcpy's third argument.
                ix.outlined(target, 4)?
                    .iter()
                    .find_map(|step| match step.op {
                        Op::Imm { reg, value } if reg == len => Some(value),
                        _ => None,
                    })
            })
            .map(|layout| (func.start, layout))
        })
        .collect::<Vec<_>>();
    let anchored = || {
        // The element id is packed after its i18n key ("DESKTOP_ADD_TO_FRIEND_GROUPadd-to-group").
        let calls = ix
            .literal(ANCHOR_ID)
            .iter()
            .flat_map(|func| func.calls())
            .collect::<std::collections::HashSet<_>>();
        found
            .iter()
            .filter(|(start, _)| calls.contains(start))
            .map(|&(_, layout)| layout)
            .collect()
    };
    pick(found.iter().map(|&(_, layout)| layout).collect(), anchored)
}

/// `MenuItem::Submenu` next to `MenuItem::Action` in one record of the menus'
/// `Vec<MenuItem>` (0x210 bytes on 2.0.101321): what the loader needs to turn
/// a plain entry it copied into a row that opens a submenu of its own
/// (`hooks::context_menu`, PinDMs' "Pin DMs ›"). Both variants carry the same
/// `MenuItemProps`, at their own offset.
///
/// 2.0.101321: an Action is tag 2 at `+0`, its click handler at `+0x10`
/// (`+0x8` the handler's kind), its props at `+0x20`; a Submenu is tag 1 at
/// `+0` (0 is the other builder kind), the builder's `Rc<dyn Fn() ->
/// Vec<MenuItem>>` at `+0x8`, its vtable at `+0x10`, `2` at `+0x18` (no
/// click of the row itself: the record's drop glue skips `+0x18..0x30` then)
/// and its props at `+0x30`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SubmenuItem {
    /// The record's size.
    pub size: usize,
    /// `MenuItem::Action`'s tag and props.
    pub action_tag: u64,
    pub action_props: usize,
    /// `MenuItem::Submenu`, from its constructor ([`submenu`]).
    pub submenu: SubmenuLayout,
}

/// [`SubmenuItem`] from the message menu's Action layout and the Submenu
/// constructor; refused when the two do not fit one record.
pub fn submenu_item(
    size: usize,
    action_tag: u64,
    action_props: usize,
    props_size: usize,
    submenu: SubmenuLayout,
) -> Found<SubmenuItem> {
    let fits = |at: usize, len: usize| at.checked_add(len).is_some_and(|end| end <= size);
    let s = submenu;
    if s.props_size != props_size {
        return Err(format!(
            "the Submenu's props are {:#x} bytes, the Action's {props_size:#x}",
            s.props_size
        ));
    }
    if !fits(s.props, s.props_size) || !fits(action_props, props_size) {
        return Err(format!(
            "the props ({:#x} / {action_props:#x}, {props_size:#x} bytes) do not fit a {size:#x}-byte record",
            s.props
        ));
    }
    // The tag, the builder and its vtable, the kind word: all before the props, apart.
    let words_ok =
        s.builder >= 8 && s.builder + 16 <= s.kind && s.kind + 8 <= s.props && s.tag != action_tag;
    if !words_ok {
        return Err(format!(
            "the Submenu's words do not fit before its props: {s:x?} (Action tag {action_tag})"
        ));
    }
    Ok(SubmenuItem {
        size,
        action_tag,
        action_props,
        submenu: s,
    })
}

/// The element id of the item whose constructor stands for `MenuItem::Submenu`:
/// "Add to Group" in a DM's menu, the one traced live on Stable 2.0.101321
/// (0x142e70dfd, ledger 2026-12-11).
const ANCHOR_ID: &[u8] = b"add-to-group";

/// One layout out of every constructor's. When they disagree, the ones
/// `anchored` returns (called next to [`ANCHOR_ID`]) decide.
///
/// Canary 2.0.101441 has two submenu variants of one payload: tag 1, the one
/// "Add to Group" builds on Stable and Canary alike, and tag 0, which "Move to
/// Category" and the composer's "Suggestions" build there (on Stable "Move to
/// Category" is an Action, tag 2). Their constructors are the same code but for
/// the tag, and both builders' call slots fill an out `Vec`.
fn pick(
    mut layouts: Vec<SubmenuLayout>,
    anchored: impl FnOnce() -> Vec<SubmenuLayout>,
) -> Found<SubmenuLayout> {
    layouts.sort_unstable();
    layouts.dedup();
    match layouts.as_slice() {
        [layout] => Ok(*layout),
        [] => Err("no MenuItem::submenu constructor".to_owned()),
        all => {
            let mut anchored = anchored();
            anchored.sort_unstable();
            anchored.dedup();
            match anchored.as_slice() {
                [layout] => Ok(*layout),
                _ => Err(format!(
                    "MenuItem::submenu constructors disagree: {all:x?}, and {} of them are called next to add-to-group",
                    anchored.len()
                )),
            }
        }
    }
}

/// What a store wrote, with constants loaded into a register first (arm64
/// stores them from one) followed through.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Word {
    Imm(u64),
    Addr,
    Other,
}

struct Stored {
    /// Its place in the head.
    step: usize,
    base: Reg,
    offset: isize,
    word: Word,
}

/// `(step, base, offset)`: a field's address.
type Field = (usize, Reg, isize);

const fn imm(op: Op) -> Option<u64> {
    match op {
        Op::Imm { value, .. } => Some(value),
        _ => None,
    }
}

/// The head's 8-byte stores and field addresses.
fn trace(head: &[Step]) -> (Vec<Stored>, Vec<Field>) {
    let mut regs = [Word::Other; 32];
    let mut fields: Vec<Field> = Vec::new();
    let mut stores = Vec::new();
    for (index, step) in head.iter().enumerate() {
        let word = |value: Value| match value {
            Value::Imm(imm) => Word::Imm(imm),
            Value::Reg(reg) => regs.get(usize::from(reg)).copied().unwrap_or(Word::Other),
        };
        match step.op {
            Op::Store {
                value,
                base,
                offset,
                size: 8,
            } => {
                stores.push(Stored {
                    step: index,
                    base,
                    offset,
                    word: word(value),
                });
            }
            Op::StorePair {
                values,
                base,
                offset,
                size: 8,
            } => {
                for (at, reg) in [offset, offset + 8].into_iter().zip(values) {
                    stores.push(Stored {
                        step: index,
                        base,
                        offset: at,
                        word: word(Value::Reg(reg)),
                    });
                }
            }
            _ => {}
        }
        for (reg, slot) in regs.iter_mut().enumerate() {
            if step.writes & (1 << reg) != 0 {
                *slot = Word::Other;
            }
        }
        match step.op {
            Op::Imm { reg, value } => {
                if let Some(slot) = regs.get_mut(usize::from(reg)) {
                    *slot = Word::Imm(value);
                }
            }
            Op::Addr { reg, .. } => {
                if let Some(slot) = regs.get_mut(usize::from(reg)) {
                    *slot = Word::Addr;
                }
            }
            Op::Offset { base, offset, .. } => fields.push((index, base, offset)),
            _ => {}
        }
    }
    (stores, fields)
}

/// `copied` reads the length an outlined copy stub at its address loads.
fn shape(head: &[Step], sp: Reg, copied: impl Fn(usize) -> Option<u64>) -> Option<SubmenuLayout> {
    let (stores, fields) = trace(head);
    let small = |word| matches!(word, Word::Imm(imm) if imm < 0x10);
    let at = |base, offset| {
        stores
            .iter()
            .find(|store| store.base == base && store.offset == offset)
            .map(|store| store.word)
    };
    let tag = stores
        .iter()
        .find(|store| store.offset == 0 && store.base != sp && small(store.word))?;
    let base = tag.base;
    let builder = stores.iter().find(|store| {
        store.base == base
            && store.offset > 0
            && store.word == Word::Other
            && at(base, store.offset + 8) == Some(Word::Addr)
    })?;
    let kind = stores.iter().find(|store| {
        store.base == base && store.offset > builder.offset + 8 && small(store.word)
    })?;
    // The props are copied in before the variant's words go on.
    let &(field, _, props) = fields.iter().find(|&&(step, field_base, offset)| {
        step < tag.step && field_base == base && offset > kind.offset
    })?;
    let size = head
        .get(field + 1..tag.step)?
        .iter()
        .find_map(|step| match step.op {
            Op::Call(target) | Op::Jump(target) => Some(copied(target)),
            op => imm(op).map(Some),
        })?;
    let word = |word| match word {
        Word::Imm(imm) => Some(imm),
        Word::Addr | Word::Other => None,
    };
    Some(SubmenuLayout {
        tag: word(tag.word)?,
        builder: usize::try_from(builder.offset).ok()?,
        kind: usize::try_from(kind.offset).ok()?,
        kind_value: word(kind.word)?,
        props: usize::try_from(props).ok()?,
        props_size: usize::try_from(size?).ok()?,
    })
}

/// `MenuItem` and its `Action` variant.
#[cfg(desktop_locators)]
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct MenuLayout {
    pub size: usize,
    /// `MenuItemProps` inside `MenuItem::Action`.
    pub props: usize,
    pub props_size: usize,
    pub action_tag: u64,
    /// The click handler `Rc<dyn Fn>`, and the word before it Discord zeroes.
    pub on_click: usize,
    pub on_click_tag: usize,
}

/// What `phoenix.ui.addMessageAction` needs from `MessageContextMenu`: the
/// builder, where its input holds the message and its ids, and the
/// `MenuItem` constructors its items are made with.
#[cfg(desktop_locators)]
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct MessageMenu {
    /// Takes the input by value and returns `Vec<MenuItem>` through its
    /// return slot.
    pub build_fn: usize,
    /// The input field holding `&Message`.
    pub message: usize,
    pub message_id_offset: usize,
    pub channel_id_offset: usize,
    /// `Message::channel_id`, which the builder's permission check reads.
    /// `None` on Canary 2.0.101441, which builds the clone on the stack,
    /// copies it into an allocation and reads the id by value; nothing reads
    /// this field past the locator.
    pub message_channel_offset: Option<usize>,
    /// `props_new(out, &SharedString, ..)`.
    pub props_new: usize,
    /// `with_id(out, item, ptr, len)`.
    pub with_id: usize,
    /// `with_icon(out, item, icon)`.
    pub with_icon: usize,
    /// `with_color(out, item, color)`, which Discord calls with 2 (danger) on
    /// destructive actions.
    pub with_color: Option<usize>,
    /// `Vec<MenuItem>::push(vec, item)`; where [`MessageMenu::push_grows`], the builder inlines
    /// the push and this is the `RawVec<MenuItem>::grow_one(vec)` it calls when the Vec is full.
    pub vec_push: usize,
    /// Whether the builders inline `Vec<MenuItem>::push` (Canary 2.0.101441, Stable 2.0.101652):
    /// `vec_push` only grows a full Vec, the builder copies the record and counts it itself, and
    /// the menu hook has no append helper to detour.
    #[serde(default)]
    pub push_grows: bool,
    /// `MenuItem::Separator`'s tag, from a push of an item that is only a tag.
    pub separator_tag: Option<u64>,
    pub layout: MenuLayout,
}

/// The most common value occurring at least `least` times.
#[cfg(desktop_locators)]
fn most_common(values: impl IntoIterator<Item = usize>, least: usize) -> Option<usize> {
    let mut counts = HashMap::<usize, usize>::new();
    for value in values {
        *counts.entry(value).or_default() += 1;
    }
    counts
        .into_iter()
        .filter(|&(_, count)| count >= least)
        .max_by_key(|&(value, count)| (count, std::cmp::Reverse(value)))
        .map(|(value, _)| value)
}

/// What a register or a store's value holds as a constant, the zero register
/// included.
#[cfg(desktop_locators)]
fn constant(ix: &Index<'_>, regs: &Regs, value: Value) -> Option<u64> {
    match value {
        Value::Imm(imm) => Some(imm),
        Value::Reg(reg) if Some(reg) == ix.isa.zero() => Some(0),
        Value::Reg(reg) => match regs[usize::from(reg)] {
            Val::Imm(imm) => Some(imm),
            _ => None,
        },
    }
}

/// Each 8-byte word a step stores, as `(base, offset, value)`.
#[cfg(desktop_locators)]
fn stored_words(ix: &Index<'_>, step: &Step) -> Vec<(Reg, isize, Value)> {
    match step.op {
        Op::Store {
            value,
            base,
            offset,
            size: 8,
        } => vec![(base, offset, value)],
        Op::StorePair {
            values: [first, second],
            base,
            offset,
            size: 8,
        } => {
            vec![
                (base, offset, Value::Reg(first)),
                (base, offset + 8, Value::Reg(second)),
            ]
        }
        _ => clears(ix, step)
            .filter(|&(.., size)| size == 8)
            .map_or_else(Vec::new, |(base, offset, _)| {
                vec![(base, offset, Value::Imm(0))]
            }),
    }
}

/// A `MenuItem::Action` constructor's core, `(props_new, layout)` with the
/// layout's size left 0.
///
/// It builds the props into a stack slot (`props_new`), copies them to `out +
/// props`, zeroes the word before the click handler, stores the handler's
/// `Rc` and vtable, and writes the variant's tag at `out`:
///
/// ```text
/// lea rdi, [out + props]; lea rsi, [props]; mov ecx, props_size; rep movsb
/// and qword ptr [out + on_click - 8], 0
/// mov [out + on_click], rc; lea rax, [vtable]; mov [out + on_click + 8], rax
/// mov qword ptr [out], tag
/// ```
///
/// arm64 copies through `memcpy`, stores the handler with `stp rc, vtable`
/// and the tag with `stp tag, xzr`, which zeroes the same word.
#[cfg(desktop_locators)]
fn action_core(ix: &Index<'_>, core: &Func<'_>) -> Option<(usize, MenuLayout)> {
    let slot = ix.isa.slot()?;
    let steps = seeded_steps(ix, core.flat_steps(), &[(slot, 0)]);
    let regs = regs_of(ix, &steps);
    let props_new = steps.iter().enumerate().find_map(|(at, step)| {
        match (step.op, regs[at][usize::from(slot)]) {
            (Op::Call(callee), value @ Val::Stack(_)) if arg_offset(value).is_none() => {
                Some(callee)
            }
            _ => None,
        }
    })?;
    let (props, props_size) = copies(ix, &steps, &regs).into_iter().find_map(|copy| {
        let props = arg_offset(copy.dest).filter(|&props| props > 0)?;
        Some((usize::try_from(props).ok()?, copy.len))
    })?;
    let mut words = Vec::new();
    for (at, step) in steps.iter().enumerate() {
        for (base, offset, value) in stored_words(ix, step) {
            if let Some(into) = arg_offset(regs[at][usize::from(base)]) {
                words.push((at, into + offset, value));
            }
        }
    }
    let word = |field: isize| words.iter().find(|&&(_, at, _)| at == field);
    let &(tag_at, _, tag) = word(0)?;
    let action_tag = constant(ix, &regs[tag_at], tag).filter(|&tag| tag < 0x10)?;
    let on_click = words.iter().find_map(|&(_, field, value)| {
        let Value::Reg(_) = value else {
            return None;
        };
        let &(vtable_at, _, vtable) = word(field + 8)?;
        let Value::Reg(vtable) = vtable else {
            return None;
        };
        let &(zero_at, _, zero) = word(field - 8)?;
        let handler = field >= 0x10
            && matches!(regs[vtable_at][usize::from(vtable)], Val::Addr(_))
            && constant(ix, &regs[zero_at], zero) == Some(0);
        handler.then_some(field)
    })?;
    let on_click = usize::try_from(on_click).ok()?;
    (on_click + 16 <= props).then_some((
        props_new,
        MenuLayout {
            size: 0,
            props,
            props_size,
            action_tag,
            on_click,
            on_click_tag: on_click - 8,
        },
    ))
}

/// The tag of the payload-less `MenuItem` other menus push: the only word
/// stored into the item's stack slot right before the call. Every such push
/// must agree.
#[cfg(desktop_locators)]
fn separator_tag(ix: &Index<'_>, vec_push: &Func<'_>, layout: &MenuLayout) -> Option<u64> {
    const BEFORE: usize = 12;
    let item = ix.isa.arg(1)?;
    let mut tags = Vec::new();
    for caller in vec_push.flat_callers() {
        let steps = caller.flat_steps();
        for (at, step) in steps.iter().enumerate() {
            if step.op != Op::Call(vec_push.start) {
                continue;
            }
            let window = &steps[at.saturating_sub(BEFORE)..=at];
            let regs = regs_of(ix, window);
            let Some(Val::Stack(slot)) = regs.last().map(|regs| regs[usize::from(item)]) else {
                continue;
            };
            let size = isize::try_from(layout.size).unwrap_or(isize::MAX);
            let stores = window
                .iter()
                .enumerate()
                .filter_map(|(index, step)| {
                    let (base, offset, size_of, value) = match step.op {
                        Op::Store {
                            value,
                            base,
                            offset,
                            size,
                        } => (base, offset, size, value),
                        Op::StorePair {
                            values: [first, _],
                            base,
                            offset,
                            size,
                        } => (base, offset, size * 2, Value::Reg(first)),
                        _ => return None,
                    };
                    let Val::Stack(from) = regs[index][usize::from(base)] else {
                        return None;
                    };
                    let field = from + offset - slot;
                    (0..size)
                        .contains(&field)
                        .then_some((index, field, size_of, value))
                })
                .collect::<Vec<_>>();
            if let [(index, 0, 8, value)] = stores[..]
                && let Some(tag) = constant(ix, &regs[index], value)
                && tag < 0x10
                && tag != layout.action_tag
            {
                tags.push(tag);
            }
        }
    }
    tags.sort_unstable();
    tags.dedup();
    match tags[..] {
        [tag] => Some(tag),
        _ => None,
    }
}

/// [`MessageMenu`], from the one builder that loads the bare
/// `MessageContextMenu` name.
///
/// - The builder clones the message out of its input (`&input.message` into the
///   first argument, then a call), and reads the input's channel and message
///   ids as adjacent words.
/// - A permission check the clone is passed to looks the channel up by
///   `&message.channel_id` in its second argument (100825 moved it a call
///   deeper and well past the name).
/// - Its items are built `label -> MenuItem::new::<F> -> with_id(ptr, len) ->
///   [with_icon(icon)] -> [with_color(2)] -> push`, and each
///   `MenuItem::new::<F>` reaches an `Action` core a few small calls down.
#[cfg(desktop_locators)]
pub fn message_context_menu(ix: &Index<'_>) -> Found<MessageMenu> {
    let sites = ix
        .text(b"MessageContextMenu")
        .into_iter()
        .flat_map(|hit| ix.loads_of(hit..hit + 1))
        .map(|(site, _)| site)
        .collect::<Vec<_>>();
    let mut builders = sites
        .iter()
        .filter_map(|&site| ix.function(site))
        .map(|func| func.start)
        .collect::<Vec<_>>();
    builders.sort_unstable();
    builders.dedup();
    // 2.0.3 also loads the name from enum name tables, whose functions decode
    // no menu, so the builder is the one candidate that decodes.
    let menus = builders
        .iter()
        .filter_map(|&build| menu_from(ix, ix.func(build).ok()?).ok())
        .collect::<Vec<_>>();
    match <[MessageMenu; 1]>::try_from(menus) {
        Ok([menu]) => Ok(menu),
        Err(menus) if menus.is_empty() => {
            // The builder is the biggest loader, so its error is the one to tell.
            let biggest = builders
                .iter()
                .filter_map(|&build| ix.func(build).ok())
                .max_by_key(Func::size)
                .ok_or("MessageContextMenu builder not found")?;
            menu_from(ix, biggest)
        }
        Err(menus) => Err(format!(
            "{} MessageContextMenu builders decode",
            menus.len()
        )),
    }
}

#[cfg(desktop_locators)]
#[expect(clippy::too_many_lines, reason = "one pass per located part")]
fn menu_from(ix: &Index<'_>, build: Func<'_>) -> Found<MessageMenu> {
    const HEAD: usize = 64;
    const SMALL: usize = 0x400;
    const DEPTH: usize = 3;
    let input = ix.isa.slot_arg(0).ok_or("ISA has no input register")?;
    let first = ix.isa.arg(0).ok_or("ISA has no argument registers")?;
    let second = ix.isa.arg(1).ok_or("ISA has no second argument register")?;
    let (Some(value), Some(len)) = (ix.isa.slot_arg(1), ix.isa.slot_arg(2)) else {
        return Err("ISA has no setter argument registers".to_owned());
    };
    let steps = build.flat_steps();

    let head = &steps[..steps.len().min(HEAD)];
    let mut message = None;
    let mut cloned = None;
    let mut loaded = Vec::new();
    let mut index = 0;
    flow::follow(ix.isa, head, input, |step, holds| {
        let at = index;
        index += 1;
        let fields = 0x20..0x400;
        match step.op {
            Op::Offset { reg, base, offset }
                if reg == first && holds(base) && fields.contains(&offset) && message.is_none() =>
            {
                cloned = head[at + 1..]
                    .iter()
                    .take(3)
                    .position(flow::calls)
                    .map(|call| at + 1 + call);
                message = cloned.map(|_| offset);
            }
            // Canary 2.0.101441 loads `input.message` and passes it to the
            // clone as the second argument, the first being its output.
            Op::Load {
                reg,
                base,
                offset,
                size: 8,
            } if reg == second
                && holds(base)
                && fields.contains(&offset)
                && message.is_none()
                && head[at + 1..]
                    .iter()
                    .take(3)
                    .any(|step| matches!(step.op, Op::Offset { reg, .. } if reg == first)) =>
            {
                cloned = head[at + 1..]
                    .iter()
                    .take(3)
                    .position(flow::calls)
                    .map(|call| at + 1 + call);
                message = cloned.map(|_| offset);
            }
            Op::Load {
                base,
                offset,
                size: 8,
                ..
            } if holds(base) && fields.contains(&offset) => loaded.push(offset),
            Op::LoadPair {
                base,
                offset,
                size: 8,
                ..
            } if holds(base) && fields.contains(&offset) => loaded.extend([offset, offset + 8]),
            _ => {}
        }
    });
    let message = message.ok_or("MessageContextMenu message field not found")?;
    let channel_id_offset = loaded
        .iter()
        .find_map(|&offset| {
            loaded
                .iter()
                .find(|&&other| other.abs_diff(offset) == 8)
                .map(|&other| other.min(offset))
        })
        .ok_or("MessageContextMenu id loads not found")?;

    let cloned = cloned.ok_or("MessageContextMenu message clone not found")?;
    let message_channel_offset = message_channel_offset(ix, &steps[cloned + 1..]);

    let regs = regs_of(ix, &steps);
    let calls = call_steps(&steps);
    let id_calls = calls.iter().filter_map(|&(at, callee)| {
        let named = matches!(regs[at][usize::from(value)], Val::Addr(_))
            && matches!(regs[at][usize::from(len)], Val::Imm(1..64));
        named.then_some(callee)
    });
    let with_id = most_common(id_calls, 3).ok_or("MenuItem::with_id not found")?;
    // `with_icon` keeps the icon as a `u16` first thing; Canary 2.0.101441
    // picks the slot by the item's tag first, 12 steps in.
    let stores_icon = |callee: usize| {
        ix.func(callee).is_ok_and(|func| {
            func.flat_steps().iter().take(16).any(|step| {
                matches!(step.op, Op::Store {
               value: Value::Reg(stored),
               size: 2,
               ..
            } if stored == value)
            })
        })
    };
    let icon_calls = calls.iter().filter_map(|&(at, callee)| {
        matches!(regs[at][usize::from(value)], Val::Imm(_)).then_some(callee)
    });
    let mut icon_targets = icon_calls.collect::<Vec<_>>();
    icon_targets.retain(|&callee| stores_icon(callee));
    let with_icon = most_common(icon_targets, 2).ok_or("MenuItem::with_icon not found")?;
    let after_icon = calls
        .windows(2)
        .filter_map(|pair| (pair[0].1 == with_icon).then_some(pair[1].1));
    let vec_push = most_common(after_icon, 3).ok_or("Vec<MenuItem>::push not found")?;
    let push = ix.func(vec_push)?;
    // Where the builder inlines the push (Canary 2.0.101441, Stable 2.0.101652), `vec_push` is
    // the `RawVec<MenuItem>::grow_one` it calls when the Vec is full, and the record size is the
    // length it copies right after; the loader then appends by growing through that function and
    // copying itself, from a hook on the finished Vec (`push_grows`).
    let inlined = inlined_push(ix, &steps, vec_push);
    let size = match inlined {
        Some(size) => grow_one_size(&push)
            .filter(|&grown| grown == size)
            .ok_or_else(|| {
                format!(
                    "Vec<MenuItem>::push is inlined into the builder (it copies {size:#x} \
                     bytes), but {vec_push:#x} does not grow a Vec of records that size"
                )
            })
            .and_then(|size| usize::try_from(size).map_err(|e| e.to_string()))?,
        None => {
            let push_steps = push.flat_steps();
            copies(ix, &push_steps, &regs_of(ix, &push_steps))
                .first()
                .map(|copy| copy.len)
                .ok_or("Vec<MenuItem>::push copy not found")?
        }
    };

    let with_color = with_color(
        ix,
        &build,
        &calls,
        &regs,
        [with_icon, with_id, vec_push],
        value,
    );

    let mut decoded = Vec::new();
    let mut seen = HashSet::new();
    let mut frontier = calls.iter().map(|&(_, callee)| callee).collect::<Vec<_>>();
    for _ in 0..DEPTH {
        let mut next = Vec::new();
        for callee in frontier {
            let Some(func) = ix
                .func(callee)
                .ok()
                .filter(|func| func.size() <= SMALL && seen.insert(func.start))
            else {
                continue;
            };
            match action_core(ix, &func) {
                Some(core) => decoded.push(core),
                None => next.extend(func.calls()),
            }
        }
        frontier = next;
    }
    // A constructor of another shape may decode too, so most must agree.
    let key = |(props_new, core): &(usize, MenuLayout)| {
        (
            *props_new,
            core.props,
            core.props_size,
            core.action_tag,
            core.on_click,
        )
    };
    let mut votes = HashMap::<_, usize>::new();
    for found in &decoded {
        *votes.entry(key(found)).or_default() += 1;
    }
    let winner = votes
        .iter()
        .max_by_key(|&(_, &count)| count)
        .filter(|&(_, &count)| count >= 2 && 2 * count > decoded.len())
        .map(|(&winner, _)| winner)
        .ok_or_else(|| {
            format!(
                "{} MenuItem::new cores decode, no majority agrees",
                decoded.len()
            )
        })?;
    let &(props_new, core) = decoded
        .iter()
        .find(|found| key(found) == winner)
        .ok_or("no MenuItem::new core won")?;
    let layout = MenuLayout { size, ..core };
    let overflows = layout
        .props
        .checked_add(layout.props_size)
        .is_none_or(|end| end > layout.size);
    if overflows || layout.size > layout::SCRATCH_CAP {
        return Err(format!("MenuItem layout doesn't fit: {layout:x?}"));
    }
    Ok(MessageMenu {
        build_fn: build.start,
        message: usize::try_from(message).map_err(|err| err.to_string())?,
        message_id_offset: usize::try_from(channel_id_offset + 8).map_err(|err| err.to_string())?,
        channel_id_offset: usize::try_from(channel_id_offset).map_err(|err| err.to_string())?,
        message_channel_offset: message_channel_offset
            .and_then(|offset| usize::try_from(offset).ok()),
        props_new,
        with_id,
        with_icon,
        with_color,
        vec_push,
        push_grows: inlined.is_some(),
        separator_tag: separator_tag(ix, &push, &layout),
        layout,
    })
}

/// The element size `RawVec<T>::grow_one(vec)` at `grow` grows by: the small function passes it
/// to the generic grow as a constant (`mov qword ptr [rsp + 0x20], size` on 2.0.101652, the fifth
/// argument, after the capacity, 1 and the alignment).
#[cfg(desktop_locators)]
fn grow_one_size(grow: &Func<'_>) -> Option<u64> {
    const SMALL: usize = 0x80;
    const ITEM: std::ops::Range<u64> = 0x40..0x1000;
    if grow.size() > SMALL {
        return None;
    }
    let sizes = grow
        .steps()
        .iter()
        .filter_map(|step| match step.op {
            Op::Store {
                value: Value::Imm(size),
                size: 8,
                ..
            }
            | Op::Imm { value: size, .. }
                if ITEM.contains(&size) =>
            {
                Some(size)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    match sizes[..] {
        [size] => Some(size),
        _ => None,
    }
}

/// The item size the builder copies right after calling `grow`, where it
/// inlines `Vec<MenuItem>::push` (Canary 2.0.101441, Stable 2.0.101652): the
/// length register is set to the record size right after the call, whether
/// a block-copy helper (Windows, macOS) then does the copy or the compiler
/// inlined the whole 536-byte copy as straight-line stores with no call at
/// all (Linux Stable 2.0.101652, issue #873) — the length set-up is the only
/// part every build agrees on, so that is all this anchors on.
#[cfg(desktop_locators)]
fn inlined_push(ix: &Index<'_>, steps: &[Step], grow: usize) -> Option<u64> {
    const REACH: usize = 8;
    const ITEM: std::ops::Range<u64> = 0x40..0x1000;
    let len = ix.isa.arg(2)?;
    let sizes = steps
        .iter()
        .enumerate()
        .filter(|(_, step)| step.op == Op::Call(grow))
        .filter_map(|(at, _)| {
            steps[at + 1..]
                .iter()
                .take(REACH)
                .find_map(|next| match next.op {
                    Op::Imm { reg, value } if reg == len && ITEM.contains(&value) => Some(value),
                    _ => None,
                })
        })
        .collect::<Vec<_>>();
    // Every push site must agree, and there must be a few.
    let (&first, rest) = sizes.split_first()?;
    (sizes.len() >= 3 && rest.iter().all(|&size| size == first)).then_some(first)
}

/// `MenuItem::with_color`, the small setter called with 2 (danger) within
/// two calls after `with_icon`, and with nothing else. Up to 2.0.2 the builder
/// calls it right before the push; 2.0.100825 builds the message's own
/// actions (Delete Message among them) in a helper the builder calls, and
/// runs another setter between the two there.
#[cfg(desktop_locators)]
fn with_color(
    ix: &Index<'_>,
    build: &Func<'_>,
    calls: &[(usize, usize)],
    regs: &[Regs],
    [with_icon, with_id, vec_push]: [usize; 3],
    value: Reg,
) -> Option<usize> {
    // The 2.0.2 setter is 33 bytes, a wrapper around the store.
    const SETTER: usize = 0x80;
    const AFTER: usize = 2;
    let mut setters = HashMap::<usize, bool>::new();
    let mut scan = |calls: &[(usize, usize)], regs: &[Regs]| {
        for (index, &(_, callee)) in calls.iter().enumerate() {
            if callee != with_icon {
                continue;
            }
            for &(at, setter) in calls.iter().skip(index + 1).take(AFTER) {
                if [with_icon, with_id, vec_push].contains(&setter) {
                    break;
                }
                if !ix.func(setter).is_ok_and(|func| func.size() <= SETTER) {
                    continue;
                }
                let danger = regs[at][usize::from(value)] == Val::Imm(2);
                *setters.entry(setter).or_insert(true) &= danger;
            }
        }
    };
    scan(calls, regs);
    let mut helpers = calls
        .iter()
        .map(|&(_, callee)| callee)
        .filter(|&callee| callee != build.start)
        .collect::<Vec<_>>();
    helpers.sort_unstable();
    helpers.dedup();
    for helper in helpers {
        let Ok(func) = ix.func(helper) else {
            continue;
        };
        if !func.calls().contains(&with_icon) {
            continue;
        }
        let steps = func.flat_steps();
        let regs = regs_of(ix, &steps);
        scan(&call_steps(&steps), &regs);
    }
    match setters
        .into_iter()
        .filter_map(|(setter, danger)| danger.then_some(setter))
        .collect::<Vec<_>>()[..]
    {
        [only] => Some(only),
        _ => None,
    }
}

/// Each call in `steps` with its step index.
#[cfg(desktop_locators)]
fn call_steps(steps: &[Step]) -> Vec<(usize, usize)> {
    steps
        .iter()
        .enumerate()
        .filter_map(|(at, step)| match step.op {
            Op::Call(callee) => Some((at, callee)),
            _ => None,
        })
        .collect()
}

/// `&message.channel_id`'s offset in the message the builder cloned, which
/// `after` starts out holding in the return register: from the first call
/// passed the clone that, within a call or two, takes the field's address
/// into its second argument right at its head and calls with it, as the
/// permission check's channel lookup does.
#[cfg(desktop_locators)]
fn message_channel_offset(ix: &Index<'_>, after: &[Step]) -> Option<isize> {
    let mut passed = Vec::new();
    flow::follow(ix.isa, after, ix.isa.ret(), |step, holds| {
        if let Op::Call(callee) = step.op {
            passed.extend(holding_args(ix, holds).into_iter().map(|arg| (callee, arg)));
        }
    });
    passed
        .into_iter()
        .find_map(|(callee, arg)| channel_lookup(ix, callee, arg, 2))
}

/// The argument registers `holds` says carry the value.
#[cfg(desktop_locators)]
fn holding_args(ix: &Index<'_>, holds: &dyn Fn(Reg) -> bool) -> Vec<Reg> {
    (0..4)
        .filter_map(|index| ix.isa.arg(index))
        .filter(|&arg| holds(arg))
        .collect()
}

/// The field offset `func`'s head takes from the message in `entry` into its
/// second argument, looking `depth - 1` calls deeper through the calls it
/// passes the message on to.
#[cfg(desktop_locators)]
fn channel_lookup(ix: &Index<'_>, func: usize, entry: Reg, depth: usize) -> Option<isize> {
    const CHECK: usize = 32;
    let second = ix.isa.arg(1)?;
    let mut head = ix.func(func).ok()?.flat_steps();
    head.truncate(CHECK);
    // The address goes straight into the lookup, not into a compare.
    let passed_on = |at: usize| {
        head[at + 1..]
            .iter()
            .take(3)
            .take_while(|step| step.writes & 1 << second == 0 || flow::calls(step))
            .any(flow::calls)
    };
    let mut found = None;
    let mut deeper = Vec::new();
    let mut index = 0;
    flow::follow(ix.isa, &head, entry, |step, holds| {
        let at = index;
        index += 1;
        match step.op {
            Op::Offset { reg, base, offset }
                if found.is_none()
                    && reg == second
                    && base != ix.isa.sp()
                    && holds(base)
                    && (0x100..=0x300).contains(&offset)
                    && passed_on(at) =>
            {
                found = Some(offset);
            }
            Op::Call(callee) => {
                deeper.extend(holding_args(ix, holds).into_iter().map(|arg| (callee, arg)));
            }
            _ => {}
        }
    });
    found.or_else(|| {
        (depth > 1)
            .then(|| {
                deeper
                    .into_iter()
                    .find_map(|(callee, arg)| channel_lookup(ix, callee, arg, depth - 1))
            })
            .flatten()
    })
}

/// The menus Discord builds for one thing, a person or a channel, and the
/// step that turns a builder's items into the menu it draws.
#[cfg(desktop_locators)]
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct TargetMenus {
    /// Takes the person's id in the first argument after the return slot, by
    /// value.
    pub user: usize,
    /// The same, with a channel's id.
    pub channel: usize,
    /// The same, with a server's id.
    pub guild: usize,
    /// `fn(out, &Vec<MenuItem>)` for the user, channel and server menu in that
    /// order. Unlike the message menu, which hands its `Vec<MenuItem>` back to
    /// its caller, these convert it themselves, so a row has to be in the vec
    /// before the step runs. Windows compiles one step for all three and Linux
    /// one per menu, so the addresses repeat with the build.
    pub rows: [usize; 3],
}

/// The one builder that loads every one of `ids`, the ids Discord gives its
/// own rows through `with_id`. Those are the client's own analytics names, so
/// they outlive a menu being renamed.
#[cfg(desktop_locators)]
fn builder_of(ix: &Index<'_>, what: &str, ids: &[&[u8]]) -> Found<usize> {
    let loaders = |needle: &[u8]| {
        let mut found = ix
            .text(needle)
            .into_iter()
            .flat_map(|hit| ix.loads_of(hit..hit + 1))
            .filter_map(|(site, _)| ix.function(site))
            .flat_map(|func| key_getter_callers(ix, &func).unwrap_or_else(|| vec![func.start]))
            .collect::<Vec<_>>();
        found.sort_unstable();
        found.dedup();
        found
    };
    let (first, rest) = ids.split_first().ok_or("no ids to look for")?;
    let mut found = loaders(first);
    for needle in rest {
        let also = loaders(needle);
        found.retain(|start| also.contains(start));
    }
    if found.is_empty() {
        found = builder_through_helpers(ix, &ids.iter().map(|id| loaders(id)).collect::<Vec<_>>());
    }
    one(&format!("the {what} menu builder"), &found)
}

/// The largest function taken for a translation key getter.
#[cfg(desktop_locators)]
const KEY_GETTER: usize = 0x40;

/// macOS arm64 builds each translation key in a getter of its own (`adrp`/`add` of the key and
/// its name, its hash in `x2`, `ret`), where x86-64 builds load the key inline in the builder:
/// such a getter's callers are what loads the key. `None` for any other function.
#[cfg(desktop_locators)]
fn key_getter_callers(ix: &Index<'_>, func: &crate::index::Func<'_>) -> Option<Vec<usize>> {
    if !matches!(ix.isa, crate::index::Isa::Aarch64)
        || func.size() > KEY_GETTER
        || !func.calls().is_empty()
    {
        return None;
    }
    let callers = func
        .callers()
        .iter()
        .map(|caller| caller.start)
        .collect::<Vec<_>>();
    (!callers.is_empty()).then_some(callers)
}

/// 100825 builds part of the channel menu's rows in a helper the builder
/// calls, so the builder is a function that loads each id itself or through
/// one of its direct callees. `loaders` holds each id's loaders.
#[cfg(desktop_locators)]
fn builder_through_helpers(ix: &Index<'_>, loaders: &[Vec<usize>]) -> Vec<usize> {
    let mut candidates = loaders
        .iter()
        .flatten()
        .filter_map(|&start| ix.func(start).ok())
        .flat_map(|func| {
            let callers = func
                .callers()
                .iter()
                .map(|caller| caller.start)
                .collect::<Vec<_>>();
            std::iter::once(func.start).chain(callers)
        })
        .collect::<Vec<_>>();
    candidates.sort_unstable();
    candidates.dedup();
    candidates.retain(|&start| {
        let Ok(func) = ix.func(start) else {
            return false;
        };
        let mut reach = func.calls();
        reach.push(start);
        loaders
            .iter()
            .all(|id| id.iter().any(|loader| reach.contains(loader)))
    });
    // The favorites menu embeds the channel menu, so it reaches every id too:
    // the builder is the candidate no other candidate is built around.
    let outer = candidates
        .iter()
        .copied()
        .filter(|&start| {
            ix.func(start).is_ok_and(|func| {
                func.calls()
                    .iter()
                    .any(|callee| *callee != start && candidates.contains(callee))
            })
        })
        .collect::<Vec<_>>();
    candidates.retain(|start| !outer.contains(start));
    candidates
}

/// Steps looked at before a builder starts on its items.
#[cfg(desktop_locators)]
const MENU_HEAD: usize = 64;

/// A menu built for one id, which comes in by value: nothing loads from that
/// argument, which is what tells a snowflake from a pointer.
#[cfg(desktop_locators)]
fn target_menu(ix: &Index<'_>, what: &str, ids: &[&[u8]]) -> Found<usize> {
    let id = ix
        .isa
        .slot_arg(0)
        .ok_or("ISA has no first argument register")?;
    let build = builder_of(ix, what, ids)?;
    crate::locate::hookable(ix, build)?;
    let func = ix.func(build)?;
    if crate::locate::stack_arity(ix, &func).is_some_and(|args| args > 8) {
        return Err(format!("the {what} menu takes more than eight arguments"));
    }
    let steps = func.flat_steps();
    let head = &steps[..steps.len().min(MENU_HEAD)];
    let mut by_value = true;
    flow::follow(ix.isa, head, id, |step, holds| match step.op {
        Op::Load { base, .. } | Op::LoadPair { base, .. } if holds(base) => by_value = false,
        _ => {}
    });
    if by_value {
        Ok(build)
    } else {
        Err(format!("the {what} menu takes a pointer, not an id"))
    }
}

/// The step `build` ends on, reading the `Vec<MenuItem>` it filled: its
/// length at `+0x10`, over the pointer and capacity, and walking items
/// `item_size` apart.
///
/// Windows compiles one step for all three menus. Linux compiles one per menu
/// and reaches two of them through a thunk, so a builder calling no step
/// itself is looked one call deeper, and no deeper than that, where a step
/// stops belonging to this menu alone.
#[cfg(desktop_locators)]
fn menu_rows(ix: &Index<'_>, build: usize, item_size: usize) -> Found<usize> {
    let vec = ix
        .isa
        .slot_arg(0)
        .ok_or("ISA has no first argument register")?;
    let walks = |callee: usize| {
        crate::locate::hookable(ix, callee).is_ok()
            && ix.func(callee).is_ok_and(|func| {
                if crate::locate::stack_arity(ix, &func).is_some_and(|args| args > 8) {
                    return false;
                }
                let head = func.head(MENU_HEAD);
                let reads_len = head.iter().any(|step| {
                    matches!(
                       step.op,
                       Op::Load {
                          base,
                          offset: 0x10,
                          size: 8,
                          ..
                       } if base == vec
                    )
                });
                // The stride reaches the decoder as the `lea` onto the next item, or
                // as the size an allocation is asked for, never as the `imul`.
                let strides = head.iter().any(|step| match step.op {
                    Op::Offset { offset, .. } => {
                        usize::try_from(offset).is_ok_and(|at| at == item_size)
                    }
                    Op::Imm { value, .. } => {
                        usize::try_from(value).is_ok_and(|size| size == item_size)
                    }
                    _ => false,
                });
                reads_len && strides
            })
    };
    let mut calls = ix.func(build)?.calls();
    calls.sort_unstable();
    calls.dedup();
    let direct = calls
        .iter()
        .copied()
        .filter(|&callee| walks(callee))
        .collect::<Vec<usize>>();
    if !direct.is_empty() {
        return only(direct, "the menu rows step");
    }
    let mut behind = Vec::new();
    for callee in calls {
        let Ok(func) = ix.func(callee) else {
            continue;
        };
        behind.extend(func.calls().into_iter().filter(|&step| walks(step)));
    }
    only(behind, "the menu rows step")
}

/// The menus on a person, a channel and a server.
///
/// One builder covers every place a person is right clicked (the member list,
/// a message's author, a voice channel, a DM) and names itself per place, so
/// the row ids are what it is found by. The server's rows are all shared with
/// a second menu drawing the same set elsewhere, which `MOVE_TO_MENU` is what
/// tells apart. `item_size` is the `MenuItem` stride from the message menu's
/// layout, which tells each menu's rows step from the other slice walks its
/// builder calls.
#[cfg(desktop_locators)]
/// The menu builder for a person: it takes the person's id by value in its first argument after
/// the return slot (`rdx` on x86-64 Windows). One builder covers every place a person is right
/// clicked (the member list, a message's author, a voice channel, a DM) and names itself per
/// place, so those row ids are what it is found by.
#[cfg(desktop_locators)]
pub fn user_menu_builder(ix: &Index<'_>) -> Found<usize> {
    target_menu(ix, "user", &[b"GuildUserContextMenu", b"DMUserContextMenu"])
}

#[cfg(desktop_locators)]
pub fn target_menus(ix: &Index<'_>, item_size: usize) -> Found<TargetMenus> {
    let [user, channel, guild] = menu_builders(ix)?;
    Ok(TargetMenus {
        user,
        channel,
        guild,
        rows: [
            menu_rows(ix, user, item_size)?,
            menu_rows(ix, channel, item_size)?,
            menu_rows(ix, guild, item_size)?,
        ],
    })
}

/// The user, channel and server menu builders, without [`TargetMenus::rows`].
#[cfg(desktop_locators)]
pub fn menu_builders(ix: &Index<'_>) -> Found<[usize; 3]> {
    let user = target_menu(ix, "user", &[b"GuildUserContextMenu", b"DMUserContextMenu"])?;
    let channel = target_menu(
        ix,
        "channel",
        &[
            b"COLLAPSE_ALL_CATEGORIES",
            b"EDIT_CHANNEL",
            b"COPY_ID_CHANNEL",
        ],
    )?;
    let guild = target_menu(
        ix,
        "server",
        &[
            b"GUILD_SERVER_LOCKDOWN_CONTEXT_MENU_LOCK",
            b"MOVE_TO_MENU",
            b"REPORT_SERVER_NO_NAME",
        ],
    )?;
    Ok([user, channel, guild])
}

/// Mana's icon names in id order: a `MenuItem`'s icon is the index of its
/// name in this list.
///
/// The icon table pairs each name with `icons/<Name>.svg`, and the ids are
/// the names sorted, which Discord's own menu icons (`Copy` 0x99, `Id` 0x15b,
/// `Link` 0x177, `Trash` 0x280 on 2026-11 builds) confirm. Linux builds share
/// 46 of the paths with other strings outside the table's run, so every path
/// in the image counts.
#[cfg(desktop_locators)]
pub fn icon_names(image: &Image<'_>) -> Found<Vec<String>> {
    /// The longest name read.
    const NAME: usize = 128;
    let mut names = image
        .find_bytes_iter(b"icons/")
        .filter_map(|at| {
            let rest = image.read(at + 6, NAME)?;
            let end = rest.iter().position(|byte| !byte.is_ascii_alphanumeric())?;
            // `Name.secondary.svg` is a second layer of `Name`, with no id.
            (end > 0 && rest[end..].starts_with(b".svg"))
                .then(|| String::from_utf8_lossy(&rest[..end]).into_owned())
        })
        .collect::<Vec<_>>();
    names.sort_unstable();
    names.dedup();
    let has = |name: &str| {
        names
            .binary_search_by(|probe| probe.as_str().cmp(name))
            .is_ok()
    };
    if names.len() < 100 || !["Copy", "Id", "Link", "Trash"].into_iter().all(has) {
        return Err(format!("icon table holds {} names", names.len()));
    }
    Ok(names)
}

/// Where a `MenuItem::Action` record keeps its icon, and the icon names its
/// ids index ([`icon_names`]): what the loader writes into its menu entries so
/// each shows its own icon instead of the one of the native entry it copies.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MenuIcon {
    /// The icon's `u16` in a record ([`MenuLayout::props`] plus its offset in
    /// the props).
    pub field: usize,
    /// What `props_new` puts there: no icon.
    pub none: u16,
    /// Mana's icon names in id order ([`icon_names`]).
    pub names: Vec<String>,
}

impl MenuIcon {
    /// The id of the icon `name` (`Copy` for `icons/Copy.svg`), `None` for a name the client has
    /// no icon of.
    #[must_use]
    pub fn id(&self, name: &str) -> Option<u16> {
        let at = self
            .names
            .binary_search_by(|probe| probe.as_str().cmp(name))
            .ok()?;
        u16::try_from(at).ok().filter(|&id| id != self.none)
    }
}

/// Message menu entries (by element id) and their icons on 2.0.101321, which
/// tell whether the ids are the sorted names.
#[cfg(desktop_locators)]
const KNOWN_ICONS: &[(&str, &str)] = &[
    ("copy", "Copy"),
    ("copy-native-link", "Link"),
    ("search-google", "MagnifyingGlass"),
    ("save-voice-message-audio", "Download"),
    ("message-details", "CircleInformation"),
];

/// [`MenuIcon`] from the message menu's `with_icon` (x86-64):
///
/// - `with_icon(out, item, icon)` keeps the icon in a stack slot and hands
///   its address to a core that takes the item's props (null for another
///   variant) and stores the `u16` into them:
///   `movzx ecx, word ptr [rdi]; mov word ptr [rax + field], cx`. Exactly one
///   such store into a field of the props, in `with_icon` or a function it
///   calls (2.0.101321: `+0x1c8` of the props, `+0x1e8` of the record);
/// - `props_new` fills that field with ones (`or word ptr [rax + field], -1`):
///   the no-icon value;
/// - the ids are the sorted names of the icon table ([`check_icon_ids`]).
#[cfg(desktop_locators)]
pub fn menu_icon(ix: &Index<'_>, menu: &MessageMenu) -> Found<MenuIcon> {
    use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};
    if matches!(ix.isa, crate::index::Isa::Aarch64) {
        return menu_icon_arm64(ix, menu);
    }
    if !matches!(ix.isa, crate::index::Isa::X86_64 { .. }) {
        return Err("menu icons are x86-64 and arm64 only".to_owned());
    }
    let decode = |start: usize| -> Found<Vec<iced_x86::Instruction>> {
        let func = ix.func(start)?;
        let code = ix
            .image
            .read(func.start, func.size())
            .ok_or_else(|| format!("{start:#x} is not readable"))?;
        let mut decoder = Decoder::with_ip(64, code, func.start as u64, DecoderOptions::NONE);
        let mut out = Vec::new();
        while decoder.can_decode() {
            out.push(decoder.decode());
        }
        Ok(out)
    };
    let props_size = menu.layout.props_size as u64;
    let in_props = |insn: &iced_x86::Instruction| {
        insn.op0_kind() == OpKind::Memory
            && insn.memory_size().size() == 2
            && insn.memory_index() == Register::None
            && !matches!(insn.memory_base(), Register::RSP | Register::RBP)
            && (8..props_size).contains(&insn.memory_displacement64())
    };
    // 2.0.101652 picks the variant's props by the item's tag and stores the icon through an index
    // register, `mov word ptr [item + props + icon], reg` (props in `rax`, 0x20 for an Action):
    // that store, in `with_icon` itself, is the field.
    let mut fields = decode(menu.with_icon)?
        .into_iter()
        .filter(|insn| {
            insn.mnemonic() == Mnemonic::Mov
                && insn.op0_kind() == OpKind::Memory
                && insn.memory_size().size() == 2
                && insn.memory_index() != Register::None
                && insn.memory_index_scale() == 1
                && !matches!(insn.memory_base(), Register::RSP | Register::RBP)
                && (8..props_size).contains(&insn.memory_displacement64())
                && insn.op1_kind() == OpKind::Register
        })
        .map(|insn| insn.memory_displacement64())
        .collect::<Vec<_>>();
    let mut candidates = vec![menu.with_icon];
    candidates.extend(ix.func(menu.with_icon)?.calls());
    if !fields.is_empty() {
        candidates.clear();
    }
    for start in candidates {
        for insn in decode(start)? {
            if insn.mnemonic() == Mnemonic::Mov
                && in_props(&insn)
                && insn.op1_kind() == OpKind::Register
            {
                fields.push(insn.memory_displacement64());
            }
        }
    }
    fields.sort_unstable();
    fields.dedup();
    let [offset] = fields[..] else {
        return Err(format!(
            "MenuItem::with_icon stores {fields:x?} into the props"
        ));
    };
    // 2.0.101652 loads the ones into a register first (`mov r8w, 0xffff; mov [rax + 0x1d0], r8w`).
    let mut ones = std::collections::HashSet::new();
    let fills = decode(menu.props_new)?.into_iter().any(|insn| {
        let filled = in_props(&insn)
            && insn.memory_displacement64() == offset
            && matches!(insn.mnemonic(), Mnemonic::Or | Mnemonic::Mov)
            && if insn.op1_kind() == OpKind::Register {
                ones.contains(&insn.op1_register().full_register())
            } else {
                insn.immediate(1) as u16 == u16::MAX
            };
        if insn.mnemonic() == Mnemonic::Mov && insn.op0_kind() == OpKind::Register {
            let reg = insn.op0_register().full_register();
            if insn.op1_kind() != OpKind::Register
                && insn.op1_kind() != OpKind::Memory
                && insn.immediate(1) as u16 == u16::MAX
            {
                ones.insert(reg);
            } else {
                ones.remove(&reg);
            }
        }
        filled
    });
    if !fills {
        return Err(format!(
            "MenuItemProps::new does not fill the icon at {offset:#x} with ones"
        ));
    }
    let icon = MenuIcon {
        field: menu.layout.props + usize::try_from(offset).map_err(|err| err.to_string())?,
        none: u16::MAX,
        names: icon_names(ix.image)?,
    };
    if icon.field + 2 > menu.layout.size {
        return Err(format!("the icon at {:#x} is past the record", icon.field));
    }
    check_icon_ids(ix, menu, &icon)?;
    Ok(icon)
}

/// [`menu_icon`] on arm64 (macOS 2.0.101321), from the raw code: `with_icon` spills the icon
/// and calls a core that stores it into the props (`ldrh w8, [x21]; strh w8, [x0, #0x1c8]`), and
/// `props_new` fills that field with ones (`mov w10, #0xffff; strh w10, [x8, #0x1c8]`).
#[cfg(desktop_locators)]
fn menu_icon_arm64(ix: &Index<'_>, menu: &MessageMenu) -> Found<MenuIcon> {
    /// `strh wT, [xN, #imm12 * 2]`, `xN` not `sp` or `x29`: `(T, offset)`.
    fn strh(word: u32) -> Option<(u32, usize)> {
        let rn = (word >> 5) & 0x1f;
        (word & 0xffc0_0000 == 0x7900_0000 && rn != 31 && rn != 29)
            .then(|| (word & 0x1f, ((word >> 10) & 0xfff) as usize * 2))
    }
    let words = |start: usize| -> Found<Vec<(usize, u32)>> {
        let func = ix.func(start)?;
        let code = ix
            .image
            .read(func.start, func.size())
            .ok_or_else(|| format!("{start:#x} is not readable"))?;
        Ok(code
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .map(|(i, w)| (func.start + i * 4, u32::from_le_bytes(*w)))
            .collect())
    };
    let props_size = menu.layout.props_size;
    let in_props = |offset: usize| (8..props_size).contains(&offset);
    let mut candidates = vec![menu.with_icon];
    candidates.extend(ix.func(menu.with_icon)?.calls());
    let mut fields = Vec::new();
    for start in candidates {
        for (_, word) in words(start)? {
            if let Some((rt, offset)) = strh(word)
                && rt != 31
                && in_props(offset)
            {
                fields.push(offset);
            }
        }
    }
    fields.sort_unstable();
    fields.dedup();
    let [offset] = fields[..] else {
        return Err(format!(
            "MenuItem::with_icon stores {fields:x?} into the props"
        ));
    };
    // `movz wT, #0xffff` or `movn wT, #0`: the register holds ones.
    let ones = |word: u32, rt: u32| word == 0x529F_FFE0 | rt || word == 0x1280_0000 | rt;
    let code = words(menu.props_new)?;
    let fills = code.iter().enumerate().any(|(i, &(_, word))| {
        strh(word).is_some_and(|(rt, at)| {
            at == offset && code[..i].iter().any(|&(_, before)| ones(before, rt))
        })
    });
    if !fills {
        return Err(format!(
            "MenuItemProps::new does not fill the icon at {offset:#x} with ones"
        ));
    }
    let icon = MenuIcon {
        field: menu.layout.props + offset,
        none: u16::MAX,
        names: icon_names(ix.image)?,
    };
    if icon.field + 2 > menu.layout.size {
        return Err(format!("the icon at {:#x} is past the record", icon.field));
    }
    check_icon_ids(ix, menu, &icon)?;
    Ok(icon)
}

/// Every constant the message menu's builder hands `with_icon` names an icon,
/// and its entries of [`KNOWN_ICONS`] (by element id) get theirs: at least
/// one of them is there, and none has another icon.
#[cfg(desktop_locators)]
fn check_icon_ids(ix: &Index<'_>, menu: &MessageMenu, icon: &MenuIcon) -> Found<()> {
    let (Some(value), Some(len)) = (ix.isa.slot_arg(1), ix.isa.slot_arg(2)) else {
        return Err("ISA has no setter argument registers".to_owned());
    };
    let steps = ix.func(menu.build_fn)?.flat_steps();
    let regs = regs_of(ix, &steps);
    let calls = call_steps(&steps);
    let constant = |at: usize| match regs[at][usize::from(value)] {
        Val::Imm(id) => usize::try_from(id).ok(),
        _ => None,
    };
    let ids = calls
        .iter()
        .filter(|&&(_, callee)| callee == menu.with_icon)
        .filter_map(|&(at, _)| constant(at))
        .collect::<Vec<_>>();
    if ids.is_empty() {
        return Err("the message menu's builder hands with_icon no constant".to_owned());
    }
    if let Some(bad) = ids.iter().find(|&&id| id >= icon.names.len()) {
        return Err(format!(
            "with_icon is handed {bad:#x}, past the {} icon names",
            icon.names.len()
        ));
    }
    let mut agreed = 0;
    for (index, &(at, callee)) in calls.iter().enumerate() {
        let (Val::Addr(text), Val::Imm(length)) =
            (regs[at][usize::from(value)], regs[at][usize::from(len)])
        else {
            continue;
        };
        let Some(&(_, expected)) = (callee == menu.with_id)
            .then(|| usize::try_from(length).ok())
            .flatten()
            .and_then(|length| ix.image.read(text, length))
            .and_then(|id| KNOWN_ICONS.iter().find(|(known, _)| known.as_bytes() == id))
        else {
            continue;
        };
        let Some(id) = calls[index + 1..]
            .iter()
            .take(2)
            .find(|&&(_, next)| next == menu.with_icon)
            .and_then(|&(at, _)| constant(at))
        else {
            continue;
        };
        let name = icon.names.get(id).map(String::as_str);
        if name != Some(expected) {
            return Err(format!(
                "the message menu's icon {id:#x} is {name:?}, not {expected}"
            ));
        }
        agreed += 1;
    }
    if agreed == 0 {
        return Err("no message menu entry with a known icon to check the ids by".to_owned());
    }
    Ok(())
}

#[cfg(test)]
mod icon_tests {
    use super::MenuIcon;

    #[test]
    fn an_icon_id_is_its_names_index_and_unknown_names_have_none() {
        let icon = MenuIcon {
            field: 0x1e8,
            none: u16::MAX,
            names: ["Copy", "Download", "Link", "Trash"]
                .map(str::to_owned)
                .to_vec(),
        };
        assert_eq!(icon.id("Copy"), Some(0));
        assert_eq!(icon.id("Trash"), Some(3));
        assert_eq!(icon.id("trash"), None, "names are matched as they are");
        assert_eq!(icon.id("Speaker"), None);
        assert_eq!(icon.id(""), None);
    }
}

#[cfg(test)]
mod submenu_tests {
    use super::{SubmenuLayout, pick};

    const fn layout(tag: u64) -> SubmenuLayout {
        SubmenuLayout {
            tag,
            builder: 8,
            kind: 0x18,
            kind_value: 2,
            props: 0x30,
            props_size: 0x1e8,
        }
    }

    #[test]
    fn constructors_that_agree_give_their_layout_without_the_anchor() {
        let found = pick(vec![layout(1), layout(1)], || unreachable!());
        assert_eq!(found, Ok(layout(1)));
    }

    #[test]
    fn add_to_group_settles_two_variants_of_one_payload() {
        // Canary 2.0.101441: tag 0 ("Move to Category") and tag 1 ("Add to Group").
        let found = pick(vec![layout(0), layout(1), layout(0)], || vec![layout(1)]);
        assert_eq!(found, Ok(layout(1)));
    }

    #[test]
    fn no_constructor_or_no_single_anchor_is_a_miss() {
        assert!(pick(Vec::new(), Vec::new).is_err_and(|e| e.contains("no MenuItem::submenu")));
        let both = || vec![layout(0), layout(1)];
        assert!(pick(vec![layout(0), layout(1)], both).is_err_and(|e| e.contains("disagree")));
        assert!(pick(vec![layout(0), layout(1)], Vec::new).is_err_and(|e| e.contains("0 of them")));
    }
}
