//! MentionAvatars (task P.36): a user's avatar beside their @mention in messages.
//!
//! The chat model's markup walk (`phoecord_sigs::locate::mention_avatars`, read on Stable
//! 2.0.101321) turns a message's markup into text runs. A user mention becomes one run, `@name`,
//! pushed with `run(builder, text, len, style, link)`, whose link is `{kind: 6, id: user}` (0x40
//! bytes). A custom emoji becomes an inline item pushed with `inline(builder, item, style)`: the
//! 0x48-byte item is `{u64::MAX, name: String, id, animated: u8}`, which the walk moves into the
//! builder with the object replacement character in the text. The row's render draws such an
//! item as a picture from the custom emoji URL `url(out, media, id, animated, options) -> out`.
//!
//! The run detour pushes, before a user mention's run, an inline item of that kind whose id is
//! the user's (an empty name, animated, so it is drawn from `url`), with the mention's own style,
//! and notes the id ([`Avatars::show`]). The URL detour lets the original build its `String`, then
//! puts the avatar URL in its place for a noted id ([`Avatars::shown_url`]); every other id, a real
//! emoji's, keeps its URL. Snowflakes are unique across Discord, so a user id is never an emoji's.
//!
//! Checked live on Stable 2.0.101652 (proxy launch): the user's avatar is drawn before the
//! mention, real custom emoji keep their pictures. Not checked: what copying such a message's
//! text gives, and clicking the avatar. Off until `[plugins.mention_avatars] enabled = true`. Read when the client starts: a
//! change needs a client restart.

use phoecord_transport::config::Config;

/// The plugin's table in `config.toml`.
pub const ID: &str = "mention_avatars";

/// A user mention's link kind (`phoecord_sigs::locate::mention_avatars::USER_LINK`).
pub const USER_LINK: u64 = 6;

/// The bytes of an inline item.
pub const ITEM: usize = 0x48;

/// Whether the user switched it on.
pub fn wanted(cfg: &Config) -> bool {
    cfg.is_enabled(ID)
}

/// The user a run's link names, if it is a user mention's `{kind, id}`.
pub fn user_of(kind: u64, id: u64) -> Option<u64> {
    (kind == USER_LINK && id != 0).then_some(id)
}

/// The inline item of a custom emoji whose id is `user`: the custom-emoji niche (`u64::MAX`), an
/// empty name (`String { cap: 0, ptr: dangling 1, len: 0 }`, nothing to free), the id, animated.
pub fn avatar_item(user: u64) -> [u8; ITEM] {
    let mut item = [0u8; ITEM];
    let words: [u64; 5] = [u64::MAX, 0, 1, 0, user];
    for (slot, word) in item.as_chunks_mut::<8>().0.iter_mut().zip(words) {
        *slot = word.to_le_bytes();
    }
    item[0x28] = 1;
    item
}

#[cfg(all(native_hooks, target_arch = "x86_64"))]
pub use install::{Fns, attach, installed, prepare, prepare_configured};

