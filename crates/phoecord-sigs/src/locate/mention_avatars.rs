//! What MentionAvatars (P.36) hooks: the chat model's markup walk turns a message's markup into
//! text runs, and a user mention into one run, `@name`, whose link is the user. Read on Stable
//! 2.0.101321 (phoecord-recon `probes/p36-mentions/README.md`, the probe's v3 and v4 live runs and
//! the offline read):
//!
//! - **the walk** loops over a slice of 0x58-byte markup nodes and switches on each one's kind; it
//!   is the one function that loads both `UNKNOWN_GAME_PLACEHOLDER` (a game mention the client does
//!   not know) and `CHANNEL_BROWSER_TITLE` (the static `<id:browse>` mention);
//! - **the run push** `push(builder, text, len, style, link)` appends one text run; the walk passes
//!   `link` as a pointer to `{kind: u64, id: u64}` it has just written, and a user mention's kind is
//!   [`USER_LINK`] (both of its calls in the walk on 2.0.101321; `@everyone` is 7);
//! - **the inline push** `inline(builder, item, style)` appends an inline item (a custom emoji, 0x48
//!   bytes) to the builder's inline list and the object replacement character U+FFFC (`EF BF BC`)
//!   to its text: the walk's custom emoji case calls it, and it is the walk's one callee that
//!   stores those three bytes as a constant;
//! - **the emoji URL** `url(out, media, id, animated, options)` writes the CDN URL of a custom emoji
//!   (`/emojis/<id>.webp?size=`): the five-argument wrapper of the function that loads that
//!   template (2.0.101652 also inlines the wrapper elsewhere).
//!
//! All four found on Stable 2.0.101321 and 2.0.101652 (the same layouts, read offline).
//!
//! All addresses are image addresses; [`crate::targets::Targets`] turns them into RVAs.

use crate::{
    Found,
    index::{Func, Index, Isa, LITERAL_REACH, Op, Step, Value},
    locate::{image::reads_before_writing, stack_arity},
};

/// The link kind of a user mention's run (the walk's style argument `{kind, id}`).
pub const USER_LINK: u64 = 6;

/// U+FFFC as the little-endian `u32` the inline push stores (`EF BF BC`, then a zero byte).
const OBJECT_CHAR: u64 = 0x00BC_BFEF;

/// How many steps before a run push the walk writes its link.
const LINK_REACH: usize = 12;

/// Win64's register for `rsp`, whose `[rsp + 0x20]` holds a call's fifth argument.
const RSP: u8 = 4;

/// The fifth argument's slot under a Win64 call.
const FIFTH: isize = 0x20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MentionAvatars {
    /// The markup walk.
    pub walk: usize,
    /// `push(builder, text, len, style, link) `, the text run push.
    pub run_push: usize,
    /// How many of the walk's calls to `run_push` pass a [`USER_LINK`] link.
    pub user_runs: usize,
    /// `inline(builder, item, style)`, the inline item push.
    pub inline_push: usize,
    /// `url(out, media, id, animated, options) -> out`, a custom emoji's CDN URL.
    pub emoji_url: usize,
}

/// The pieces, each failing alone with its own reason. x86-64 only: the run push's link is its
/// fifth argument, on the stack under Win64 and in `r8` under System V.
pub fn mention_avatars(ix: &Index<'_>) -> Found<MentionAvatars> {
    if !matches!(ix.isa, Isa::X86_64 { .. }) {
        return Err("read on x86-64 only".into());
    }
    let walk = walk(ix)?;
    let (run_push, user_runs) = run_push(ix, &walk)?;
    let inline_push = inline_push(ix, &walk)?;
    let emoji_url = emoji_url(ix)?;
    Ok(MentionAvatars {
        walk: walk.start,
        run_push,
        user_runs,
        inline_push,
        emoji_url,
    })
}

