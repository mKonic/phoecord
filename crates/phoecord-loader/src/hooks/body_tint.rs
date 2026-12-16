//! MessageLogger's red text (`deleteStyle = "text"`) where the client takes the body text's
//! colour: an inline hook on the message body's builder.
//!
//! Ported from Sunbird's message body tint (`runtime-desktop/src/accessories.rs`,
//! `install_body_tint` / `tinting_body`; github.com/sunbird-tools/sunbird, EUPL-1.2), which its
//! `message-logger` plugin draws deleted messages in red with. `MessageRow::render` calls the
//! body's builder (`build_message_body(&message, &mut config, ..)`, sigs'
//! `locate::message::message_body`) with a config on its own stack; the config keeps the body
//! text's colours as `0xRRGGBBAA` words (`row_colors`), the body text's own at `+0`. The builder
//! bakes it into the text it lays out, so a colour written onto the body's `Div`s afterwards loses
//! to it (the text stayed white live on Stable 2.0.101321, 2026-12-13). For a deleted message the
//! hook puts the red into that word while the builder runs and puts the client's colour back
//! after. Links, mentions and code keep their own
//! colours (they are not the body's default text colour), as in Sunbird.
//!
//! Windows x64 and Linux (System V) alike; the same layout was decoded on both. On Stable
//! 2.0.101321 the builder is the one function `MessageRow::render` calls with the
//! config (the message id at `+0x1f8`, the colours at `config + 0xd0`), and the caller fills the
//! colours by copying 0x48 bytes (18 colours) out of a theme global.
//!
//! Sunbird also writes `+0x34`, which it calls the colour of a message still sending. On Stable
//! 2.0.101321 it is not a text colour: the row's background helper (called through the builder
//! with the colours, the message's flags and the row's state) takes `+0x34` as the fill it falls
//! back to (`+0x8` for a message flagged at `+0x261`, `+0x20`/`+0x2c` for the other states,
//! `+0x38`/`+0x40` for a gradient), which is the hover background: written red, a hovered deleted
//! row turned solid red over its red text (live, 2026-12-13). So only `+0` is written ([`TEXT`]),
//! and every background word keeps the client's colour.
//!
//! Nothing but the config the builder is handed is written, at offsets decoded from this image,
//! and only when the default colour read there is not a transparent one.
//!
//! The same builder builds the message's header (its name producer and name calls are called
//! from it), so the hook also tells [`super::header_nodes`] which message is being built, its
//! author read off the message ([`super::header_nodes::message_at`]): IrcColors, the pronouns
//! and the header marks on 2.0.x. The hook is then in without MessageLogger's red text, which is
//! [`prepare`]'s `red` (`None`: nothing is written).

/// The body text's colour in `row_colors`.
pub const TEXT: usize = 0;

/// The row's hover fill in `row_colors` (Sunbird's `ROW_COLORS_MUTED_DELTA`), never written.
pub const HOVER_FILL: usize = 0x34;

/// Sunbird's red as GPUI packs a colour, `0xRRGGBBAA`.
pub const RED_RGBA: u32 = rgba(phoecord_plugins::message_logger::RED);

/// A `0xAARRGGBB` colour (`0x00RRGGBB` taken as opaque) as GPUI's `0xRRGGBBAA`.
pub const fn rgba(argb: u32) -> u32 {
    let a = (argb >> 24) & 0xFF;
    let a = if a == 0 && argb != 0 { 0xFF } else { a };
    ((argb & 0x00FF_FFFF) << 8) | a
}

/// Where the builder's arguments keep what the hook reads and writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    /// The message id in the message (the first argument).
    pub message_id: usize,
    /// The body text's colours in the config (the second argument).
    pub row_colors: usize,
}

