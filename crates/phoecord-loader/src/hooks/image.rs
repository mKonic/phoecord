//! A picture from an `https` URL, as an element (2.4.12): built by the client's own functions,
//! never laid out by hand. ken's own RE, `phoecord-recon` `ken-static-2.4.12-image-2026-12-03.md`
//! (static, then live, 0.1.0.2208), gives the way the client builds one of its pictures:
//!
//! 1. `source(url, len)` makes the picture's source from a `&str`: a `SharedString` copy of the
//!    URL in the client's `ImageSource`, behind an `Rc` (the pointer is returned);
//! 2. `new(out, source, id, id_len)` writes the client's image element ([`IMAGE_SIZE`] bytes) into
//!    `out`: a `StyleRefinement::default()` at offset 0 (the very function
//!    [`crate::hooks::found::Scan::element_layout`] takes), its element id (a `&'static str`) and
//!    the source, which it takes;
//! 3. the size is written in that style, as the client's own `size_full()` does
//!    ([`crate::hooks::element`]'s width and height);
//! 4. `into_any(out, image)` moves the element into the frame's arena and leaves an `AnyElement`
//!    of four words, which is a [`Child::Ready`].
//!
//! The client loads and draws the picture as it does its own: a URL it cannot load stays an
//! empty box of the asked size. Only `https` URLs are taken. A build that moves the element's
//! fields misses the locator ([`crate::hooks::found::Scan::element_image`]): no images, nothing
//! built by guess.
//!
//! **Drawing it live is 2.5.1.** The field-by-field comparison with an element the client built
//! on 0.1.0.2208 is in the recon note.

use crate::hooks::element::{
    ANY_ELEMENT_WORDS, Child, PIXELS, RELATIVE, STYLE_HEIGHT, STYLE_WIDTH, Two, length_unset,
    set_length,
};

/// Size of the client's image element; its alignment is 8.
pub const IMAGE_SIZE: usize = 0x320;
/// The element id PhoeCord's pictures carry: a `&'static str`, as the client's are.
pub const IMAGE_ID: &str = "phoecord-image";
/// The longest URL taken.
pub const MAX_URL: usize = 2048;

/// `ImageSource` from a `&str`: the `Rc`'s pointer.
pub type SourceFn = unsafe extern "C-unwind" fn(usize, usize) -> usize;
/// The element's constructor: `(out, source, id, id_len)`.
pub type NewFn = unsafe extern "C-unwind" fn(usize, usize, usize, usize);

/// The client's functions a picture is built with.
#[derive(Clone, Copy)]
pub struct Images {
    pub source: SourceFn,
    pub new: NewFn,
    /// `into_any_element(out, image)`.
    pub into_any: Two,
    /// GPUI's `img(&str)` in place of the client's own image element, where that is not located
    /// (arm64): it takes the URL and loads it through the client's HTTP client.
    pub img: Option<ImgPicture>,
}

/// GPUI's `Img` builders, as functions of this process, called the x86-64 way
/// (`returns_through_slot`).
#[derive(Clone, Copy)]
pub struct ImgPicture {
    /// `img(out, ptr, len, cx)`.
    pub new: unsafe extern "C-unwind" fn(usize, usize, usize, usize),
    /// `Img::into_any_element(out, img)`.
    pub into_any: Two,
    /// `Img`'s size; at most [`IMG_ROOM`].
    pub size: usize,
    /// Where `Img` keeps its boxed `StyleRefinement`.
    pub style_box: usize,
}

/// Room for an `Img`.
pub const IMG_ROOM: usize = 0x1000;

#[repr(C, align(16))]
struct ImgSlot([u8; IMG_ROOM]);

/// How big a picture is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Size {
    /// As wide and as high as its parent (the client's `size_full()`).
    Fill,
    /// A box of this many pixels.
    Pixels { width: f32, height: f32 },
}

/// A built picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Image {
    /// The picture, a [`Child::Ready`]: use it once.
    pub element: Child,
    /// The asked size is on it. `false`: the element's size was not unset, so it was left as
    /// the client made it.
    pub sized: bool,
}

