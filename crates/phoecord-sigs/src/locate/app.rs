//! The root view's render, `DiscordApp::render`, found by what it draws.
//!
//! The view-type route ([`super::views::view_render`]) finds a view's render from the closure
//! that renders its entity. On arm64 that route does not reach `DiscordApp` (its render closure
//! is loaded by a function that does not name the type), so the root view is found by its own
//! contents: the one large function that gives the "Try Again" button of the connection error
//! the id `main-app-retry`, and that calls the function drawing the "Build expired" banner.
//! The root view is the one thing the PhoeCord overlay (toasts) and the theme's background
//! picture draw on.

use crate::{Found, index::Index};

/// A render is longer than this; the helpers around it are not.
const RENDER_MIN: usize = 0x400;

/// `DiscordApp::render`'s entry, an RVA once the caller adds the image base.
///
/// It is the only function that loads `main-app-retry`, it has one caller (the closure that
/// renders the entity), and it calls a function that loads `Build expired`.
pub fn app_render(ix: &Index<'_>) -> Found<usize> {
    let retry = ix.literal(b"main-app-retry");
    let expired = ix.literal(b"Build expired");
    let mut found = Vec::new();
    for render in retry.iter() {
        if render.size() < RENDER_MIN || render.callers().iter().count() != 1 {
            continue;
        }
        let banner = render
            .calls()
            .into_iter()
            .any(|callee| expired.iter().any(|func| func.start == callee));
        if banner {
            found.push(render.start);
        }
    }
    crate::only(
        found,
        "DiscordApp render (main-app-retry and the build expired banner)",
    )
}