#[cfg(all(native_hooks, target_arch = "x86_64"))]
mod install {
    use super::{ITEM, avatar_item, user_of};
    use crate::hook::{HookError, HookSet};
    use crate::hooks::ProcessMemory;
    #[cfg(windows)]
    use crate::hooks::abi::Memory;
    use crate::hooks::client_string::{put_string, read_frame};
    use crate::hooks::guard::{Breaker, LogFn};
    use crate::log::Logger;
    use phoecord_plugins::mention_avatars::{Avatars, shared_avatars};
    use phoecord_sigs::locate::mention_avatars::MentionAvatars;
    use phoecord_transport::config::{Config, Paths};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, OnceLock};

    /// `run(builder, text, len, style, link)`.
    type RunFn =
        unsafe extern "C-unwind" fn(*mut u8, *const u8, usize, *const u8, *const u8) -> usize;
    /// `inline(builder, item, style)`, moving the item.
    type InlineFn = unsafe extern "C-unwind" fn(*mut u8, *const u8, *const u8);
    /// `url(out, media, id, animated, options) -> out`.
    type UrlFn =
        unsafe extern "C-unwind" fn(*mut usize, *const u8, u64, u8, *const u8) -> *mut usize;

    /// The client's functions, as addresses in this process.
    #[derive(Clone, Copy, Debug)]
    pub struct Fns {
        pub inline: usize,
        /// `__rust_alloc` and `__rust_dealloc`.
        pub allocator: (usize, usize),
    }

    struct State {
        model: Arc<Avatars>,
        fns: Fns,
        log: LogFn,
        breaker: Breaker,
    }

    static STATE: OnceLock<State> = OnceLock::new();
    static RUN: AtomicUsize = AtomicUsize::new(0);
    static URL: AtomicUsize = AtomicUsize::new(0);
    static REFUSED: AtomicBool = AtomicBool::new(false);

    /// A buffer with the alignment the client's values have.
    #[repr(C, align(16))]
    struct Buf([u8; ITEM]);

    /// Add both hooks to the caller's set. Linux installs them alongside the other UI hooks.
    /// Call [`installed`] only after the set has been installed successfully.
    ///
    /// # Safety
    /// `scan` must describe the running client mapped at `base`.
    pub unsafe fn prepare_configured(
        log: &Logger,
        set: &mut HookSet,
        scan: &crate::found::Scan<'_>,
        base: usize,
    ) -> Option<MentionAvatars> {
        let id = super::ID;
        if crate::hooks::skip::skipped(id)
            || !Config::load(&Paths::resolve().config).is_ok_and(|cfg| super::wanted(&cfg))
        {
            return None;
        }
        let m = match scan.structural.map(|s| &s.targets.mention_avatars) {
            Some(Ok(m)) => *m,
            Some(Err(e)) => {
                log.log(&format!("{id}: off ({e})"));
                return None;
            }
            None => {
                log.log(&format!("{id}: off (no structural locators on this build)"));
                return None;
            }
        };
        let allocator = match scan.allocator() {
            Ok(found) => found,
            Err(e) => {
                log.log(&format!("{id}: off (no allocator: {e})"));
                return None;
            }
        };
        let fns = Fns {
            inline: base + m.inline_push,
            allocator: (
                base + allocator.rva as usize,
                base + allocator.target.dealloc_rva as usize,
            ),
        };
        let hook_log: LogFn = Arc::new(|line| Logger::from_env().log(line));
        if !attach(fns, shared_avatars(), hook_log) {
            return None;
        }
        let before = set.len();
        // SAFETY: the structural locator identified both entries and checked their arguments;
        // `attach` has the matching inline push and allocator in this image.
        if let Err(e) = unsafe { prepare(set, base + m.run_push, base + m.emoji_url) } {
            let _ = set.roll_back(before);
            log.log(&format!("{id}: not installed ({e})"));
            return None;
        }
        Some(m)
    }

    /// Report success only after both hooks went in.
    pub fn installed(log: &Logger, m: MentionAvatars) {
        shared_avatars().mark_hooked();
        if crate::worker::in_process().is_none() {
            super::history::start(log);
        }
        log.log(&format!(
            "{}: patched (run push {:#x}, {} user runs, inline push {:#x}, emoji URL {:#x})",
            super::ID,
            m.run_push,
            m.user_runs,
            m.inline_push,
            m.emoji_url
        ));
    }

    /// Gives the detours what they need. The first call wins; returns whether this was it.
    pub fn attach(fns: Fns, model: Arc<Avatars>, log: LogFn) -> bool {
        STATE
            .set(State {
                model,
                fns,
                log,
                breaker: Breaker::new(super::ID),
            })
            .is_ok()
    }

    /// Prepares the run and URL detours (not active until the set is installed).
    ///
    /// # Safety
    /// [`attach`] was called with the client's inline push and allocator shims; `run` and `url`
    /// are the run push and the custom emoji URL the structural locator found in this image,
    /// checked for their arguments.
    pub unsafe fn prepare(set: &mut HookSet, run: usize, url: usize) -> Result<(), HookError> {
        if URL.load(Ordering::Acquire) != 0 || RUN.load(Ordering::Acquire) != 0 {
            return Err(HookError::Detour("already prepared".into()));
        }
        // The URL detour first: alone (the run's add failing, the set installed later by another
        // hook) it swaps nothing, as no id is noted. Each original is stored right after its add,
        // before any install, so a detour never runs without it.
        // SAFETY: forwarded from the caller's contract; each detour has the signature and ABI of
        // the function it covers and passes every argument on.
        let url_hook = unsafe { set.add(url as *const (), url_detour as UrlFn as *const ()) }?;
        URL.store(url_hook.original() as usize, Ordering::Release);
        // SAFETY: as above.
        let run_hook = unsafe { set.add(run as *const (), run_detour as RunFn as *const ()) }?;
        RUN.store(run_hook.original() as usize, Ordering::Release);
        Ok(())
    }

    unsafe extern "C-unwind" fn run_detour(
        builder: *mut u8,
        text: *const u8,
        len: usize,
        style: *const u8,
        link: *const u8,
    ) -> usize {
        if let Some(state) = STATE.get() {
            state.breaker.guard(
                &state.log,
                || (),
                || {
                    let at = link as usize;
                    let (Some(kind), Some(id)) =
                        (ProcessMemory.word(at), ProcessMemory.word(at + 8))
                    else {
                        return;
                    };
                    let Some(user) = user_of(kind as u64, id as u64) else {
                        return;
                    };
                    state.model.show(user);
                    let item = Buf(avatar_item(user));
                    // SAFETY: the client's inline push for this builder type (the walk calls both
                    // on the same builder); the item is a custom emoji's, owning nothing, moved
                    // by the push; `style` is the run's, which both pushes only read.
                    unsafe {
                        let inline: InlineFn = std::mem::transmute(state.fns.inline);
                        inline(builder, item.0.as_ptr(), style);
                    }
                },
            );
        }
        // SAFETY: the trampoline of the run push, stored before the detour was enabled, with the
        // client's own arguments.
        unsafe {
            let original: RunFn = std::mem::transmute(RUN.load(Ordering::Acquire));
            original(builder, text, len, style, link)
        }
    }

    unsafe extern "C-unwind" fn url_detour(
        out: *mut usize,
        media: *const u8,
        id: u64,
        animated: u8,
        options: *const u8,
    ) -> *mut usize {
        // SAFETY: the trampoline of the URL builder, stored before the detour was enabled, with
        // the client's own arguments.
        let returned = unsafe {
            let original: UrlFn = std::mem::transmute(URL.load(Ordering::Acquire));
            original(out, media, id, animated, options)
        };
        replace(out as usize, id);
        returned
    }

    /// Puts `id`'s avatar URL into the `String` at `out`, when `id` is a mention's avatar.
    fn replace(out: usize, id: u64) {
        let Some(state) = STATE.get() else { return };
        state.breaker.guard(
            &state.log,
            || (),
            || {
                let Some(url) = state.model.shown_url(id) else {
                    return;
                };
                let Some((cap, ptr, _)) = read_frame(&ProcessMemory, out) else {
                    return;
                };
                let (alloc, dealloc) = state.fns.allocator;
                // SAFETY: the client's allocator shims (`attach`); `out` is the `String` the
                // original just wrote, owned by its caller; the URL is never empty.
                let put = unsafe { put_string(alloc, dealloc, out, cap, ptr, url.as_bytes()) };
                if !put && !REFUSED.swap(true, Ordering::Relaxed) {
                    (state.log)(&format!(
                        "{}: the client's allocator refused a URL; the emoji's is kept",
                        super::ID
                    ));
                }
            },
        );
    }
}

#[cfg(all(native_hooks, target_arch = "x86_64"))]
mod history;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_user_link_names_a_user() {
        assert_eq!(user_of(6, 42), Some(42));
        assert_eq!(user_of(7, 42), None, "@everyone");
        assert_eq!(user_of(3, 42), None);
        assert_eq!(user_of(6, 0), None);
    }

    #[test]
    fn the_item_is_an_animated_custom_emoji_with_the_user_id_and_no_name() {
        let item = avatar_item(0x1122_3344_5566_7788);
        let word = |at: usize| u64::from_le_bytes(item[at..at + 8].try_into().unwrap());
        assert_eq!(word(0), u64::MAX, "the custom emoji niche");
        assert_eq!(
            (word(8), word(0x10), word(0x18)),
            (0, 1, 0),
            "an empty String"
        );
        assert_eq!(word(0x20), 0x1122_3344_5566_7788);
        assert_eq!(item[0x28], 1);
        assert!(item[0x29..].iter().all(|&b| b == 0));
    }
}