impl ImgPicture {
    /// The picture at `url`, `size` big.
    ///
    /// # Safety
    /// As [`Images::image`]; the functions are the client's `Img` builders.
    unsafe fn build(&self, url: &str, size: Size, cx: usize) -> Option<Image> {
        use crate::hooks::style::{Length, Style, write};
        if self.size > IMG_ROOM || self.style_box + 8 > self.size || cx == 0 {
            return None;
        }
        let (width, height) = match size {
            Size::Fill => (Length::Fraction(1.0), Length::Fraction(1.0)),
            Size::Pixels { width, height } => (Length::Px(width), Length::Px(height)),
        };
        let mut img = Box::new(ImgSlot([0; IMG_ROOM]));
        let at = img.0.as_mut_ptr() as usize;
        let mut out = [0usize; ANY_ELEMENT_WORDS];
        // SAFETY: the caller's contract; the `Img` is moved once, and its boxed style (made by
        // `img`) is written before it becomes an element.
        unsafe {
            (self.new)(at, url.as_ptr() as usize, url.len(), cx);
            let boxed = *((at + self.style_box) as *const usize);
            if boxed < 0x10000 {
                return None;
            }
            let style = Style {
                width: Some(width),
                height: Some(height),
                ..Style::default()
            };
            write(boxed as *mut u8, &style);
            (self.into_any)(out.as_mut_ptr() as usize, at);
        }
        Some(Image {
            element: Child::Ready(out),
            sized: true,
        })
    }
}

/// The element's buffer: [`IMAGE_SIZE`] bytes, aligned as the element.
#[repr(C, align(8))]
struct Buffer([u8; IMAGE_SIZE]);

/// Whether `url` is taken: `https`, not too long, with nothing a URL does not hold.
pub fn takes(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    !rest.is_empty()
        && url.len() <= MAX_URL
        && !url.bytes().any(|b| b.is_ascii_control() || b == b' ')
}

impl Images {
    /// The functions at these addresses.
    ///
    /// # Safety
    /// Each address must be the entry of that client function in this process.
    #[cfg(target_pointer_width = "64")]
    pub unsafe fn at(source: usize, new: usize, into_any: usize) -> Images {
        // SAFETY: forwarded from the caller's contract; a function pointer is one address.
        unsafe {
            Images {
                source: std::mem::transmute::<usize, SourceFn>(source),
                new: std::mem::transmute::<usize, NewFn>(new),
                into_any: std::mem::transmute::<usize, Two>(into_any),
                img: None,
            }
        }
    }

    /// Builders made of `img` alone: the client's image element is not used.
    pub fn from_img(img: ImgPicture) -> Images {
        unsafe extern "C-unwind" fn no_source(_: usize, _: usize) -> usize {
            0
        }
        unsafe extern "C-unwind" fn no_new(_: usize, _: usize, _: usize, _: usize) {}
        unsafe extern "C-unwind" fn no_any(_: usize, _: usize) {}
        Images {
            source: no_source,
            new: no_new,
            into_any: no_any,
            img: Some(img),
        }
    }

    /// The picture at `url`, `size` big; `None` when the URL is not taken ([`takes`]).
    ///
    /// # Safety
    /// Called on the client's UI thread during a draw, as the element builders are; the
    /// functions are the client's (located for this build).
    pub unsafe fn image(&self, url: &str, size: Size) -> Option<Image> {
        if !takes(url) {
            return None;
        }
        // SAFETY: forwarded.
        unsafe { self.build(url, size) }
    }

    /// The theme's background picture (3.1.4), from the loader's own loopback server
    /// ([`crate::theme::serve`]); `None` for any other URL. Kept apart from [`Images::image`],
    /// which plugins reach: they get `https` only, never a local address.
    ///
    /// # Safety
    /// As [`Images::image`].
    pub unsafe fn served_image(&self, url: &str, size: Size) -> Option<Image> {
        // SAFETY: forwarded.
        unsafe { self.served_image_at(url, size, 0) }
    }

    /// [`Images::served_image`] with the app (`cx`) `img` takes after the URL.
    ///
    /// # Safety
    /// As [`Images::image`]; `cx` is the client's `&mut App` of this draw.
    pub unsafe fn served_image_at(&self, url: &str, size: Size, cx: usize) -> Option<Image> {
        if !crate::theme::serve::is_served_url(url) {
            return None;
        }
        if let Some(img) = self.img {
            // SAFETY: forwarded.
            return unsafe { img.build(url, size, cx) };
        }
        // SAFETY: forwarded.
        unsafe { self.build(url, size) }
    }