/// The one function loading both of the walk's placeholders.
pub fn walk<'ix>(ix: &'ix Index<'ix>) -> Found<Func<'ix>> {
    ix.literal(b"UNKNOWN_GAME_PLACEHOLDER")
        .and(&ix.literal(b"CHANNEL_BROWSER_TITLE"))
        .one("markup walk (UNKNOWN_GAME_PLACEHOLDER and CHANNEL_BROWSER_TITLE)")
}

/// The callee the walk passes a [`USER_LINK`] link to, and how many calls do. The walk writes
/// the kind and passes the link as the fifth argument within [`LINK_REACH`] steps of the call,
/// with no other call between them.
pub fn run_push(ix: &Index<'_>, walk: &Func<'_>) -> Found<(usize, usize)> {
    let steps = walk.steps();
    let mut callees = Vec::new();
    for (i, step) in steps.iter().enumerate() {
        let Op::Call(callee) = step.op else { continue };
        let reach = i.saturating_sub(LINK_REACH);
        let from = steps[reach..i]
            .iter()
            .rposition(crate::index::flow::calls)
            .map_or(reach, |p| reach + p + 1);
        let window = &steps[from..i];
        if links_user(ix.isa, window) {
            callees.push(callee);
        }
    }
    callees.sort_unstable();
    let count = callees.len();
    callees.dedup();
    match callees.as_slice() {
        [one] => {
            check_arity(ix, *one, 5, "run push")?;
            Ok((*one, count))
        }
        [] => Err("no call in the markup walk passes a user link".into()),
        many => Err(format!(
            "the markup walk passes a user link to {} functions: {many:#x?}",
            many.len()
        )),
    }
}

/// Whether `window` writes a [`USER_LINK`] link and passes its address as the fifth argument.
/// System V builds (Linux 2.0.101652) write the kind through the argument register itself,
/// `[r8] = 6`, with `r8` set further up; it then must stay unchanged up to the call.
fn links_user(isa: Isa, window: &[Step]) -> bool {
    window.iter().enumerate().any(|(i, kind)| {
        let Op::Store {
            value: Value::Imm(USER_LINK),
            base,
            offset,
            size: 8,
        } = kind.op
        else {
            return false;
        };
        if let Some(arg) = isa.arg(4) {
            return base == arg
                && offset == 0
                && window[i + 1..].iter().all(|s| s.writes & (1 << arg) == 0);
        }
        window.iter().any(|addr| {
            let Op::Offset {
                reg,
                base: b,
                offset: o,
            } = addr.op
            else {
                return false;
            };
            b == base
                && o == offset
                && window.iter().any(|pass| {
                    pass.op
                        == Op::Store {
                            value: Value::Reg(reg),
                            base: RSP,
                            offset: FIFTH,
                            size: 8,
                        }
                })
        })
    })
}

/// The walk's one callee that stores U+FFFC as a constant.
pub fn inline_push(ix: &Index<'_>, walk: &Func<'_>) -> Found<usize> {
    let mut callees = walk.calls();
    callees.sort_unstable();
    callees.dedup();
    let found: Vec<usize> = callees
        .into_iter()
        .filter(|&callee| {
            ix.func(callee).is_ok_and(|f| {
                f.steps().iter().any(|s| {
                    matches!(
                        s.op,
                        Op::Store {
                            value: Value::Imm(OBJECT_CHAR),
                            size: 4,
                            ..
                        }
                    )
                })
            })
        })
        .collect();
    match found.as_slice() {
        [one] => {
            check_arity(ix, *one, 3, "inline push")?;
            Ok(*one)
        }
        [] => Err("no callee of the markup walk stores U+FFFC".into()),
        many => Err(format!(
            "{} callees of the markup walk store U+FFFC: {many:#x?}",
            many.len()
        )),
    }
}

