//! Signature-table names of GPUI's elements as PhoeCord's own UI uses them (its pages' rows, marks
//! and text fields), found structurally (see [`super`]), and the `Interactivity` offsets the loader
//! writes into a `Div`.
//!
//! On 0.1.0.2498 each value equals the AOB table's. Where the client compiles one function into
//! several byte-identical copies (`Entity<FieldState>::read`, `cx.new(FieldState::new)`), the AOB
//! table took the copy one particular caller uses; the locator takes the copy called by a caller of
//! the same shape, so 2498 gets the very copy, and a newer build the copy its own such caller uses
//! (any copy behaves the same).

use std::collections::HashMap;

use crate::{
    Found,
    index::{Func, Index, Op, Reg, Step, Value, flow},
    locate::{self, fields::TextFields, gpui::Gpui, gpui_layout::GpuiLayout},
    one,
};

/// The panic message `Entity<FieldState>::read` names the type with.
const FIELD_STATE: &[u8] = b"mana_gpui::field_state::FieldState";
/// `StyleRefinement::default` writes this `Length` (auto) into each inset and size.
const NO_LENGTH: u64 = 0xffff_fffe;
/// A `SharedString`'s first byte when it holds an `Arc<str>`.
const ARC_STRING: u64 = 0x19;
/// The longest small function looked at (getters, wrappers).
const SMALL: usize = 0x100;

/// Every name of this area with its RVA (`rva` turns an address into one), or why it missed.
pub fn names(ix: &Index<'_>, rva: &dyn Fn(usize) -> usize) -> Vec<(String, Found<usize>)> {
    let mut found: Vec<(String, Found<usize>)> = Vec::new();
    let mut put = |name: &str, value: Found<usize>| found.push((name.to_owned(), value.map(rva)));

    let gpui = locate::gpui::gpui(ix);
    let layout = gpui
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|g| locate::gpui_layout::gpui_layouts(ix, g));
    put(
        "element_group",
        gpui.as_ref()
            .map_err(Clone::clone)
            .and_then(|g| interactivity_getter(ix, g)),
    );
    let default = layout
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|l| style_default(ix, l));
    put("element_style_default", default.clone());
    put("element_layout", default);
    put(
        "element_click",
        layout
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|l| click_take(ix, l)),
    );
    put(
        "element_id",
        gpui.as_ref()
            .map_err(Clone::clone)
            .and_then(|g| id_read(ix, g)),
    );

    let fields = locate::fields::text_fields(ix);
    let value = fields
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|f| input_value(ix, f));
    put("element_input_value", value.clone().map(|(value, _)| value));
    put(
        "element_input_read",
        value.and_then(|(value, reads)| input_read(ix, value, &reads)),
    );
    put(
        "element_input_new",
        fields
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|f| input_new(ix, f)),
    );
    put(
        "modifier_update",
        modifier_update(ix).map(|update| update.func),
    );
    let avatar = avatar_layout(ix);
    put(
        "avatar_render",
        avatar
            .as_ref()
            .map(|a| a.render_closure)
            .map_err(Clone::clone),
    );
    put(
        "avatar_render_2",
        avatar
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|a| a.twin.ok_or_else(|| "one avatar render closure".to_owned())),
    );
    put("status_dot_metrics", status_dot_metrics(ix));
    let bubble = status_bubble_closures(ix);
    for (at, name) in ["status_bubble_render", "status_bubble_render_2"]
        .into_iter()
        .enumerate()
    {
        put(
            name,
            bubble.as_ref().map_err(Clone::clone).and_then(|c| {
                c.get(at)
                    .copied()
                    .ok_or_else(|| format!("{} bubble render closures", c.len()))
            }),
        );
    }
    for (at, name) in ["avatar_render_3", "avatar_render_4"]
        .into_iter()
        .enumerate()
    {
        put(
            name,
            avatar.as_ref().map_err(Clone::clone).and_then(|a| {
                Some(a.plain[at])
                    .filter(|&f| f != 0)
                    .ok_or_else(|| "no plain-cell avatar closure".to_owned())
            }),
        );
    }
    let banners = banner_renders(ix);
    for (at, name) in BANNER_RENDERS.iter().enumerate() {
        put(
            name,
            banners.as_ref().map_err(Clone::clone).and_then(|b| {
                b.get(at)
                    .copied()
                    .ok_or_else(|| format!("{} banner render closures", b.len()))
            }),
        );
    }
    put(
        "profile_roles_render",
        locate::profile_roles::roles_section(ix),
    );
    // The chat input's button row (gift, GIF, stickers, emoji, apps), which the chat bar's
    // plugin buttons sit beside.
    put(
        "composer_buttons_render",
        locate::composer::composer_buttons(ix),
    );
    // The GIF picker, which GifProviderSwitcher's selector goes on (P.12).
    put(
        "gif_picker_render",
        locate::gif_picker::gif_picker(ix).map(|p| p.render),
    );
    // The server list's tooltip, which MemberCount's counts go under.
    put(
        "server_tooltip_render",
        locate::server_tooltip::tooltip(ix).map(|t| t.render),
    );
    let add = reaction_add(ix);
    put("reaction_add", add.clone());
    let steps = add.and_then(|add| reaction_steps(ix, add));
    put("reaction_command_step", steps.clone().map(|(step, _)| step));
    put("reaction_command_step_twin", steps.map(|(_, twin)| twin));
    put(
        "element_image",
        layout
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|l| image_new(ix, l)),
    );
    put(
        "element_image_source",
        layout
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|l| image_builders(ix, l))
            .map(|i| i.source),
    );
    found
}

/// The client's image element constructor and `ImageSource` from a `&str`
/// ([`image_builders`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageBuilders {
    /// `(out, source, id_ptr, id_len)`, naming the element with a `&'static str`.
    pub new: usize,
    /// `fn(ptr, len) -> source`.
    pub source: usize,
}

/// The constructors of the client's image element: small functions that call
/// `StyleRefinement::default` (into the frame, then copied to the element's start), which keep
/// their second argument, the source, past the style in the element. `(start, source offset,
/// whether the id is the `&'static str` its third and fourth arguments make)`.
///
/// Canary 2.0.101441 inlines two more calls before `StyleRefinement::default` and two after into
/// every such constructor (the same four callees, shared with unrelated element kinds too), which
/// grows them past the old size cap and, because a call clobbers the registers an argument was
/// read into, loses an argument this locator tracked only through register-to-register moves. Both
/// are generalized: the size cap is loosened to fit the growth, and [`holds_at`] follows each
/// argument through [`flow::follow`], which already knows a call clobbers its caller-saved copies
/// unless the value was first spilled to the stack and reloaded after.
fn image_news(ix: &Index<'_>, layout: &GpuiLayout) -> Found<Vec<(usize, isize, bool)>> {
    const LONGEST: usize = 0x200;
    let default = style_default(ix, layout)?;
    let style = isize::try_from(layout.style.bytes).map_err(|e| e.to_string())?;
    let (Some(out), Some(source), Some(id), Some(id_len)) =
        (ix.isa.arg(0), ix.isa.arg(1), ix.isa.arg(2), ix.isa.arg(3))
    else {
        return Err("no argument registers".to_owned());
    };
    let sp = ix.isa.sp();
    let frame: Reg = 5;
    let mut news = Vec::new();
    for site in ix.call_sites(default) {
        let Some(func) = ix.function(site).filter(|f| f.size() <= LONGEST) else {
            continue;
        };
        if !func.calls().contains(&default) {
            continue;
        }
        let steps = func.steps();
        let base_is_out = holds_at(ix, &steps, out, |step| match step.op {
            Op::Store { base, size: 8, .. } => Some(base),
            _ => None,
        });
        let value_is_source = holds_at(ix, &steps, source, |step| match step.op {
            Op::Store {
                value: Value::Reg(reg),
                size: 8,
                ..
            } => Some(reg),
            _ => None,
        });
        let value_is_id = holds_at(ix, &steps, id, |step| match step.op {
            Op::Store {
                value: Value::Reg(reg),
                base,
                size: 8,
                ..
            } if base == sp || base == frame => Some(reg),
            _ => None,
        });
        let value_is_id_len = holds_at(ix, &steps, id_len, |step| match step.op {
            Op::Store {
                value: Value::Reg(reg),
                base,
                size: 8,
                ..
            } if base == sp || base == frame => Some(reg),
            _ => None,
        });
        let mut kept = None;
        let mut named = [false; 2];
        for (at, step) in steps.iter().enumerate() {
            if let Op::Store {
                offset, size: 8, ..
            } = step.op
                && base_is_out[at]
                && value_is_source[at]
                && offset >= style
            {
                kept = Some(offset);
            }
            named[0] |= value_is_id[at];
            named[1] |= value_is_id_len[at];
        }
        if let Some(at) = kept {
            news.push((func.start, at, named == [true, true]));
        }
    }
    news.sort_unstable();
    news.dedup();
    Ok(news)
}