    unsafe fn build(&self, url: &str, size: Size) -> Option<Image> {
        let (width, height) = match size {
            Size::Fill => ((RELATIVE, 1.0), (RELATIVE, 1.0)),
            Size::Pixels { width, height } => {
                if !(width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0) {
                    return None;
                }
                ((PIXELS, width), (PIXELS, height))
            }
        };
        let mut buffer = Buffer([0; IMAGE_SIZE]);
        let at = buffer.0.as_mut_ptr();
        let mut out = [0usize; ANY_ELEMENT_WORDS];
        // SAFETY: the caller's contract; `source` copies the URL, `new` fills the buffer and
        // takes the source, `into_any` moves the buffer's element out (the buffer is plain bytes
        // afterwards, nothing of it is dropped here).
        let sized = unsafe {
            let source = (self.source)(url.as_ptr() as usize, url.len());
            (self.new)(
                at as usize,
                source,
                IMAGE_ID.as_ptr() as usize,
                IMAGE_ID.len(),
            );
            let sized = length_unset(at, STYLE_WIDTH) && length_unset(at, STYLE_HEIGHT);
            if sized {
                set_length(at, STYLE_WIDTH, width.0, width.1);
                set_length(at, STYLE_HEIGHT, height.0, height.1);
            }
            (self.into_any)(out.as_mut_ptr() as usize, at as usize);
            sized
        };
        Some(Image {
            element: Child::Ready(out),
            sized,
        })
    }
}

#[cfg(test)]
pub(crate) mod stand_in {
    //! Functions with the image builders' calling convention that write down what they are given.

    use super::*;
    use std::cell::RefCell;

    /// Where the stand-in `new` puts the source, as the client's does.
    pub const SOURCE_AT: usize = 0x2e0;
    /// Where it puts the id's pointer and length.
    pub const ID_AT: usize = 0x2c8;

    #[derive(Debug, Default, PartialEq)]
    pub struct Seen {
        pub urls: Vec<String>,
        /// `into_any`: the source, the id and the width and height fields of the element given.
        pub built: Vec<(usize, String, [u32; 2], [f32; 2])>,
    }

    thread_local! {
        static SEEN: RefCell<Seen> = RefCell::new(Seen::default());
        /// When set, `new` leaves a width in the style, as a changed default would.
        pub static PRESIZED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    pub fn take() -> Seen {
        SEEN.with(|s| std::mem::take(&mut *s.borrow_mut()))
    }

    unsafe extern "C-unwind" fn source(ptr: usize, len: usize) -> usize {
        // SAFETY: the stand-in is given a `&str`.
        let url = unsafe { std::str::from_utf8(std::slice::from_raw_parts(ptr as *const u8, len)) };
        SEEN.with(|s| s.borrow_mut().urls.push(url.unwrap().to_owned()));
        0x5eed
    }

    unsafe extern "C-unwind" fn new(out: usize, source: usize, id: usize, id_len: usize) {
        let out = out as *mut u8;
        // SAFETY: `out` is [`IMAGE_SIZE`] bytes; every field written is inside it and aligned.
        unsafe {
            std::ptr::write_bytes(out, 0, IMAGE_SIZE);
            for field in [STYLE_WIDTH, STYLE_HEIGHT] {
                out.add(field).cast::<u32>().write(0xffff_fffe);
            }
            if PRESIZED.with(|p| p.get()) {
                set_length(out, STYLE_WIDTH, PIXELS, 7.0);
            }
            out.add(ID_AT).cast::<usize>().write(id);
            out.add(ID_AT + 8).cast::<usize>().write(id_len);
            out.add(SOURCE_AT).cast::<usize>().write(source);
        }
    }

    unsafe extern "C-unwind" fn into_any(out: usize, image: usize) {
        let at = image as *const u8;
        // SAFETY: `image` is an element the stand-in `new` filled; `out` is four words.
        unsafe {
            let field = |f: usize| {
                (
                    at.add(f).cast::<u32>().read(),
                    at.add(f + 4).cast::<f32>().read(),
                )
            };
            let (w, h) = (field(STYLE_WIDTH), field(STYLE_HEIGHT));
            let id = std::str::from_utf8(std::slice::from_raw_parts(
                at.add(ID_AT).cast::<*const u8>().read(),
                at.add(ID_AT + 8).cast::<usize>().read(),
            ))
            .unwrap()
            .to_owned();
            let source = at.add(SOURCE_AT).cast::<usize>().read();
            SEEN.with(|s| {
                s.borrow_mut()
                    .built
                    .push((source, id, [w.0, h.0], [w.1, h.1]))
            });
            (out as *mut [usize; 4]).write([0xa7e4a, image, 0x1e, 0]);
        }
    }

    pub const IMAGES: Images = Images {
        source,
        new,
        into_any,
        img: None,
    };
}

#[cfg(test)]
mod tests {
    use super::stand_in::{self, IMAGES, Seen};
    use super::*;

