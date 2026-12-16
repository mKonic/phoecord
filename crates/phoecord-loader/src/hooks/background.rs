//! The theme's background picture behind the client (task 3.1.4), through the view-render wrap
//! of 2.3.10 on `DiscordApp`'s render.
//!
//! After the root view's render, the content element at [`APP_CONTENT`] is put in a new root
//! with a `div` as large as it pinned **behind** it ([`Builders::underlay`]), holding the picture
//! at full size ([`Images::served_image`](crate::hooks::image::Images::served_image)). The
//! picture comes from the loader's loopback server ([`crate::theme::serve`]); [`set_url`] says
//! which one (the live reload of `theme.toml` calls it).
//!
//! The client's surfaces are opaque by default, so the picture shows only where the theme makes
//! their background tokens translucent (alpha inside the app blends, checked live on 0.1.0.2208,
//! `phoecord-recon` "3.1.4 prep"). Blur and brightness are baked into the file by the setup's
//! "Save to PhoeCord": Phoenix cannot blur (docs/phase-3/ai/ledger.md, 3.1.4).
//!
//! The hook is registered before the overlay's and the modals', so their layers stay over the
//! picture and the content.
//!
//! **Not run on Phoenix yet:** whether the client's image loader takes the loopback URL and how
//! the picture fits (the element's default) are the first live probe of 3.1.4.

use crate::found::View;
use crate::hooks::abi::Memory;
use crate::hooks::element::{Builders, holds_element};
use crate::hooks::guard::LogFn;
use crate::hooks::image::Size;
use crate::hooks::overlay::APP_CONTENT;
use crate::hooks::view_wrap::{RenderCall, ViewHook, ViewHooks};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// The URL of the picture drawn now; `None`: nothing is drawn.
fn current() -> &'static Mutex<Option<Arc<str>>> {
    static CURRENT: Mutex<Option<Arc<str>>> = Mutex::new(None);
    &CURRENT
}

/// Draws the picture at `url` from the next frame on; `None` stops drawing it.
pub fn set_url(url: Option<&str>) {
    *current().lock().unwrap_or_else(PoisonError::into_inner) = url.map(Arc::from);
}

/// What the hook asks of the running client, on its UI thread during the root view's render.
pub trait BackgroundClient: Send + Sync + 'static {
    /// Draws the picture at `url` behind the element the client's render wrote.
    fn draw(&self, call: &RenderCall, url: &str);
}

/// The [`ViewHook`] of [`View::App`].
pub struct BackgroundHook<C> {
    client: C,
}

impl<C: BackgroundClient> ViewHook for BackgroundHook<C> {
    fn after(&self, call: &RenderCall) {
        let url = current()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(url) = url {
            self.client.draw(call, &url);
        }
    }
}

/// Registers the hook on [`View::App`]. Call it before the overlay and the modals register.
pub fn add<C: BackgroundClient>(hooks: &mut ViewHooks, client: C) {
    hooks.add(View::App, BackgroundHook { client });
}

/// The [`BackgroundClient`] of the running client: its element and image builders.
pub struct WrapClient<M> {
    builders: Builders,
    memory: M,
    log: LogFn,
    /// One line per kind of refusal, not one per frame.
    refused: AtomicBool,
}

impl<M: Memory + Send + Sync + 'static> WrapClient<M> {
    /// # Safety
    /// `builders` are the running client's, with styling, layout and images, and every
    /// [`RenderCall`] this client is given comes from the view-render wrap, after the root
    /// view's render, on the client's UI thread.
    pub unsafe fn new(builders: Builders, memory: M, log: LogFn) -> WrapClient<M> {
        WrapClient {
            builders,
            memory,
            log,
            refused: AtomicBool::new(false),
        }
    }

    fn refuse(&self, why: &str) {
        if !self.refused.swap(true, Ordering::Relaxed) {
            (self.log)(&format!("background: not drawn ({why})"));
        }
    }
}

impl<M: Memory + Send + Sync + 'static> BackgroundClient for WrapClient<M> {
    fn draw(&self, call: &RenderCall, url: &str) {
        let at = call.out + APP_CONTENT;
        // Nothing is built for an output that holds no element there: a picture built and not
        // used would only stay in the frame's arena.
        if !holds_element(&self.memory, at) {
            return self.refuse("the root view holds no element");
        }
        let Some(images) = self.builders.images else {
            return self.refuse("no image builders");
        };
        // SAFETY: the contract of `new`: this is the root view's render that just returned, on
        // the UI thread; the picture is used once, right here.
        let Some(image) = (unsafe { images.served_image_at(url, Size::Fill, call.cx) }) else {
            return self.refuse("not a URL of the loader's own server");
        };
        // SAFETY: as above.
        match unsafe { self.builders.underlay(&self.memory, at, &[image.element]) } {
            Ok(true) => {}
            Ok(false) => self.refuse("no styling"),
            Err(e) => self.refuse(&format!("{e:?}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Seen(Mutex<Vec<(usize, String)>>);

    impl BackgroundClient for Arc<Seen> {
        fn draw(&self, call: &RenderCall, url: &str) {
            self.0.lock().unwrap().push((call.out, url.to_string()));
        }
    }

    fn call() -> RenderCall {
        RenderCall {
            view: View::App,
            out: 0x100,
            state: 0x200,
            window: 0x300,
            cx: 0x400,
        }
    }

    /// One test: the URL is process-wide.
    #[test]
    fn draws_only_while_a_picture_is_set() {
        let seen = Arc::new(Seen::default());
        let mut hooks = ViewHooks::new();
        add(&mut hooks, seen.clone());
        assert_eq!(hooks.views(), [View::App]);
        let hook = BackgroundHook {
            client: seen.clone(),
        };
        hook.after(&call());
        assert!(seen.0.lock().unwrap().is_empty());
        let url = "http://127.0.0.1:5000/phoecord/background/ab.png";
        set_url(Some(url));
        hook.after(&call());
        assert_eq!(*seen.0.lock().unwrap(), [(0x100, url.to_string())]);
        set_url(None);
        hook.after(&call());
        assert_eq!(seen.0.lock().unwrap().len(), 1);
    }
}