/// Runs `build` with the body text in `color` when `red(id)` says the message is drawn in red,
/// and puts the config's colour back after.
///
/// # Safety
/// `message` and `config` must be the builder's live arguments, `message + layout.message_id`
/// 8 readable bytes and `config + layout.row_colors + TEXT + 4` writable (the layout
/// decoded from this image's builder).
pub unsafe fn tinting<R>(
    message: *const u8,
    config: *mut u8,
    layout: Layout,
    color: u32,
    red: impl FnOnce(u64) -> bool,
    build: impl FnOnce() -> R,
) -> R {
    if message.is_null() || config.is_null() {
        return build();
    }
    // SAFETY: what the caller promises.
    let id = unsafe {
        message
            .add(layout.message_id)
            .cast::<u64>()
            .read_unaligned()
    };
    if id == 0 || !red(id) {
        return build();
    }
    // SAFETY: what the caller promises; the word is the config's own, put back below.
    unsafe {
        let text = config.add(layout.row_colors + TEXT).cast::<u32>();
        let saved = text.read_unaligned();
        // A text colour the client draws with is not transparent: anything else is not the
        // block this hook was written against, and is left alone.
        if saved & 0xFF == 0 {
            return build();
        }
        text.write_unaligned(color);
        let out = build();
        text.write_unaligned(saved);
        out
    }
}

#[cfg(all(any(windows, target_os = "linux"), target_arch = "x86_64"))]
pub use install::prepare;

#[cfg(all(any(windows, target_os = "linux"), target_arch = "x86_64"))]
mod install {
    use super::*;
    use crate::hook::{HookError, HookSet};
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// What the builder hands back: `rax` on Windows x64 (a larger value goes through a pointer
    /// argument), and `rax:rdx` on System V, where a two-word value comes back in both, so both
    /// are passed back as they were.
    #[cfg(windows)]
    type Ret = usize;
    /// Two integer words: System V returns this `repr(C)` pair in `rax:rdx`, as it would a
    /// `u128`, which `improper_ctypes` refuses in an `extern` fn on Rust 1.88 (the MSRV).
    #[cfg(target_os = "linux")]
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Ret(u64, u64);

    /// The builder takes the message and the config, then up to five more words (Sunbird passes
    /// seven), on Windows x64 and on System V alike (the locator reads its first two arguments
    /// per ABI). Twelve words are passed on; the spare ones are the caller's own stack (or, on
    /// System V, registers the builder does not read), which the builder never looks at.
    type BuildFn = unsafe extern "C-unwind" fn(
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
    ) -> Ret;

    type Red = Box<dyn Fn(u64) -> bool + Send + Sync>;

    static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
    static STATE: OnceLock<(Layout, Option<Red>)> = OnceLock::new();

    /// Prepares the hook over the body builder at `target`; the caller installs the set. `red`
    /// says whether a message's body is drawn in red (`None`: the hook only names the message
    /// to the header hooks).
    ///
    /// # Safety
    /// `target` must be the entry of the message body builder located in this image, `layout`
    /// decoded from it.
    pub unsafe fn prepare(
        set: &mut HookSet,
        target: usize,
        layout: Layout,
        red: Option<Red>,
    ) -> Result<(), HookError> {
        if STATE.set((layout, red)).is_err() {
            return Ok(());
        }
        // SAFETY: what the caller promises; the detour has the target's ABI.
        let hook = unsafe { set.add(target as *const (), detour as BuildFn as *const ()) }?;
        ORIGINAL.store(hook.original() as usize, Ordering::Release);
        Ok(())
    }