    const URL: &str = "https://cdn.discordapp.com/emojis/1234567890.webp?size=48";

    #[test]
    fn a_picture_is_built_by_the_three_functions_with_its_size() {
        stand_in::take();
        // SAFETY: the stand-ins.
        let image = unsafe {
            IMAGES.image(
                URL,
                Size::Pixels {
                    width: 48.0,
                    height: 32.0,
                },
            )
        };
        let image = image.unwrap();
        assert!(image.sized);
        let Child::Ready(words) = image.element else {
            panic!("not an element: {image:?}");
        };
        assert_eq!(words[0], 0xa7e4a);
        assert_eq!(
            stand_in::take(),
            Seen {
                urls: vec![URL.to_owned()],
                built: vec![(0x5eed, IMAGE_ID.to_owned(), [PIXELS, PIXELS], [48.0, 32.0])],
            }
        );
    }

    #[test]
    fn fill_is_the_clients_size_full() {
        stand_in::take();
        // SAFETY: the stand-ins.
        let image = unsafe { IMAGES.image(URL, Size::Fill) }.unwrap();
        assert!(image.sized);
        assert_eq!(
            stand_in::take().built,
            vec![(
                0x5eed,
                IMAGE_ID.to_owned(),
                [RELATIVE, RELATIVE],
                [1.0, 1.0]
            )]
        );
    }

    #[test]
    fn only_https_urls_are_built() {
        for url in [
            "http://cdn.discordapp.com/a.png",
            "https://",
            "file:///C:/a.png",
            "https://a b",
            "https://a\nb",
            "",
        ] {
            stand_in::take();
            // SAFETY: the stand-ins.
            assert_eq!(unsafe { IMAGES.image(url, Size::Fill) }, None, "{url:?}");
            assert_eq!(stand_in::take(), Seen::default(), "{url:?}");
        }
        let long = format!("https://{}", "a".repeat(MAX_URL));
        assert!(!takes(&long));
    }

    #[test]
    fn a_size_that_is_no_size_builds_nothing() {
        for (width, height) in [
            (0.0, 10.0),
            (10.0, -1.0),
            (f32::NAN, 10.0),
            (f32::INFINITY, 1.0),
        ] {
            stand_in::take();
            // SAFETY: the stand-ins.
            let image = unsafe { IMAGES.image(URL, Size::Pixels { width, height }) };
            assert_eq!(image, None);
            assert_eq!(stand_in::take(), Seen::default());
        }
    }

    #[test]
    fn a_size_already_set_is_left_as_the_client_made_it() {
        stand_in::take();
        stand_in::PRESIZED.with(|p| p.set(true));
        // SAFETY: the stand-ins.
        let image = unsafe {
            IMAGES.image(
                URL,
                Size::Pixels {
                    width: 48.0,
                    height: 48.0,
                },
            )
        };
        stand_in::PRESIZED.with(|p| p.set(false));
        let image = image.unwrap();
        assert!(!image.sized);
        let built = stand_in::take().built;
        assert_eq!(built[0].2, [PIXELS, 0xffff_fffe]);
        assert_eq!(built[0].3[0], 7.0);
    }
}
