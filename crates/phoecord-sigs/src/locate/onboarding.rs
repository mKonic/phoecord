//! The two 3-second waits of a server's onboarding page, which NoOnboardingDelay
//! cuts to nothing.
//!
//! Each is an async block in `nav/member/onboarding.rs` that awaits a
//! `Duration::from_secs(3)` timer and then updates the page (Vencord's
//! NoOnboardingDelay turns the web client's `3e3` delay into `0`). The timer
//! helper answers ready at once for a zero duration. The patch changes just
//! the low byte of the seconds argument, `push 3` on Win64 and `mov edx, 3`
//! on Linux x86-64.

use crate::{
    Found,
    image::Format,
    index::{Index, Isa, Op, Step, Value},
    locate::CodePatch,
};

/// `Index::source` matches `/` against either path separator.
const SOURCE: &str = "nav/member/onboarding.rs";

/// `push 3; pop r8; xor r9d, r9d; call rel32`: a 3-second `Duration` handed to
/// the timer helper. The `3` is the byte at offset 1.
const WAIT: [u8; 8] = [0x6A, 0x03, 0x41, 0x58, 0x45, 0x31, 0xC9, 0xE8];

/// `test r8, r8`.
const TESTS_SECS: [u8; 3] = [0x4D, 0x85, 0xC0];

/// `test rdx, rdx; sete al; test ecx, ecx; sete dil; test al, dil; je ...`:
/// the helper skips scheduling only when both seconds and nanos are zero.
const SYSV_ZERO: &[u8] = &[
    0x48, 0x85, 0xd2, 0x0f, 0x94, 0xc0, 0x85, 0xc9, 0x40, 0x0f, 0x94, 0xc7, 0x40, 0x84, 0xf8, 0x74,
];

/// Both three-second waits made immediate, in address order.
pub fn delay_patches(ix: &Index<'_>) -> Found<[CodePatch; 2]> {
    let (head_len, zero_test): (usize, &[u8]) = match (ix.isa, ix.image.format) {
        (Isa::X86_64 { win64: true }, _) => (16, &TESTS_SECS),
        (Isa::X86_64 { win64: false }, Format::Elf) => (32, SYSV_ZERO),
        _ => return Err("the onboarding delay needs Windows or Linux x86-64".into()),
    };
    let mut sites = Vec::new();
    for func in ix.source(SOURCE).iter() {
        if ix.isa == (Isa::X86_64 { win64: false }) {
            sites.extend(sysv_waits(ix, &func.steps()));
        } else if let Some(code) = ix.image.read(func.start, func.end - func.start) {
            sites.extend(waits(code, func.start));
        }
    }
    patches(ix, sites, head_len, zero_test)
}

fn patches(
    ix: &Index<'_>,
    mut sites: Vec<(usize, usize)>,
    head_len: usize,
    zero_test: &[u8],
) -> Found<[CodePatch; 2]> {
    sites.sort_unstable();
    sites.dedup();
    let [(first, timer), (second, other)] = sites[..] else {
        return Err(format!(
            "onboarding page: {} 3-second waits, not 2",
            sites.len()
        ));
    };
    if timer != other {
        return Err(format!(
            "onboarding waits call two helpers ({timer:#x}, {other:#x})"
        ));
    }
    let head = ix
        .image
        .read(timer, head_len)
        .ok_or_else(|| format!("timer helper {timer:#x} is unmapped"))?;
    if memchr::memmem::find(head, zero_test).is_none() {
        return Err(format!(
            "timer helper {timer:#x} does not test the duration first"
        ));
    }
    Ok([
        CodePatch::at(ix, first + 1, &[0])?,
        CodePatch::at(ix, second + 1, &[0])?,
    ])
}