/// For each of `steps`, whether the register `select` names there (when it returns `Some`) still
/// carries what `entry` held when `steps` began: a copy of it, or a reload of a slot it was
/// spilled to, surviving a call that would otherwise clobber the register itself.
fn holds_at(
    ix: &Index<'_>,
    steps: &[Step],
    entry: Reg,
    select: impl Fn(&Step) -> Option<Reg>,
) -> Vec<bool> {
    let mut found = vec![false; steps.len()];
    let mut at = 0;
    flow::follow(ix.isa, steps, entry, |step, holds| {
        if let Some(reg) = select(step) {
            found[at] = holds(reg);
        }
        at += 1;
    });
    found
}

/// The image constructor that names its element with the `&'static str` it is given
/// (`element_image`); the others take other ids. Its call of `StyleRefinement::default` is at
/// `+0x4b` on 0.1.0.2498, 2.0.101321 and 2.0.101329 alike (the function is the same there,
/// instruction for instruction), as `hooks::found`'s `IMAGE_STYLE_CALL` expects.
pub fn image_new(ix: &Index<'_>, layout: &GpuiLayout) -> Found<usize> {
    let named = image_news(ix, layout)?
        .into_iter()
        .filter(|&(_, _, named)| named)
        .map(|(start, ..)| start)
        .collect::<Vec<_>>();
    one("image element constructor", &named)
}

/// [`ImageBuilders`]: the image constructor that names its element with the `&'static str` it is
/// given (`element_image`; the others take other ids), and the function whose result each
/// caller of that constructor hands it as the source (`element_image_source`).
pub fn image_builders(ix: &Index<'_>, layout: &GpuiLayout) -> Found<ImageBuilders> {
    const BEFORE: usize = 8;
    /// The source's tag for a URI string.
    const URI: u64 = 5;
    let new = image_new(ix, layout)?;
    let (Some(source), Some(first)) = (ix.isa.arg(1), ix.isa.arg(0)) else {
        return Err("no argument registers".to_owned());
    };
    let ret = ix.isa.ret();
    let len_to = ix.isa.arg(2).ok_or("no third argument register")?;
    let mut sources = Vec::new();
    {
        let ctor = new;
        for site in ix.call_sites(ctor) {
            let Some(caller) = ix.function(site) else {
                continue;
            };
            let steps = caller.steps();
            let Some(at) = steps.iter().position(|step| step.at == site) else {
                continue;
            };
            let window = &steps[at.saturating_sub(BEFORE)..at];
            let Some(call) = window
                .iter()
                .rposition(|step| matches!(step.op, Op::Call(_)))
            else {
                continue;
            };
            let Op::Call(made) = window[call].op else {
                continue;
            };
            let handed = window[call + 1..].iter().any(|step| {
                step.op
                    == Op::Move {
                        dst: source,
                        src: ret,
                    }
            });
            // The `&str` maker hands its pointer and length on, one register along, to the
            // string it builds in its frame before its first call: `(ptr, len)` becomes
            // `(out, ptr, len)`. Makers from a `String` or an `Arc` take one argument.
            let from_str = ix.func(made).is_ok_and(|func| {
                let steps = func.steps();
                let head = steps
                    .iter()
                    .take_while(|step| !matches!(step.op, Op::Call(_)))
                    .map(|step| step.op)
                    .collect::<Vec<_>>();
                // Then it tags the string as the source's URI (5) and converts it: two calls.
                let tags = steps.iter().any(|step| {
                    matches!(
                        step.op,
                        Op::Store {
                            value: Value::Imm(URI),
                            size: 8,
                            ..
                        }
                    )
                });
                func.size() <= SMALL
                    && func.start != ctor
                    && func.calls().len() == 2
                    && tags
                    && head.contains(&Op::Move {
                        dst: len_to,
                        src: source,
                    })
                    && head.contains(&Op::Move {
                        dst: source,
                        src: first,
                    })
            });
            if handed && from_str {
                sources.push(made);
            }
        }
    }
    sources.sort_unstable();
    sources.dedup();
    Ok(ImageBuilders {
        new,
        source: one("ImageSource from a &str", &sources)?,
    })
}

/// The per-event keyboard modifier writer ShowAllMessageButtons hooks
/// (`modifier_update(out, msg, l_param, state) -> out`) and where in `state` it keeps Shift.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ModifierUpdate {
    pub func: usize,
    #[serde(flatten)]
    pub state: ModifierState,
}

/// Where `modifier_update` keeps Shift: the argument that points to the window input state and
/// the Shift-held byte in it. 0.1.0.2498 takes `(out, msg, l_param, state)` (argument 3, Shift
/// at `+0x1901`); 2.0.101321 and 2.0.101329 take `(state, msg, l_param)` (argument 0, `+0x19e9`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ModifierState {
    pub shift: usize,
    pub state_arg: usize,
}

/// [`ModifierUpdate`]: the function that opens by asking `GetKeyState` for Control (`0x11`), Alt
/// (`0x12`), Shift (`0x10`) and the left Windows key (`0x5b`), in that order. The client compiles
/// it twice, byte for byte the same; the first is taken (the AOB table's on 2498), and the
/// copies must agree. Shift's byte is where the result of the Shift call is first stored
/// through the argument that points to the state.
pub fn modifier_update(ix: &Index<'_>) -> Found<ModifierUpdate> {
    const HEAD: usize = 32;
    const KEYS: [u64; 4] = [0x11, 0x12, 0x10, 0x5b];
    let key = ix.isa.arg(0).ok_or("no first argument register")?;
    let ret = ix.isa.ret();
    let asks = |steps: &[Step]| {
        steps
            .iter()
            .filter_map(|step| match step.op {
                Op::Imm { reg, value } if reg == key => Some(value),
                _ => None,
            })
            .take(KEYS.len())
            .collect::<Vec<_>>()
            == KEYS
    };
    let shift_of = |func: usize, state: Reg| -> Option<usize> {
        let steps = ix.func(func).ok()?.steps();
        let shift_ask = steps.iter().position(|step| {
            step.op
                == Op::Imm {
                    reg: key,
                    value: 0x10,
                }
        })?;
        // The result moves out of the return register right after the call.
        let held = steps[shift_ask + 1..]
            .iter()
            .take(4)
            .find_map(|step| match step.op {
                Op::Move { dst, src } if src == ret => Some(dst),
                _ => None,
            })?;
        let mut states = 1_u32 << state;
        for step in &steps {
            if let Op::Move { dst, src } = step.op
                && states & 1 << src != 0
            {
                states |= 1 << dst;
            }
            if let Op::Store {
                value: Value::Reg(reg),
                base,
                offset,
                size: 1,
            } = step.op
                && reg == held
                && states & 1 << base != 0
            {
                return usize::try_from(offset).ok();
            }
        }
        None
    };
    // Other functions ask for the same keys (a shortcut check); only the writer keeps Shift in
    // the state one of its arguments points to.
    // 2498 also writes the event it returns through its out pointer (Shift at `+6`): the state
    // is the far larger struct, so the highest offset wins.
    let writer = |func: usize| {
        (0..4)
            .filter_map(|state_arg| {
                let shift = shift_of(func, ix.isa.arg(state_arg)?)?;
                Some(ModifierUpdate {
                    func,
                    state: ModifierState { shift, state_arg },
                })
            })
            .max_by_key(|update| update.state.shift)
    };
    let mut found = ix
        .heads(HEAD, |head| asks(head))
        .iter()
        .filter_map(|func| writer(func.start))
        .collect::<Vec<_>>();
    found.sort_unstable_by_key(|update| update.func);
    let first = *found.first().ok_or("modifier_update matched 0 times")?;
    if found.iter().any(|update| update.state != first.state) {
        return Err(format!(
            "modifier_update copies disagree on Shift: {found:x?}"
        ));
    }
    Ok(first)
}