/// The wrapper of the function loading the `/emojis/<id>.webp?size=` template: its one caller
/// that calls nothing else and takes five arguments (2.0.101652 also inlines the wrapper into a
/// large function, which calls the builder itself).
pub fn emoji_url(ix: &Index<'_>) -> Found<usize> {
    let mut sites = Vec::new();
    for hit in ix.text(b"/emojis/") {
        let tail = ix.image.read(hit, 24).unwrap_or_default();
        if !tail.windows(11).any(|w| w == b".webp?size=") {
            continue;
        }
        let loads = ix.loads_of(hit.saturating_sub(LITERAL_REACH)..hit + 1);
        let Some(closest) = loads.iter().map(|&(_, target)| target).max() else {
            continue;
        };
        sites.extend(
            loads
                .into_iter()
                .filter(|&(_, target)| target == closest)
                .map(|(site, _)| site),
        );
    }
    let builder = ix.funcs(sites).one("emoji .webp URL builder")?;
    let start = builder.start;
    let wrappers: Vec<usize> = builder
        .callers()
        .into_iter()
        .filter(|f| f.calls() == [start] && matches_arity(ix, f, 5))
        .map(|f| f.start)
        .collect();
    match wrappers.as_slice() {
        [one] => Ok(*one),
        [] => Err(format!(
            "no five-argument wrapper calls the emoji URL builder {start:#x}"
        )),
        many => Err(format!(
            "{} wrappers call the emoji URL builder {start:#x}: {many:#x?}",
            many.len()
        )),
    }
}

/// Under Win64 only the fifth argument spills to the stack. Under System V all
/// the arguments fit in registers: the callee must read the last one before
/// overwriting it or calling out, and must not read a further argument.
fn matches_arity(ix: &Index<'_>, f: &Func<'_>, count: usize) -> bool {
    let stack = stack_arity(ix, f);
    match ix.isa {
        Isa::X86_64 { win64: true } => stack == (count > 4).then_some(count),
        Isa::X86_64 { win64: false } if stack.is_none() => {
            let steps = f.steps();
            let reads = |i| {
                ix.isa
                    .arg(i)
                    .is_some_and(|r| reads_before_writing(ix.isa, Some(ix.image), &steps, r))
            };
            reads(count - 1) && !(count..6).any(reads)
        }
        _ => false,
    }
}

fn check_arity(ix: &Index<'_>, func: usize, want: usize, what: &str) -> Found<()> {
    if matches_arity(ix, &ix.func(func)?, want) {
        Ok(())
    } else {
        Err(format!(
            "the {what} {func:#x} does not match {want} arguments"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        image::Format,
        index::{
            op,
            test_image::{BASE, image},
        },
    };

    const SYSV: Isa = Isa::X86_64 { win64: false };
    const WIN64: Isa = Isa::X86_64 { win64: true };

    fn steps(bytes: &[u8]) -> Vec<Step> {
        op::decode(
            &image(Format::Elf, bytes.to_vec()),
            SYSV,
            BASE,
            BASE + bytes.len(),
        )
    }

    #[test]
    fn the_link_in_r8_must_reach_the_call() {
        // mov qword [r8], 6; mov rdi, r13
        let mut link = vec![0x49, 0xc7, 0, 6, 0, 0, 0, 0x4c, 0x89, 0xef];
        assert!(links_user(SYSV, &steps(&link)));
        assert!(!links_user(WIN64, &steps(&link)));
        link[3] = 7; // @everyone
        assert!(!links_user(SYSV, &steps(&link)));
        link[3] = 6;
        link.extend([0x45, 0x31, 0xc0]); // xor r8d, r8d
        assert!(!links_user(SYSV, &steps(&link)));
    }

    #[test]
    fn win64_still_passes_the_link_on_the_stack() {
        let link = steps(&[
            0x48, 0xc7, 0x43, 0x10, 6, 0, 0, 0, // mov qword [rbx+16], 6
            0x48, 0x8d, 0x43, 0x10, // lea rax, [rbx+16]
            0x48, 0x89, 0x44, 0x24, 0x20, // mov [rsp+32], rax
        ]);
        assert!(links_user(WIN64, &link));
        assert!(!links_user(SYSV, &link));
        assert!(!links_user(WIN64, &link[..2]));
    }
}