/// Linux Stable 2.0.101652: `mov edx, 3; xor ecx, ecx`, two spills, then the
/// timer via the GOT. Only accept stack stores between the arguments and
/// the resolved call. Check the encoding as the patch writes at `at + 1`.
fn sysv_waits(ix: &Index<'_>, steps: &[Step]) -> Vec<(usize, usize)> {
    steps
        .windows(5)
        .filter_map(|w| {
            let Op::Call(timer) = w[4].op else {
                return None;
            };
            let spill = |s: &Step| {
                matches!(
                    s.op,
                    Op::Store {
                        base: 4,
                        value: Value::Reg(_),
                        size: 8,
                        ..
                    }
                )
            };
            (ix.image.read(w[0].at, 5)? == [0xba, 3, 0, 0, 0]
                && w[0].len == 5
                && w[1].op == Op::Imm { reg: 1, value: 0 }
                && w[2..4].iter().all(spill))
            .then_some((w[0].at, timer))
        })
        .collect()
}

/// Each 3-second wait in `code`, which starts at `start`: its address and the helper it calls.
fn waits(code: &[u8], start: usize) -> Vec<(usize, usize)> {
    memchr::memmem::find_iter(code, &WAIT)
        .filter_map(|at| {
            let rel = code.get(at + WAIT.len()..at + WAIT.len() + 4)?;
            let rel = i32::from_le_bytes(rel.try_into().ok()?);
            let next = start + at + WAIT.len() + 4;
            Some((start + at, next.wrapping_add_signed(rel as isize)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(rel: i32) -> Vec<u8> {
        let mut code = WAIT.to_vec();
        code.extend(rel.to_le_bytes());
        code
    }

    #[test]
    fn a_wait_is_found_with_the_helper_it_calls() {
        let mut code = vec![0x90; 4];
        code.extend(wait(0x100));
        code.extend([0x90; 3]);
        code.extend(wait(-0x20));
        let start = 0x1000;
        let first = start + 4;
        let second = first + 12 + 3;
        assert_eq!(
            waits(&code, start),
            vec![(first, first + 12 + 0x100), (second, second + 12 - 0x20)]
        );
    }

    #[test]
    fn other_durations_and_a_cut_call_are_no_wait() {
        let mut two = wait(0);
        two[1] = 2;
        assert!(waits(&two, 0).is_empty());
        let mut nanos = wait(0);
        nanos[5] = 0x33;
        assert!(waits(&nanos, 0).is_empty());
        let cut = &wait(0)[..10];
        assert!(waits(cut, 0).is_empty());
    }

    #[test]
    fn linux_requires_both_waits_and_the_same_zero_duration_helper() {
        use crate::index::{
            op,
            test_image::{BASE, image},
        };
        let mut code = Vec::new();
        let timer = BASE + 0x80;
        for offset in [0x18, 0x10] {
            code.extend([0xba, 3, 0, 0, 0, 0x31, 0xc9]); // seconds and nanos
            code.extend([0x4c, 0x89, 0x6c, 0x24, 8, 0x48, 0x89, 0x6c, 0x24, offset]);
            code.push(0xe8);
            code.extend(((timer - BASE - code.len() - 4) as i32).to_le_bytes());
        }
        let end = BASE + code.len();
        code.resize(0x80, 0x90);
        code.extend(SYSV_ZERO);
        code.resize(0xa0, 0x90);
        let check = |bytes: Vec<u8>| {
            let img = image(Format::Elf, bytes);
            let isa = Isa::X86_64 { win64: false };
            let ix = Index::new(&img, isa);
            let steps = op::decode(&img, isa, BASE, end);
            patches(&ix, sysv_waits(&ix, &steps), 32, SYSV_ZERO)
        };
        let pair = check(code.clone()).unwrap();
        assert_eq!(pair.map(|p| p.site), [BASE + 1, BASE + 23]);
        assert!(
            pair.iter()
                .all(|p| p.len == 1 && p.shipped[0] == 3 && p.patched[0] == 0)
        );
        for at in [1, 6, 9, 18, 0x80] {
            let mut wrong = code.clone();
            wrong[at] ^= 1;
            assert!(check(wrong).is_err(), "byte {at}");
        }
    }
}