/// The `Interactivity` offsets the loader writes into a `Div` it builds, read from the client's
/// "does this element need a hitbox" check, which tests them all in a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InteractivityLayout {
    /// The byte that stops a hit from reaching what is under (0 unset): `0x4df` on 2498,
    /// `0x4e7` on 2.0.101321.
    pub blocks_hits: usize,
    /// The group name, an `Option<SharedString>` (`0xff` for `None`).
    pub group: usize,
    /// The group hover style's group name, the same.
    pub group_hover: usize,
}

/// [`InteractivityLayout`]: the function whose head compares, through its first argument, a byte
/// with 0, the next byte with `0xff`, two group names with `0xff` and the hover style box (at
/// `hover_slot`, from [`locate::gpui::hover_style`]) with 0.
pub fn interactivity_layout(ix: &Index<'_>) -> Found<InteractivityLayout> {
    const HEAD: usize = 24;
    let gpui = locate::gpui::gpui(ix)?;
    let layout = locate::gpui_layout::gpui_layouts(ix, &gpui)?;
    let hover = locate::gpui::hover_style(ix, &gpui, &layout)?.slot;
    let this = ix.isa.arg(0).ok_or("no first argument register")?;
    let hover = isize::try_from(hover).map_err(|e| e.to_string())?;
    let cmps = |head: &[Step]| {
        head.iter()
            .filter_map(|step| match step.op {
                Op::CmpMem {
                    base,
                    offset,
                    size,
                    value,
                } if base == this => Some((offset, size, value)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let found = ix
        .heads(HEAD, |head| {
            let cmps = cmps(head);
            matches!(cmps.first(), Some(&(_, 1, 0))) && cmps.contains(&(hover, 8, 0))
        })
        .iter()
        .filter_map(|func| {
            let cmps = cmps(&func.steps()[..]);
            let &(blocks, 1, 0) = cmps.first()? else {
                return None;
            };
            let names = cmps
                .iter()
                .filter(|&&(offset, size, value)| {
                    size == 1 && value == 0xff && offset != blocks + 1
                })
                .filter_map(|&(offset, ..)| usize::try_from(offset).ok())
                .collect::<Vec<_>>();
            let [group, group_hover] = names[..] else {
                return None;
            };
            Some(InteractivityLayout {
                blocks_hits: usize::try_from(blocks).ok()?,
                group,
                group_hover,
            })
        })
        .collect::<Vec<_>>();
    let mut found = found;
    found.sort_unstable_by_key(|l| (l.blocks_hits, l.group, l.group_hover));
    found.dedup();
    match found[..] {
        [only] => Ok(only),
        _ => Err(format!("interactivity layouts: {found:x?}")),
    }
}

/// `Div`'s interactivity getter (`element_group`): `Div::style_mut` without its last load. Both
/// check the element is not taken (and panic through the same call), then load the
/// interactivity box; `style_mut` loads the style out of it, the getter returns it.
fn interactivity_getter(ix: &Index<'_>, gpui: &Gpui) -> Found<usize> {
    let style_mut = ix.func(gpui.div_style_mut)?;
    let [panic] = style_mut.calls()[..] else {
        return Err("Div::style_mut makes more than one call".to_owned());
    };
    let ret = ix.isa.ret();
    let mut want = shape(&style_mut.steps());
    let steps = style_mut.steps();
    // The style's load out of the box: into the return register, through it on x86-64, through
    // the register the box was loaded into on arm64 (`ldr x8, [x0, #8]; ldr x0, [x8, #0x410]`),
    // where the getter loads the box into `x0` itself.
    let through = steps
        .iter()
        .position(|step| match step.op {
            Op::Load { reg, base, .. } if reg == ret => {
                base == ret || ix.isa == crate::index::Isa::Aarch64
            }
            _ => false,
        })
        .ok_or("Div::style_mut loads nothing out of the box")?;
    if let Op::Load { base: boxed, .. } = steps[through].op
        && boxed != ret
        && let Some(load) = want[..through]
            .iter_mut()
            .rev()
            .find(|op| matches!(op, Op::Load { reg, .. } if *reg == boxed))
        && let Op::Load { reg, .. } = load
    {
        *reg = ret;
    }
    want.remove(through);
    // Up to the panic's call: on arm64 the code after it (a cold block `LC_FUNCTION_STARTS` gives
    // no start of its own) runs into the function's bounds.
    let upto_panic = |mut ops: Vec<Op>| {
        if let Some(call) = ops.iter().position(|op| matches!(op, Op::Call(_))) {
            ops.truncate(call + 1);
        }
        ops
    };
    let want = upto_panic(want);
    let mut getters = ix
        .call_sites(panic)
        .into_iter()
        .filter_map(|site| ix.function(site))
        .filter(|func| func.start != style_mut.start && func.size() <= SMALL)
        .filter(|func| upto_panic(shape(&func.steps())) == want)
        .map(|func| func.start)
        .collect::<Vec<_>>();
    getters.sort_unstable();
    getters.dedup();
    one("Div interactivity getter", &getters)
}

/// `steps`' operations with the targets of branches, jumps and calls left out.
fn shape(steps: &[Step]) -> Vec<Op> {
    steps
        .iter()
        .map(|step| match step.op {
            Op::Branch(_) => Op::Branch(0),
            Op::Jump(_) => Op::Jump(0),
            Op::Call(_) => Op::Call(0),
            Op::Addr { reg, .. } => Op::Addr { reg, target: 0 },
            op => op,
        })
        .collect()
}

/// `StyleRefinement::default(out)`: the function whose opening stores auto ([`NO_LENGTH`]) into
/// each inset and size of the style its first argument points to.
fn style_default(ix: &Index<'_>, layout: &GpuiLayout) -> Found<usize> {
    if ix.isa == crate::index::Isa::Aarch64 {
        return style_default_arm64(ix, layout);
    }
    const HEAD: usize = 24;
    let out = ix.isa.arg(0).ok_or("no first argument register")?;
    let want = layout
        .style
        .inset
        .iter()
        .chain(&layout.style.size)
        .filter_map(|&at| isize::try_from(at).ok())
        .collect::<Vec<_>>();
    let defaults = ix
        .heads(HEAD, |head| {
            let autos = head
                .iter()
                .filter_map(|step| match step.op {
                    Op::Store {
                        value: Value::Imm(NO_LENGTH),
                        base,
                        offset,
                        size: 4,
                    } if base == out => Some(offset),
                    _ => None,
                })
                .collect::<Vec<_>>();
            want.iter().all(|at| autos.contains(at))
        })
        .iter()
        .map(|func| func.start)
        .collect::<Vec<_>>();
    one("StyleRefinement::default", &defaults)
}

/// [`style_default`] on arm64: the style comes back through `x8`, and auto is a register set to
/// [`NO_LENGTH`] (`mov w9, #-2`) stored by `str` or `stp`, through `x8` or a copy of it.
fn style_default_arm64(ix: &Index<'_>, layout: &GpuiLayout) -> Found<usize> {
    const HEAD: usize = 64;
    let slot = ix.isa.slot().ok_or("no return slot register")?;
    let want = layout
        .style
        .inset
        .iter()
        .chain(&layout.style.size)
        .filter_map(|&at| isize::try_from(at).ok())
        .collect::<Vec<_>>();
    let defaults = ix
        .heads(HEAD, |head| {
            let autos = auto_stores(head, slot);
            want.iter().all(|at| autos.contains(at))
        })
        .iter()
        .map(|func| func.start)
        .collect::<Vec<_>>();
    one("StyleRefinement::default", &defaults)
}

/// The offsets from `out` (or a register copied from it) that `steps` store [`NO_LENGTH`] at, four
/// bytes each, from registers set to it.
fn auto_stores(steps: &[Step], out: Reg) -> Vec<isize> {
    let mut values: std::collections::HashMap<Reg, u64> = std::collections::HashMap::new();
    let mut outs = vec![out];
    let mut autos = Vec::new();
    let mut put = |value: Option<&u64>, offset: isize, size: u8| {
        let Some(&value) = value else { return };
        for i in 0..usize::from(size / 4).min(2) {
            if (value >> (32 * i)) & 0xffff_ffff == NO_LENGTH {
                autos.push(offset + 4 * i as isize);
            }
        }
    };
    for step in steps {
        match step.op {
            Op::Imm { reg, value } => {
                values.insert(reg, value);
            }
            Op::Move { dst, src } if outs.contains(&src) => outs.push(dst),
            Op::Store {
                value: Value::Reg(reg),
                base,
                offset,
                size,
            } if outs.contains(&base) => put(values.get(&reg), offset, size),
            Op::StorePair {
                values: [a, b],
                base,
                offset,
                size,
            } if outs.contains(&base) => {
                put(values.get(&a), offset, size);
                put(values.get(&b), offset + isize::from(size), size);
            }
            _ => {}
        }
    }
    autos
}

/// Where `Interactivity::paint` takes a `Div`'s click listeners out (`element_click`): the one
/// function of `div.rs` that takes listener lists out of an interactivity (each a load of the
/// length, then the stores of an empty `Vec`: 0, its alignment 8, 0) takes three in a row,
/// `0x18` bytes apart (mouse down, click, mouse up: `0x2d0`, `0x2e8`, `0x300` on 2498 and
/// 2.0.101321); the click list is the middle one.
fn click_take(ix: &Index<'_>, layout: &GpuiLayout) -> Found<usize> {
    if ix.isa == crate::index::Isa::Aarch64 {
        return click_take_arm64(ix, layout);
    }
    const BACK: usize = 6;
    let max = isize::try_from(layout.div.interactivity_size).map_err(|e| e.to_string())?;
    let sp = ix.isa.sp();
    let frame: Reg = 5;
    let mut found = Vec::new();
    for func in ix.source("div.rs").iter() {
        let steps = func.flat_steps();
        let mut takes = Vec::new();
        for at in 0..steps.len().saturating_sub(2) {
            #[rustfmt::skip]
            let (Op::Store {
                value: Value::Imm(0),
                base,
                offset,
                size: 8,
            }, Op::Store {
                value: Value::Imm(8),
                base: b2,
                offset: o2,
                size: 8,
            }, Op::Store {
                value: Value::Imm(0),
                base: b3,
                offset: o3,
                size: 8,
            }) = (steps[at].op, steps[at + 1].op, steps[at + 2].op)
            else {
                continue;
            };
            if base == sp || base == frame || b2 != base || b3 != base {
                continue;
            }
            if o2 != offset + 8 || o3 != offset + 16 || offset + 0x18 > max {
                continue;
            }
            let site = steps[at.saturating_sub(BACK)..at].iter().find(|step| {
                matches!(step.op, Op::Load { base: b, offset: o, size: 8, .. } if b == base && o == offset + 16)
            });
            if let Some(site) = site {
                takes.push((offset, site.at));
            }
        }
        if !takes.is_empty() {
            found.push(takes);
        }
    }
    let [takes] = &found[..] else {
        return Err(format!("{} functions take listener lists", found.len()));
    };
    match takes[..] {
        [(first, _), (second, site), (third, _)]
            if second == first + 0x18 && third == second + 0x18 =>
        {
            Ok(site)
        }
        _ => Err(format!("Interactivity::paint takes {takes:x?}")),
    }
}

/// [`click_take`] on arm64 (macOS, P.89), where the takes are interleaved and the empty `Vec`s
/// partly written with `q` stores: a list at `o` is taken when its length is loaded from
/// `[base, o + 0x10]` and its pointer set to the alignment 8 (a register holding 8 stored at
/// `o + 8`). The click list is the middle of three such lists `0x18` apart (macOS 2.0.101321:
/// `0x2d0`, `0x2e8`, `0x300`), and the site is its length's load.
fn click_take_arm64(ix: &Index<'_>, layout: &GpuiLayout) -> Found<usize> {
    let max = isize::try_from(layout.div.interactivity_size).map_err(|e| e.to_string())?;
    let sp = ix.isa.sp();
    let frame: Reg = 29;
    let mut found = Vec::new();
    for func in ix.source("div.rs").iter() {
        let steps = func.flat_steps();
        let mut eights = [false; 32];
        let mut lengths = HashMap::<(Reg, isize), usize>::new();
        let mut pointers = Vec::<(Reg, isize)>::new();
        for step in &steps {
            match step.op {
                Op::Load {
                    base,
                    offset,
                    size: 8,
                    ..
                } if base != sp && base != frame => {
                    lengths.entry((base, offset)).or_insert(step.at);
                }
                Op::Store {
                    value: Value::Reg(value),
                    base,
                    offset,
                    size: 8,
                } if base != sp && base != frame && eights[usize::from(value)] => {
                    pointers.push((base, offset));
                }
                _ => {}
            }
            if let Op::Imm { reg, value } = step.op {
                eights[usize::from(reg)] = value == 8;
            } else {
                for reg in 0..32_u8 {
                    if step.writes & 1 << reg != 0 {
                        eights[usize::from(reg)] = false;
                    }
                }
            }
        }
        let taken = |base: Reg, list: isize| {
            pointers
                .contains(&(base, list + 8))
                .then(|| lengths.get(&(base, list + 0x10)).copied())
                .flatten()
        };
        let mut takes = pointers
            .iter()
            .map(|&(base, at)| (base, at - 8))
            .filter(|&(_, list)| list > 0 && list + 0x48 <= max)
            .filter_map(|(base, list)| {
                let site = taken(base, list + 0x18)?;
                (taken(base, list).is_some() && taken(base, list + 0x30).is_some())
                    .then_some((list + 0x18, site))
            })
            .collect::<Vec<_>>();
        takes.sort_unstable();
        takes.dedup();
        if !takes.is_empty() {
            found.push(takes);
        }
    }
    match &found[..] {
        [takes] => match takes[..] {
            [(_, site)] => Ok(site),
            _ => Err(format!("Interactivity::paint takes {takes:x?}")),
        },
        _ => Err(format!("{} functions take listener lists", found.len())),
    }
}

/// Where layout reads a `Div`'s element id (`element_id`): a load of the interactivity box, a
/// compare of its id's tag with `0xff` (`None`), a branch and the id's address taken for the
/// clone, in a function that checks the element is not taken as `Div::style_mut` does. Some builds compile the reader twice (one per element type); the copies must agree on
/// the id's offset, and the first is taken.
fn id_read(ix: &Index<'_>, gpui: &Gpui) -> Found<usize> {
    let sp = ix.isa.sp();
    let frame: Reg = 5;
    let [panic] = ix.func(gpui.div_style_mut)?.calls()[..] else {
        return Err("Div::style_mut makes more than one call".to_owned());
    };
    let mut readers = ix
        .call_sites(panic)
        .into_iter()
        .filter_map(|site| ix.function(site))
        .collect::<Vec<_>>();
    readers.sort_unstable_by_key(|func| func.start);
    readers.dedup_by_key(|func| func.start);
    let mut found = Vec::new();
    for func in &readers {
        let steps = func.flat_steps();
        if ix.isa == crate::index::Isa::Aarch64 {
            found.extend(id_reads_arm64(&steps));
            continue;
        }
        for window in steps.windows(4) {
            let (
                Op::Load {
                    reg, base, size: 8, ..
                },
                Op::CmpMem {
                    base: tested,
                    offset: id,
                    size: 1,
                    value: 0xff,
                },
                Op::Branch(_),
            ) = (window[0].op, window[1].op, window[2].op)
            else {
                continue;
            };
            if tested != reg || base == sp || base == frame || id <= 0 {
                continue;
            }
            let addressed = matches!(
                window[3].op,
                Op::Offset { reg: r, base: b, offset } if r == reg && b == reg && offset == id
            );
            if addressed {
                found.push((window[0].at, id));
            }
        }
    }
    found.sort_unstable();
    found.dedup();
    let ids = found.iter().map(|&(_, id)| id).collect::<Vec<_>>();
    match found.first() {
        Some(&(site, _)) if ids.iter().all(|&id| id == ids[0]) => Ok(site),
        Some(_) => Err(format!("element id readers disagree: {found:x?}")),
        None => Err("element id reader matched 0 times".to_owned()),
    }
}

/// [`id_read`]'s pattern on arm64, which has no compare with memory: the box's load, the id
/// tag's byte load through it, `cmp wN, #0xff`, a branch, and the id's address taken off the box
/// (macOS 2.0.101321: `0x390`).
fn id_reads_arm64(steps: &[Step]) -> Vec<(usize, isize)> {
    const SP: Reg = 31;
    const FRAME: Reg = 29;
    steps
        .windows(5)
        .filter_map(|window| {
            let (
                Op::Load {
                    reg: boxed,
                    base: element,
                    size: 8,
                    ..
                },
                Op::Load {
                    reg: tag,
                    base,
                    offset: id,
                    size: 1,
                },
                Op::Cmp { reg, value: 0xff },
                Op::Branch(_),
            ) = (window[0].op, window[1].op, window[2].op, window[3].op)
            else {
                return None;
            };
            // The box is loaded out of the element, not reloaded from a spill.
            if base != boxed || reg != tag || id <= 0 || [SP, FRAME].contains(&element) {
                return None;
            }
            let addressed = matches!(
                window[4].op,
                Op::Offset { base: b, offset, .. } if b == boxed && offset == id
            );
            addressed.then_some((window[0].at, id))
        })
        .collect()
}

/// The copies of `Entity<FieldState>::read`: the small functions naming `FieldState` in their
/// panic that look the entity up in the app's entity map.
fn field_reads<'ix>(ix: &'ix Index<'ix>, fields: &TextFields) -> Vec<Func<'ix>> {
    ix.literal(FIELD_STATE)
        .iter()
        .filter(|func| func.size() <= SMALL && func.calls().contains(&fields.entity_map_get))
        .copied()
        .collect()
}

/// `FieldState::value` (`element_input_value`), the callee most often called right after a
/// `FieldState` read, which copies the `SharedString` it last committed: its opening compares
/// that string's tag, through its second argument, with [`ARC_STRING`]. With the read copies.
///
/// Canary 2.0.101441 inlines most reads into the caller, which then calls `value` itself after
/// `EntityMap::get` and the type id check: that call counts too, when the panic still follows
/// it. Only callees whose opening reads a `SharedString` rank, so a reader of the
/// `RichTextState` called as often does not tie with `value`.
fn input_value<'ix>(ix: &'ix Index<'ix>, fields: &TextFields) -> Found<(usize, Vec<Func<'ix>>)> {
    let reads = field_reads(ix, fields);
    let mut next = HashMap::<usize, usize>::new();
    for read in &reads {
        let calls = read.calls();
        if let Some(at) = calls
            .iter()
            .position(|&callee| callee == fields.entity_map_get)
            && let [_, _, inlined, _, ..] = calls[at..]
        {
            *next.entry(inlined).or_default() += 1;
        }
        for site in ix.call_sites(read.start) {
            let Some(caller) = ix.function(site) else {
                continue;
            };
            if let Some(&(_, callee)) = caller.calls_at().iter().find(|&&(at, _)| at > site) {
                *next.entry(callee).or_default() += 1;
            }
        }
    }
    // `value(out, state)` returns its `SharedString` through a slot: the state is the argument
    // past it, the second on x86-64 and `x0` on arm64, whose slot is `x8`.
    let state = ix.isa.slot_arg(0).ok_or("no state argument register")?;
    let tests_tag = |value: usize| {
        ix.func(value).is_ok_and(|func| {
            let steps = func.steps();
            if ix.isa == crate::index::Isa::Aarch64 {
                return loads_tag(&steps[..steps.len().min(8)], state);
            }
            steps.iter().take(8).any(|step| {
                matches!(
                    step.op,
                    Op::CmpMem {
                        size: 1,
                        value: ARC_STRING,
                        ..
                    }
                ) || matches!(step.op, Op::Offset { base, .. } if base == state)
            })
        })
    };
    let mut ranked = next
        .into_iter()
        .filter(|&(f, _)| tests_tag(f))
        .map(|(f, n)| (n, f))
        .collect::<Vec<_>>();
    ranked.sort_unstable_by(|a, b| b.cmp(a));
    match ranked[..] {
        [(top, value), (second, _), ..] if top > 2 * second => Ok((value, reads)),
        [(_, value)] => Ok((value, reads)),
        [] => Err("no callee after a FieldState read reads a SharedString".to_owned()),
        _ => Err(format!(
            "FieldState::value has no clear winner: {ranked:x?}"
        )),
    }
}

/// Whether `opening` loads the tag byte of the `SharedString` at `state` and compares it with
/// [`ARC_STRING`], as `FieldState::value` opens on arm64 (`ldrb w9, [x0, #0x98]!; cmp w9, #0x19`
/// on macOS 2.0.101321). The `add x0, x1, #0x28` an entity read opens with is no tag test, which
/// x86-64's looser test would take for one (P.89).
fn loads_tag(opening: &[Step], state: Reg) -> bool {
    opening.iter().enumerate().any(|(at, step)| {
        let loaded = match (step.op, step.native) {
            (
                Op::Load {
                    reg, base, size: 1, ..
                },
                _,
            ) if base == state => Some(reg),
            // A pre-indexed load (`ldrb w9, [x0, #0x98]!`), which lowers to `Op::Other`.
            (
                _,
                crate::index::Native::Arm64(crate::arm64::Insn::Writeback {
                    rt,
                    rn,
                    imm,
                    load: true,
                }),
            ) if rn == state && imm > 0 => Some(rt),
            _ => None,
        };
        loaded.is_some_and(|reg| {
            opening[at + 1..].iter().take(2).any(|next| {
                next.op
                    == Op::Cmp {
                        reg,
                        value: ARC_STRING,
                    }
            })
        })
    })
}

/// The first `FieldState` read copy (`element_input_read`) that a small reader calls first, with
/// the entity at an offset of its second argument and the app in its third, before it hands the
/// state straight to `value`.
fn input_read(ix: &Index<'_>, value: usize, reads: &[Func<'_>]) -> Found<usize> {
    let (Some(first), Some(second), Some(third)) = (ix.isa.arg(0), ix.isa.arg(1), ix.isa.arg(2))
    else {
        return Err("no argument registers".to_owned());
    };
    let ret = ix.isa.ret();
    let starts = reads.iter().map(|func| func.start).collect::<Vec<_>>();
    let mut found = Vec::new();
    for &read in &starts {
        for site in ix.call_sites(read) {
            let Some(reader) = ix.function(site).filter(|f| f.size() <= SMALL) else {
                continue;
            };
            let steps = reader.steps();
            let calls = steps
                .iter()
                .enumerate()
                .filter_map(|(at, step)| match step.op {
                    Op::Call(callee) => Some((at, callee)),
                    _ => None,
                })
                .collect::<Vec<_>>();
            let [(at_read, r), (at_value, v), ..] = calls[..] else {
                continue;
            };
            if r != read || v != value {
                continue;
            }
            let before = &steps[..at_read];
            let entity = before.iter().any(|step| {
                matches!(step.op, Op::Offset { reg, base, offset } if reg == first && base == second && offset > 0)
            });
            let app = before.iter().any(|step| {
                step.op
                    == Op::Move {
                        dst: second,
                        src: third,
                    }
            });
            let handed = steps[at_read + 1..at_value].iter().any(|step| {
                step.op
                    == Op::Move {
                        dst: second,
                        src: ret,
                    }
            });
            if entity && app && handed {
                found.push(read);
            }
        }
    }
    if found.is_empty() {
        let state = ix.isa.slot_arg(0).ok_or("no state argument register")?;
        found = handed_reads(ix, value, &starts, ret, state);
    }
    // The copies are one function compiled many times; any behaves the same. The first in the
    // image is taken, which on 2498 is the AOB table's.
    found
        .into_iter()
        .min()
        .ok_or_else(|| "Entity<FieldState>::read matched 0 times".to_owned())
}

/// The read copies whose result a caller of any size hands straight to `value` as its state
/// argument: Canary 2.0.101441 inlines the small readers, and its two read copies left are
/// called from inside large views.
///
/// On arm64 the state argument is `x0`, the register the read returns in, so the result is
/// handed on by leaving it there: nothing between the two calls writes it (P.89, macOS
/// 2.0.101321, whose readers open with outlined prologue calls the small-reader shape misses).
fn handed_reads(ix: &Index<'_>, value: usize, reads: &[usize], ret: Reg, state: Reg) -> Vec<usize> {
    let mut found = Vec::new();
    for &read in reads {
        for site in ix.call_sites(read) {
            let Some(caller) = ix.function(site) else {
                continue;
            };
            let steps = caller.steps();
            let Some(at_read) = steps.iter().position(|step| step.at == site) else {
                continue;
            };
            let Some(next) = steps[at_read + 1..]
                .iter()
                .position(|step| matches!(step.op, Op::Call(_)))
            else {
                continue;
            };
            let at_value = at_read + 1 + next;
            let between = &steps[at_read + 1..at_value];
            let handed = if state == ret {
                between.iter().all(|step| step.writes & (1 << ret) == 0)
            } else {
                between.iter().any(|step| {
                    step.op
                        == Op::Move {
                            dst: state,
                            src: ret,
                        }
                })
            };
            if steps[at_value].op == Op::Call(value) && handed {
                found.push(read);
            }
        }
    }
    found
}

/// The copy of `cx.new(FieldState::new)` (`element_input_new`) a small page helper calls first,
/// building the entity in its frame with the app it loads from its fourth argument. The copies
/// are the functions of the same size calling the same functions as `text_fields`' own.
fn input_new(ix: &Index<'_>, fields: &TextFields) -> Found<usize> {
    let model = ix.func(fields.cx_new_single)?;
    let calls = model.calls();
    let first_callee = *calls
        .first()
        .ok_or("cx.new(FieldState::new) makes no call")?;
    let (Some(second), Some(fourth)) = (ix.isa.arg(1), ix.isa.arg(3)) else {
        return Err("no argument registers".to_owned());
    };
    let mut copies = ix
        .call_sites(first_callee)
        .into_iter()
        .filter_map(|site| ix.function(site))
        .filter(|func| func.size() == model.size() && func.calls() == calls)
        .map(|func| func.start)
        .collect::<Vec<_>>();
    copies.sort_unstable();
    copies.dedup();
    let mut found = Vec::new();
    for &copy in &copies {
        for site in ix.call_sites(copy) {
            let Some(helper) = ix.function(site).filter(|f| f.size() <= SMALL) else {
                continue;
            };
            let steps = helper.steps();
            let Some(at) = steps.iter().position(|step| matches!(step.op, Op::Call(_))) else {
                continue;
            };
            if steps[at].op != Op::Call(copy) {
                continue;
            }
            let app = steps[..at].iter().any(|step| {
                step.op
                    == Op::Load {
                        reg: second,
                        base: fourth,
                        offset: 0,
                        size: 8,
                    }
            });
            if app {
                found.push(copy);
            }
        }
    }
    found.sort_unstable();
    found.dedup();
    // The small page helper that loads the app from its fourth argument disambiguates several
    // copies. On macOS arm64 2.0.101321 the input's `cx.new(FieldState::new)` copy is called from a
    // large page function, not such a helper, but there is only ever one copy there, so it is
    // unambiguous on its own (P.89).
    if found.is_empty() && copies.len() == 1 {
        return Ok(copies[0]);
    }
    one("cx.new(FieldState::new) behind a page helper", &found)
}

/// `mana_gpui::components::avatar::Avatar` as `hooks::avatar` reads it in its cell
/// (`RefCell<Option<Avatar>>`): the avatar from the cell's second word, its length and its size
/// byte (an index into the client's table of sides).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AvatarLayout {
    /// Where the avatar starts in its cell, after the borrow flag (8).
    pub at: usize,
    /// The avatar's bytes from there: its first word, then what the closure copies
    /// (`0x170 + 8` on 0.1.0.2208, `0x178 + 8` on 0.1.0.2498 and 2.0.x).
    pub len: usize,
    /// The size byte, from the avatar's start: `+0x176` on 0.1.0.2208, `+0x179` on 0.1.0.2498,
    /// `+0x17a` on 2.0.101321 and 2.0.101329.
    pub size_at: usize,
    /// The closure GPUI's cached component path calls to render one avatar (`avatar_render`),
    /// `(out, &RefCell<Option<Avatar>>, window, cx) -> out`.
    pub render_closure: usize,
    /// A second, byte-identical copy of that closure (`avatar_render_2`; Linux 2.0.101321
    /// compiles two, 3.4.4).
    #[serde(default)]
    pub twin: Option<usize>,
    /// The status byte, from the avatar's start (P.85): an `Option` whose `None` is `0xff`, no
    /// status dot. The render writes `0xff` there right after it compares the size byte (for
    /// the custom sides), and draws the dot only when it is not `0xff`: `+0x178` on 0.1.0.2498.
    /// `None` when the render's head does not show it.
    #[serde(default)]
    pub status_at: Option<usize>,
    /// Closures that take the avatar out of a plain `Option` cell (no `RefCell` flag: the
    /// avatar's first word at the cell's start, `-2` for `None`) and call the same render
    /// (`avatar_render_3`, `avatar_render_4`; the popout's avatar on Linux 2.0.101321, 3.4.4).
    /// On Windows Stable 2.0.101321 they are the avatar element's layout path (`0x149a1ae80`
    /// makes both), which the member list's, the DM list's and the messages' avatars go
    /// through, and with `render_closure` the render's only callers (P.85).
    /// 0 for none.
    #[serde(default)]
    pub plain: [usize; 2],
}

/// The type name of the custom status's thought bubble on a profile, a component.
const STATUS_BUBBLE: &str = "discord_desktop_profile::nav::profile::status_bubble::Hosted";

/// The closures GPUI's component path calls to render the profile's custom status bubble
/// (`status_bubble_render`, `status_bubble_render_2`; P.85's probe), `(out, &cell, window, cx)
/// -> out`, as [`AvatarLayout::render_closure`] and its plain-cell twins are for `Avatar`. The
/// component's layout path loads its type name, and beside it the vtables of the closures it
/// hands GPUI: of those, the ones of 8 bytes (a pointer to the component's cell) whose
/// `call_mut` is small (it takes the component out of the cell, renders it and turns the element
/// into an `AnyElement`). Two on Stable 2.0.101321 (`0x14118dce0`, `0x1411b6650`), in address
/// order.
pub fn status_bubble_closures(ix: &Index<'_>) -> Found<Vec<usize>> {
    let image = ix.image;
    let mut closures = Vec::new();
    // 2.0.x pools names without a NUL (the bubble's is followed by the next one's letters), so a
    // hit is not told from a longer name by what follows it: the closures' shape is the check.
    for hit in ix.text(STATUS_BUBBLE.as_bytes()) {
        for (site, _) in ix.loads_of(hit..hit + 1) {
            let Some(func) = ix.function(site) else {
                continue;
            };
            for vtable in func.loads() {
                let read = |at: usize| image.read_usize(vtable.checked_add(at)?);
                let (Some(size), Some(align), Some(call_mut)) = (read(8), read(16), read(32))
                else {
                    continue;
                };
                if size != 8 || align != 8 {
                    continue;
                }
                if ix
                    .func(call_mut)
                    .is_ok_and(|f| f.start == call_mut && f.size() < SMALL)
                {
                    closures.push(call_mut);
                }
            }
        }
    }
    closures.sort_unstable();
    closures.dedup();
    if closures.is_empty() || closures.len() > 2 {
        return Err(format!("status bubble render closures: {closures:x?}"));
    }
    Ok(closures)
}

/// The source of `mana_gpui::components::avatar_status`, the status dot.
const STATUS_SOURCE: &str = "components/avatar_status.rs";

/// The status dot's metrics (`status_dot_metrics`, P.85), `(out: &mut [f32; 5], size: u8, bool,
/// bool) -> out`: the dot's place, width, height and corner radius for an avatar's size index.
/// The status dots drawn beside an avatar rather than by it (a profile's header, the DM rows, the
/// member list's nodes on Stable 2.0.101321) all start with it. The functions that can panic in
/// [`STATUS_SOURCE`] are the
/// avatar's render, its own dot, and the status dots drawn outside it (a profile's header, the DM
/// rows; inlined copies of one builder). The metrics are the first call of two or more of them, a
/// small function called from few places (not the stack probe every large frame calls first).
pub fn status_dot_metrics(ix: &Index<'_>) -> Found<usize> {
    /// The most callers the metrics have (3 on Stable 2.0.101321).
    const FEW: usize = 8;
    let mut firsts: HashMap<usize, usize> = HashMap::new();
    for func in ix.source(STATUS_SOURCE).iter() {
        if let Some(&first) = func.calls().first() {
            *firsts.entry(first).or_default() += 1;
        }
    }
    let mut found = firsts
        .into_iter()
        .filter(|&(_, n)| n >= 2)
        .map(|(f, _)| f)
        .filter(|&f| {
            ix.func(f)
                .is_ok_and(|func| func.size() < SMALL && func.callers().iter().count() <= FEW)
        })
        .collect::<Vec<_>>();
    found.sort_unstable();
    one("status dot metrics", &found)
}

/// [`AvatarLayout`]: the component render closures take the component out of its cell (the
/// borrow flag at 0, the `Option`'s first word at 8, `-2` for `None`), copy the rest from `+0x10`
/// into their frame and call the render with that frame copy. The avatar's render opens by
/// comparing its size byte with 13 (the sides past the table's), which no other component's
/// does. Exactly one closure (0.1.0.2498, 2.0.101321 and 2.0.101329 have one each).
pub fn avatar_layout(ix: &Index<'_>) -> Found<AvatarLayout> {
    const HEAD: usize = 24;
    const RENDER_HEAD: usize = 32;
    /// The sides the size byte indexes before the custom ones.
    const TABLE_SIDES: u64 = 13;
    /// How far past the size byte's compare the status byte's `0xff` is looked for.
    const STATUS_AFTER: usize = 8;
    let (Some(cell_arg), Some(len_arg)) = (ix.isa.arg(1), ix.isa.arg(2)) else {
        return Err("no argument registers".to_owned());
    };
    let closures = ix.heads(HEAD, |head| {
        head.iter().any(|step| {
            matches!(step.op, Op::Load { base, offset: 0, size: 8, .. } if base == cell_arg)
        }) && head
            .iter()
            .any(|step| matches!(step.op, Op::Store { value: Value::Imm(v), offset: 8, size: 8, .. } if v == u64::MAX - 1))
    });
    let mut found = Vec::new();
    let mut renders = Vec::new();
    for closure in closures.iter() {
        let steps = closure.steps();
        // The copy's length goes into the third argument register just before the copy's call;
        // on Linux x86-64 that call goes to libc's `memcpy` through the GOT, which the index does
        // not resolve to a call, so there the length is taken without one.
        let Some(copy) = steps
            .iter()
            .enumerate()
            .find_map(|(at, step)| match step.op {
                Op::Imm { reg, value }
                    if reg == len_arg
                        && (ix.isa == (crate::index::Isa::X86_64 { win64: false })
                            || steps[at + 1..]
                                .iter()
                                .take(3)
                                .any(|s| matches!(s.op, Op::Call(_)))) =>
                {
                    Some(value)
                }
                _ => None,
            })
        else {
            continue;
        };
        // The render: the first callee whose head compares the size byte with the table's sides
        // (Windows: the call after the copy; Linux: the first resolved call, the copy's being
        // libc's).
        let size_at =
            closure.calls().into_iter().take(3).find_map(|render| {
                let steps = ix.func(render).ok()?.steps();
                steps
                    .iter()
                    .take(RENDER_HEAD)
                    .enumerate()
                    .find_map(|(at, step)| match step.op {
                        Op::CmpMem {
                            base,
                            offset,
                            size: 1,
                            value: TABLE_SIDES,
                        } if base == cell_arg => usize::try_from(offset).ok().map(|o| {
                            // P.85: the status byte the render clears for the custom sides.
                            let status = steps[at + 1..].iter().take(STATUS_AFTER).find_map(|s| {
                                match s.op {
                                    Op::Store {
                                        value: Value::Imm(0xff),
                                        base: b,
                                        offset,
                                        size: 1,
                                    } if b == cell_arg => usize::try_from(offset).ok(),
                                    _ => None,
                                }
                            });
                            (o, status, render)
                        }),
                        _ => None,
                    })
            });
        let (Some((size_at, status_at, render)), Ok(copy)) = (size_at, usize::try_from(copy))
        else {
            continue;
        };
        renders.push(render);
        found.push(AvatarLayout {
            at: 8,
            len: copy + 8,
            size_at,
            render_closure: closure.start,
            twin: None,
            status_at: status_at.filter(|&s| s < copy + 8),
            plain: [0; 2],
        });
    }
    let mut layout = match found[..] {
        [layout] => layout,
        // Two copies of the same closure (Linux 2.0.101321): both are hooked.
        [first, second]
            if (first.at, first.len, first.size_at) == (second.at, second.len, second.size_at) =>
        {
            AvatarLayout {
                twin: Some(second.render_closure),
                ..first
            }
        }
        _ => return Err(format!("avatar render closures: {found:x?}")),
    };
    if layout.size_at >= layout.len {
        return Err(format!("avatar size byte past the avatar: {layout:x?}"));
    }
    // The render's other callers that take the avatar out of a plain cell: `[cell] = -2` early,
    // through the pointer the second argument points at.
    if let Some(&render) = renders.first() {
        let mut plain = ix
            .func(render)?
            .callers()
            .iter()
            .filter(|f| f.start != layout.render_closure && Some(f.start) != layout.twin)
            .filter(|f| {
                let head = f.head(HEAD);
                head.iter().any(|step| {
                    matches!(step.op, Op::Load { base, offset: 0, size: 8, .. } if base == cell_arg)
                }) && head.iter().any(|step| {
                    matches!(step.op, Op::Store { value: Value::Imm(v), offset: 0, size: 8, .. } if v == u64::MAX - 1)
                })
            })
            .map(|f| f.start)
            .collect::<Vec<_>>();
        plain.sort_unstable();
        plain.dedup();
        for (slot, start) in layout.plain.iter_mut().zip(plain) {
            *slot = start;
        }
    }
    Ok(layout)
}

/// The source of `BaseUserProfileBanner`, the banner of a profile and a popout.
const BANNER_SOURCE: &str = "features_ui/profile_banner.rs";
/// The names of the banner's render closures, in address order.
pub const BANNER_RENDERS: [&str; 3] = ["banner_render", "banner_render_2", "banner_render_3"];

/// ViewIcons' click on a profile's banner (P.1): the closures GPUI's cached component path calls
/// to render `BaseUserProfileBanner`, `(out, &&RefCell<Option<Banner>>, window, cx) -> out`.
///
/// The banner's own render is the one function that can panic in [`BANNER_SOURCE`]. The closures
/// are its small callers: each takes the banner out of its cell, calls the render and turns the
/// element into an `AnyElement`. 0.1.0.2498 compiles three byte-identical ones (0x148c699b0,
/// 0x148c87ba0, 0x148ca9780), one per crate that draws a banner.
///
/// The render used to be each closure's first call; on Canary 2.0.101405 a cache-slot helper
/// (`RefCell`'s take, or GPUI's own cached-element check) is called first instead, pushing the
/// render to second place. `ix.call_sites` already restricts the closures to functions that call
/// the render at all, so past the size filter nothing else needs picking the render's call out by
/// its position.
pub fn banner_renders(ix: &Index<'_>) -> Found<Vec<usize>> {
    let render = ix.source(BANNER_SOURCE).one("profile banner render")?;
    let mut closures: Vec<usize> = ix
        .funcs(ix.call_sites(render.start))
        .iter()
        .filter(|func| func.size() < SMALL)
        .map(|func| func.start)
        .collect();
    closures.sort_unstable();
    closures.dedup();
    if closures.is_empty() || closures.len() > BANNER_RENDERS.len() {
        return Err(format!("banner render closures: {closures:x?}"));
    }
    Ok(closures)
}

/// MessageLogger's `+:emoji:` patch: `PUT /channels/{c}/messages/{m}/reactions/{e}/@me`
/// (`reaction_add`).
///
/// The path builder is the one function loading [`REACTION_PATH`]; its callers are the reaction
/// requests, and `reaction_add` is the one whose own suffix template is `{}/@me` alone ([`AT_ME`];
/// the others load the burst one, or a decode error).
pub fn reaction_add(ix: &Index<'_>) -> Found<usize> {
    let mut builders = ix
        .text(REACTION_PATH)
        .into_iter()
        .flat_map(|hit| {
            ix.loaders(hit..hit + 1)
                .iter()
                .map(|f| f.start)
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    builders.sort_unstable();
    builders.dedup();
    let builder = ix.func(one("reaction path builder", &builders)?)?;
    let at_me = |func: &Func<'_>| {
        func.loads()
            .into_iter()
            .any(|at| ix.image.read(at, AT_ME.len()) == Some(AT_ME))
    };
    let adds = builder
        .callers()
        .iter()
        .filter(|func| at_me(func))
        .map(|func| func.start)
        .collect::<Vec<_>>();
    one("reaction_add", &adds)
}

/// The reaction path's template in Rust's compact `format_args!` form: a length byte, the piece,
/// `0xc0` for an argument.
const REACTION_PATH: &[u8] = b"\x0a/channels/\xc0\x0a/messages/\xc0\x0b/reactions/\xc0";
/// `reaction_add`'s own suffix template, `{}/@me`, in the same form.
const AT_ME: &[u8] = b"\xc0\x04/@me\x00";

/// The two copies of the composer command's step that adds a `+:emoji:` reaction
/// (`reaction_command_step`, `reaction_command_step_twin`; two monomorphs of one generic): the
/// futures that read the command's `"command"` option and reach `reaction_add` through the
/// command's toggle, three calls down. The first in the image is the step, the second its twin
/// (as in 0.1.0.2498's table). 2.0.101321 and 2.0.101329 have no such future: no loader of
/// `"command"` reaches `reaction_add` within four calls there.
///
/// Windows Stable 2.0.101652 (task 2.4.34, issue #868) also misses both: unlike 2.0.101321 and
/// 2.0.101329, this is not just a depth-limited search giving up early. Walking `reaction_add`'s
/// callers backward to a fixed point (no new caller past depth 5) finds only the ordinary
/// click-driven reaction futures (`locate::reactions::reaction_polls`'s and `burst_entry`'s own
/// chain); no function anywhere in that closure loads `"command"` or anything resembling it. So
/// on this build the composer step either does not reach `reaction_add` through any call this
/// walk can see (dynamic dispatch, a vtable `poll`), or the feature's shape changed enough that
/// `"command"` is the wrong anchor. Left missing rather than guessed at; the next pass needs the
/// real binary in a disassembler, not another tweak to this search.
///
/// [`expand`] tried exactly the dynamic-dispatch half of that guess: a `call [reg + offset]`
/// through a register [`flow::walk`] resolves to [`flow::Val::Addr`] (a `lea` of a static vtable
/// loaded earlier in the function, the shape a boxed `dyn Future::poll` call stores) is an edge
/// [`Func::calls`] drops — the decoder leaves it as [`Op::Other`] since it never resolves the
/// target itself. Confirmed on 2.0.101652: of the 445 functions that load `"command"`, several
/// hundred pass the size and direct-call filters, and with this edge added none of them, at the
/// walk's own depth limit, reach `reaction_add` either directly or through a resolvable vtable
/// call. That rules out "a vtable call this walk couldn't see" as the cause here — it agrees with
/// the backward closure above that nothing in `"command"`'s reachable set touches `reaction_add`
/// at all, static or dynamic. So the remaining half of the guess stands: `"command"` is the wrong
/// anchor on this build, or the feature route no longer passes through any call this binary's
/// code makes. Kept as a real improvement regardless (it is the correct edge for *some* future
/// vtable-shaped miss), but it does not close this one; the next pass still needs a live run or a
/// disassembler pass on the actual composer code, not another static anchor swap.
fn expand(ix: &Index<'_>, start: usize) -> Vec<usize> {
    let Ok(func) = ix.func(start) else {
        return Vec::new();
    };
    let mut callees = func.calls();
    #[cfg(desktop_locators)]
    {
        let steps = func.steps();
        let regs = locate::regs_of(ix, &steps);
        for (step, before) in steps.iter().zip(&regs) {
            if matches!(step.op, Op::Other)
                && matches!(
                    step.native,
                    crate::index::Native::X86(iced_x86::Mnemonic::Call)
                )
                && let Some((base, offset, _)) = locate::x86_memory(ix, step)
                && let flow::Val::Addr(table) = before[usize::from(base)]
                && let Some(slot) = table.checked_add_signed(offset)
                && let Some(callee) = ix.image.read_usize(slot)
                && ix.image.is_code(callee)
            {
                callees.push(callee);
            }
        }
    }
    callees
}

pub fn reaction_steps(ix: &Index<'_>, add: usize) -> Found<(usize, usize)> {
    const STEP: usize = 0x1000;
    const DEPTH: usize = 3;
    let reaches = |from: usize| {
        let mut frontier = vec![from];
        let mut seen = vec![from];
        for _ in 0..DEPTH {
            let mut next = Vec::new();
            for start in frontier {
                for callee in expand(ix, start) {
                    if callee == add {
                        return true;
                    }
                    if !seen.contains(&callee) {
                        seen.push(callee);
                        next.push(callee);
                    }
                }
            }
            frontier = next;
        }
        false
    };
    let mut steps = ix
        .literal(b"command")
        .iter()
        .filter(|func| func.size() <= STEP && !func.calls().contains(&add))
        .map(|func| func.start)
        .filter(|&start| reaches(start))
        .collect::<Vec<_>>();
    steps.sort_unstable();
    steps.dedup();
    match steps[..] {
        [step, twin] => Ok((step, twin)),
        _ => Err(format!("reaction command steps: {steps:x?}")),
    }
}