    unsafe extern "C-unwind" fn detour(
        message: usize,
        config: usize,
        c: usize,
        d: usize,
        e: usize,
        f: usize,
        g: usize,
        h: usize,
        i: usize,
        j: usize,
        k: usize,
        l: usize,
    ) -> Ret {
        // SAFETY: stored before the hook was enabled, so it is the trampoline.
        let original: BuildFn = unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
        // SAFETY: the client's own arguments, unchanged.
        let build = || unsafe { original(message, config, c, d, e, f, g, h, i, j, k, l) };
        let Some((layout, red)) = STATE.get() else {
            return build();
        };
        let tinted = || {
            let Some(red) = red else {
                return build();
            };
            // A panic must not reach the client: asking is done before the build, outside of it.
            let red = |id| {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| red(id))).unwrap_or(false)
            };
            // SAFETY: the builder's own first two arguments, at offsets decoded from this
            // image's builder.
            unsafe {
                tinting(
                    message as *const u8,
                    config as *mut u8,
                    *layout,
                    RED_RGBA,
                    red,
                    build,
                )
            }
        };
        // The header is built inside: its hooks learn which message (read failures leave it
        // out; nothing is written). A panic here must not reach the client either.
        let memory = crate::hooks::ProcessMemory;
        let message =
            std::panic::catch_unwind(|| crate::hooks::header_nodes::message_at(&memory, message))
                .ok()
                .flatten();
        match message {
            Some(message) => crate::hooks::header_nodes::building(message, tinted),
            None => tinted(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAYOUT: Layout = Layout {
        message_id: 0x10,
        row_colors: 0x20,
    };
    const ID: u64 = 1_576_002_719_922_262_037;
    const WHITE: u32 = 0xDBDE_E1FF;
    const GREY: u32 = 0x8080_80FF;

    /// Runs the hook on a message `id` and a config with the client's text colour and hover
    /// fill; what the build saw and what the config holds after.
    fn run(id: u64, red: bool) -> ([u32; 2], [u32; 2]) {
        let mut message = [0u8; 0x18];
        message[0x10..].copy_from_slice(&id.to_le_bytes());
        let mut config = [0u8; 0x20 + HOVER_FILL + 4];
        let word = |c: &[u8], at: usize| u32::from_le_bytes(c[at..at + 4].try_into().unwrap());
        config[0x20..0x24].copy_from_slice(&WHITE.to_le_bytes());
        config[0x20 + HOVER_FILL..].copy_from_slice(&GREY.to_le_bytes());
        let ptr = config.as_mut_ptr();
        // SAFETY: buffers of the sizes the layout asks for; the build reads the live config.
        let seen = unsafe {
            tinting(
                message.as_ptr(),
                ptr,
                LAYOUT,
                RED_RGBA,
                |asked| {
                    assert_eq!(asked, ID);
                    red
                },
                || {
                    let c = std::slice::from_raw_parts(ptr, 0x20 + HOVER_FILL + 4);
                    [word(c, 0x20), word(c, 0x20 + HOVER_FILL)]
                },
            )
        };
        (
            seen,
            [word(&config, 0x20), word(&config, 0x20 + HOVER_FILL)],
        )
    }

    #[test]
    fn a_deleted_message_is_built_with_red_text_only_and_the_colour_goes_back() {
        // The hover fill keeps the client's colour while the body is built, too.
        assert_eq!(run(ID, true), ([RED_RGBA, GREY], [WHITE, GREY]));
    }

    #[test]
    fn other_messages_keep_the_clients_colours() {
        assert_eq!(run(ID, false), ([WHITE, GREY], [WHITE, GREY]));
    }

    #[test]
    fn a_block_without_a_visible_text_colour_is_left_alone() {
        let mut message = [0u8; 0x18];
        message[0x10..].copy_from_slice(&ID.to_le_bytes());
        let mut config = [0u8; 0x20 + HOVER_FILL + 4];
        // SAFETY: buffers of the sizes the layout asks for.
        unsafe {
            tinting(
                message.as_ptr(),
                config.as_mut_ptr(),
                LAYOUT,
                RED_RGBA,
                |_| true,
                || (),
            )
        };
        assert!(config.iter().all(|&b| b == 0));
    }

    #[test]
    fn sunbirds_red_packs_as_gpui_takes_it() {
        assert_eq!(RED_RGBA, 0xF23F_43FF);
        assert_eq!(rgba(0x00F2_3F43), 0xF23F_43FF);
        assert_eq!(rgba(0x8058_65F2), 0x5865_F280);
    }
}
