//! Frame scripts on Linux: plugins' scripts in the client's embedded web pages through Phoenix's
//! own CEF, as [`super::frame_scripts`] does through WebView2 on Windows.
//!
//! Phoenix on Linux shows embeds (a YouTube video, an activity) in a CEF runtime it ships
//! (`lib/discord-phoenix/modules/discord_cef-0/discord_cef/libcef.so`, CEF 156 on 2.0.101652),
//! run in a separate process: its own executable with `--webview-cef-host`
//! ([`crate::linux::start::CEF_HOST_ARG`]). That process loads `libcef.so` with `dlopen` and calls
//! CEF's C API by name, and the pages' traffic does not go through PhoeCord's proxy. So, in that
//! process only:
//!
//! 1. [`install`] detours the C library's `dlopen`. When `libcef.so` arrives (or at once, when it
//!    is already there), the two exports that create a browser are detoured:
//!    `cef_browser_host_create_browser` and `cef_browser_host_create_browser_sync`.
//! 2. Creating a browser hands CEF the client's `cef_client_t`, which CEF keeps for the browser's
//!    life. Its `get_life_span_handler` slot is pointed at PhoeCord's, which points each handler it
//!    returns at PhoeCord's `on_after_created` (a binding may build a new handler on each call,
//!    so the handler is patched as it is handed out, not once).
//! 3. When a browser is created, before CEF's first navigation commits, each script is added to it
//!    with the DevTools method `Page.addScriptToEvaluateOnNewDocument` (sent with the browser
//!    host's `send_dev_tools_message`): the same "on every new document, before the page's own
//!    scripts" as WebView2's `AddScriptToExecuteOnDocumentCreated`. The client's own handler runs
//!    first.
//!
//! The scripts are the ones [`super::frame_scripts::wanted`] makes, each running only in its own
//! origin and path. Nothing is hooked when no plugin that is on declares a frame script.
//!
//! The slots are CEF's C API structs (`cef_base_ref_counted_t`, `cef_client_t`,
//! `cef_life_span_handler_t`, `cef_browser_t`, `cef_browser_host_t`), counted from the
//! `cef-dll-sys` 156.7.0 bindings of CEF 156's headers. All of them are early fields, older than
//! CEF's versioned API. Each struct starts with its own size, so a slot past the end is refused
//! instead of read.

use super::frame_scripts::Ready;

/// The library that exports [`CREATE`], by file name.
pub const LIBCEF: &str = "libcef.so";
/// The exports that create a browser: `(window_info, client, url, settings, extra_info,
/// request_context)`, returning an `int` and a `cef_browser_t*`.
pub const CREATE: [&str; 2] = [
    "cef_browser_host_create_browser",
    "cef_browser_host_create_browser_sync",
];

/// `cef_base_ref_counted_t`: `size`, then `add_ref`, `release`, `has_one_ref`,
/// `has_at_least_one_ref`.
pub const BASE_ADD_REF: usize = 0x08;
pub const BASE_RELEASE: usize = 0x10;
/// Bytes of `cef_base_ref_counted_t`, before each struct's own functions.
pub const BASE_SIZE: usize = 0x28;
/// `cef_client_t::get_life_span_handler`, its 14th function.
pub const CLIENT_GET_LIFE_SPAN_HANDLER: usize = BASE_SIZE + 13 * 8;
/// `cef_life_span_handler_t::on_after_created`, its 4th function (after `on_before_popup`,
/// `on_before_popup_aborted`, `on_before_dev_tools_popup`).
pub const LIFE_SPAN_ON_AFTER_CREATED: usize = BASE_SIZE + 3 * 8;
/// `cef_browser_t::get_host`, its 2nd function.
pub const BROWSER_GET_HOST: usize = BASE_SIZE + 8;
/// `cef_browser_host_t::send_dev_tools_message`, its 27th function.
pub const HOST_SEND_DEV_TOOLS_MESSAGE: usize = BASE_SIZE + 26 * 8;

/// Whether `path`, as `dlopen` got it, names CEF's library.
pub fn is_libcef(path: &str) -> bool {
    path.rsplit('/').next() == Some(LIBCEF)
}

/// Whether a struct of `size` bytes (its `cef_base_ref_counted_t::size`) holds the function
/// pointer at `slot`.
pub fn has_slot(size: usize, slot: usize) -> bool {
    size >= slot + 8 && size < 0x10_000
}

/// The DevTools message that adds `script` to every new document of a browser, and to the one
/// already there.
pub fn add_script_message(id: u32, script: &Ready) -> String {
    serde_json::json!({
        "id": id,
        "method": "Page.addScriptToEvaluateOnNewDocument",
        "params": { "source": script.text, "runImmediately": true },
    })
    .to_string()
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub use imp::install;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod imp {
    use super::{
        BASE_ADD_REF, BASE_RELEASE, BROWSER_GET_HOST, CLIENT_GET_LIFE_SPAN_HANDLER, CREATE,
        HOST_SEND_DEV_TOOLS_MESSAGE, LIFE_SPAN_ON_AFTER_CREATED, Ready, add_script_message,
        has_slot, is_libcef,
    };
    use crate::hook::HookSet;
    use std::ffi::{CStr, CString, c_char, c_int, c_void};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Mutex, OnceLock};

    type Log = Box<dyn Fn(&str) + Send + Sync>;

    struct State {
        messages: Vec<String>,
        log: Log,
        /// The detours, kept alive for the process's life.
        hooks: Mutex<Vec<HookSet>>,
    }

    static STATE: OnceLock<State> = OnceLock::new();

    /// No original seen yet (a function pointer is never 1).
    const UNSET: usize = 1;
    static DLOPEN: AtomicUsize = AtomicUsize::new(0);
    static CREATE_ASYNC: AtomicUsize = AtomicUsize::new(0);
    static CREATE_SYNC: AtomicUsize = AtomicUsize::new(0);
    static GET_LIFE_SPAN_HANDLER: AtomicUsize = AtomicUsize::new(UNSET);
    static ON_AFTER_CREATED: AtomicUsize = AtomicUsize::new(UNSET);
    static CEF_HOOKED: AtomicBool = AtomicBool::new(false);
    static LOGGED_URL: AtomicUsize = AtomicUsize::new(0);

    type DlopenFn = unsafe extern "C" fn(*const c_char, c_int) -> *mut c_void;
    type CreateAsyncFn = unsafe extern "C" fn(
        *const c_void,
        *mut c_void,
        *const CefString,
        *const c_void,
        *mut c_void,
        *mut c_void,
    ) -> c_int;
    type CreateSyncFn = unsafe extern "C" fn(
        *const c_void,
        *mut c_void,
        *const CefString,
        *const c_void,
        *mut c_void,
        *mut c_void,
    ) -> *mut c_void;
    type GetFn = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
    type AfterCreatedFn = unsafe extern "C" fn(*mut c_void, *mut c_void);
    type SendFn = unsafe extern "C" fn(*mut c_void, *const c_void, usize) -> c_int;
    type RefFn = unsafe extern "C" fn(*mut c_void);

    /// `cef_string_utf16_t`.
    #[repr(C)]
    struct CefString {
        str: *const u16,
        length: usize,
        dtor: *const c_void,
    }

    fn log(line: &str) {
        if let Some(s) = STATE.get() {
            (s.log)(line);
        }
    }

    /// Hooks `dlopen` so CEF's browsers get `ready` when they are created. Call it once, from the
    /// constructor of the web view host. Returns whether the hook is in place.
    pub fn install(ready: &[Ready], log_fn: impl Fn(&str) + Send + Sync + 'static) -> bool {
        if ready.is_empty() {
            return false;
        }
        let messages = ready
            .iter()
            .enumerate()
            .map(|(i, r)| add_script_message(0x5043_0000 + i as u32, r))
            .collect();
        let state = State {
            messages,
            log: Box::new(log_fn),
            hooks: Mutex::new(Vec::new()),
        };
        if STATE.set(state).is_err() {
            return false;
        }
        // Already loaded (a host that dlopen'ed CEF before the loader ran): hook it now.
        // SAFETY: plain libc calls with NUL-terminated names.
        let loaded =
            unsafe { libc::dlopen(c"libcef.so".as_ptr(), libc::RTLD_NOW | libc::RTLD_NOLOAD) };
        if !loaded.is_null() {
            hook_cef(loaded);
            return true;
        }
        // SAFETY: as above.
        let target = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"dlopen".as_ptr()) };
        if target.is_null() {
            log("frame scripts (CEF): no dlopen in the C library; not hooked");
            return false;
        }
        let mut set = HookSet::new();
        // SAFETY: `target` is libc's `dlopen`, `dlopen_detour` has its signature.
        let hook = match unsafe { set.add(target as *const (), dlopen_detour as *const ()) } {
            Ok(h) => h,
            Err(e) => {
                log(&format!("frame scripts (CEF): dlopen not hooked ({e:?})"));
                return false;
            }
        };
        DLOPEN.store(hook.original() as usize, Ordering::Release);
        if let Err(e) = set.install_all() {
            log(&format!("frame scripts (CEF): dlopen not hooked ({e:?})"));
            return false;
        }
        keep(set);
        true
    }

    fn keep(set: HookSet) {
        if let Some(s) = STATE.get() {
            s.hooks.lock().unwrap_or_else(|e| e.into_inner()).push(set);
        }
    }

    unsafe extern "C" fn dlopen_detour(file: *const c_char, flags: c_int) -> *mut c_void {
        let real = DLOPEN.load(Ordering::Acquire);
        // SAFETY: `real` is the trampoline of libc's `dlopen`, stored before the hook went in.
        let handle = unsafe { std::mem::transmute::<usize, DlopenFn>(real)(file, flags) };
        if !handle.is_null() && !file.is_null() && !CEF_HOOKED.load(Ordering::Acquire) {
            // SAFETY: `dlopen` got a NUL-terminated path.
            let path = unsafe { CStr::from_ptr(file) }.to_string_lossy();
            if is_libcef(&path) {
                let _ = std::panic::catch_unwind(|| hook_cef(handle));
            }
        }
        handle
    }

    fn hook_cef(handle: *mut c_void) {
        if CEF_HOOKED.swap(true, Ordering::AcqRel) {
            return;
        }
        let detours: [(usize, &AtomicUsize); 2] = [
            (create_async_detour as *const () as usize, &CREATE_ASYNC),
            (create_sync_detour as *const () as usize, &CREATE_SYNC),
        ];
        let mut set = HookSet::new();
        let mut found = 0;
        for (name, (detour, original)) in CREATE.iter().zip(detours) {
            let Ok(c) = CString::new(*name) else { continue };
            // SAFETY: `handle` is CEF's, from `dlopen`.
            let target = unsafe { libc::dlsym(handle, c.as_ptr()) };
            if target.is_null() {
                log(&format!("frame scripts (CEF): libcef.so has no {name}"));
                continue;
            }
            // SAFETY: `target` is the export, the detour has its signature.
            match unsafe { set.add(target as *const (), detour as *const ()) } {
                Ok(h) => {
                    original.store(h.original() as usize, Ordering::Release);
                    found += 1;
                }
                Err(e) => log(&format!("frame scripts (CEF): {name} not hooked ({e:?})")),
            }
        }
        if found == 0 {
            return;
        }
        match set.install_all() {
            Ok(()) => {
                log(&format!(
                    "frame scripts (CEF): libcef.so hooked ({found} browser create export(s)); \
                     {} script(s) for every browser",
                    STATE.get().map_or(0, |s| s.messages.len())
                ));
                keep(set);
            }
            Err(e) => log(&format!("frame scripts (CEF): not hooked ({e:?})")),
        }
    }

    /// The `size` of the CEF struct at `p`.
    ///
    /// # Safety
    /// `p` must point at a live CEF struct.
    unsafe fn size_of(p: *mut c_void) -> usize {
        // SAFETY: every CEF struct starts with its size.
        unsafe { *(p as *const usize) }
    }

    /// The function pointer in `slot` of the CEF struct at `p`, if the struct holds it.
    ///
    /// # Safety
    /// `p` must point at a live CEF struct.
    unsafe fn slot(p: *mut c_void, at: usize) -> Option<*mut usize> {
        // SAFETY: forwarded; the size says the slot is inside.
        unsafe { has_slot(size_of(p), at).then(|| (p as *mut u8).add(at) as *mut usize) }
    }

    /// Points `*at` at `ours`, keeping the first original it held in `original`. Any other
    /// original (a second kind of client or handler) is left alone.
    ///
    /// # Safety
    /// `at` must be a writable function-pointer slot of a live CEF struct.
    unsafe fn redirect(at: *mut usize, ours: usize, original: &AtomicUsize, what: &str) {
        // SAFETY: forwarded.
        let cur = unsafe { at.read_volatile() };
        if cur == ours || cur == 0 {
            return;
        }
        match original.compare_exchange(UNSET, cur, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => {}
            Err(seen) if seen == cur => {}
            Err(_) => {
                log(&format!(
                    "frame scripts (CEF): a second kind of {what}; left alone"
                ));
                return;
            }
        }
        // SAFETY: forwarded.
        unsafe { at.write_volatile(ours) };
    }

    fn wrap_client(client: *mut c_void, url: *const CefString) {
        if !url.is_null() && LOGGED_URL.fetch_add(1, Ordering::Relaxed) < 8 {
            // SAFETY: CEF hands a valid UTF-16 string.
            let text = unsafe {
                let s = &*url;
                if s.str.is_null() {
                    String::new()
                } else {
                    String::from_utf16_lossy(std::slice::from_raw_parts(s.str, s.length.min(512)))
                }
            };
            log(&format!(
                "frame scripts (CEF): a browser is created for {text}"
            ));
        }
        if client.is_null() {
            return;
        }
        // SAFETY: `client` is the live `cef_client_t` handed to CEF.
        match unsafe { slot(client, CLIENT_GET_LIFE_SPAN_HANDLER) } {
            // SAFETY: the slot is inside the client.
            Some(at) => unsafe {
                redirect(
                    at,
                    get_life_span_handler_detour as *const () as usize,
                    &GET_LIFE_SPAN_HANDLER,
                    "client",
                )
            },
            None => log("frame scripts (CEF): the client has no get_life_span_handler slot"),
        }
    }

    unsafe extern "C" fn create_async_detour(
        window_info: *const c_void,
        client: *mut c_void,
        url: *const CefString,
        settings: *const c_void,
        extra_info: *mut c_void,
        request_context: *mut c_void,
    ) -> c_int {
        let _ = std::panic::catch_unwind(|| wrap_client(client, url));
        let real = CREATE_ASYNC.load(Ordering::Acquire);
        // SAFETY: the trampoline of the export, with its arguments unchanged.
        unsafe {
            std::mem::transmute::<usize, CreateAsyncFn>(real)(
                window_info,
                client,
                url,
                settings,
                extra_info,
                request_context,
            )
        }
    }

    unsafe extern "C" fn create_sync_detour(
        window_info: *const c_void,
        client: *mut c_void,
        url: *const CefString,
        settings: *const c_void,
        extra_info: *mut c_void,
        request_context: *mut c_void,
    ) -> *mut c_void {
        let _ = std::panic::catch_unwind(|| wrap_client(client, url));
        let real = CREATE_SYNC.load(Ordering::Acquire);
        // SAFETY: as above.
        unsafe {
            std::mem::transmute::<usize, CreateSyncFn>(real)(
                window_info,
                client,
                url,
                settings,
                extra_info,
                request_context,
            )
        }
    }

    unsafe extern "C" fn get_life_span_handler_detour(client: *mut c_void) -> *mut c_void {
        let real = GET_LIFE_SPAN_HANDLER.load(Ordering::Acquire);
        if real == UNSET || real == 0 {
            return std::ptr::null_mut();
        }
        // SAFETY: the client's own function, from the slot we replaced.
        let handler = unsafe { std::mem::transmute::<usize, GetFn>(real)(client) };
        if !handler.is_null() {
            // SAFETY: CEF structs returned by the client are live.
            if let Some(at) = unsafe { slot(handler, LIFE_SPAN_ON_AFTER_CREATED) } {
                // SAFETY: the slot is inside the handler.
                unsafe {
                    redirect(
                        at,
                        on_after_created_detour as *const () as usize,
                        &ON_AFTER_CREATED,
                        "life span handler",
                    )
                };
            }
        }
        handler
    }

    /// # Safety
    /// `p` must be a live CEF struct.
    unsafe fn call_ref(p: *mut c_void, at: usize) {
        // SAFETY: `add_ref` and `release` are in every struct's base.
        unsafe {
            let f = *((p as *const u8).add(at) as *const usize);
            if f != 0 {
                std::mem::transmute::<usize, RefFn>(f)(p);
            }
        }
    }

    unsafe extern "C" fn on_after_created_detour(handler: *mut c_void, browser: *mut c_void) {
        if browser.is_null() {
            return;
        }
        // One reference for us; the one CEF passed goes to the client's handler (the callee
        // releases its arguments).
        // SAFETY: `browser` is live for this call.
        unsafe { call_ref(browser, BASE_ADD_REF) };
        let real = ON_AFTER_CREATED.load(Ordering::Acquire);
        if real != UNSET && real != 0 {
            // SAFETY: the handler's own function, from the slot we replaced.
            unsafe { std::mem::transmute::<usize, AfterCreatedFn>(real)(handler, browser) };
        } else {
            // SAFETY: no one else takes CEF's reference.
            unsafe { call_ref(browser, BASE_RELEASE) };
        }
        let _ = std::panic::catch_unwind(|| {
            // SAFETY: we hold a reference to `browser`.
            unsafe { add_scripts(browser) }
        });
        // SAFETY: ours, taken above.
        unsafe { call_ref(browser, BASE_RELEASE) };
    }

    /// # Safety
    /// The caller holds a reference to `browser`; on CEF's UI thread.
    unsafe fn add_scripts(browser: *mut c_void) {
        let Some(state) = STATE.get() else { return };
        // SAFETY: `browser` is live.
        let Some(get_host) = (unsafe { slot(browser, BROWSER_GET_HOST) }) else {
            log("frame scripts (CEF): the browser has no get_host slot");
            return;
        };
        // SAFETY: the browser's own function; it returns a new reference.
        let host = unsafe { std::mem::transmute::<usize, GetFn>(*get_host)(browser) };
        if host.is_null() {
            return;
        }
        // SAFETY: `host` is live (we hold its reference).
        match unsafe { slot(host, HOST_SEND_DEV_TOOLS_MESSAGE) } {
            Some(send) => {
                let mut sent = 0;
                for m in &state.messages {
                    // SAFETY: the host's own function, with a UTF-8 JSON message.
                    let ok = unsafe {
                        std::mem::transmute::<usize, SendFn>(*send)(
                            host,
                            m.as_ptr().cast(),
                            m.len(),
                        )
                    };
                    if ok != 0 {
                        sent += 1;
                    }
                }
                log(&format!(
                    "frame scripts (CEF): {sent} of {} script(s) added to a new browser",
                    state.messages.len()
                ));
            }
            None => log("frame scripts (CEF): the browser host has no send_dev_tools_message slot"),
        }
        // SAFETY: ours, from `get_host`.
        unsafe { call_ref(host, BASE_RELEASE) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_slots_are_cef_156_s() {
        assert_eq!(CLIENT_GET_LIFE_SPAN_HANDLER, 0x90);
        assert_eq!(LIFE_SPAN_ON_AFTER_CREATED, 0x40);
        assert_eq!(BROWSER_GET_HOST, 0x30);
        assert_eq!(HOST_SEND_DEV_TOOLS_MESSAGE, 0xf8);
    }

    #[test]
    fn only_cef_s_library_and_slots_inside_a_struct_count() {
        assert!(is_libcef(
            "/opt/x/lib/discord-phoenix/modules/discord_cef-0/discord_cef/libcef.so"
        ));
        assert!(is_libcef("libcef.so"));
        assert!(!is_libcef("/usr/lib/libcef.so.1"));
        assert!(!is_libcef("/usr/lib/notlibcef.so"));
        // `cef_client_t` has 19 functions after its base.
        assert!(has_slot(0x28 + 19 * 8, CLIENT_GET_LIFE_SPAN_HANDLER));
        assert!(!has_slot(0x90, CLIENT_GET_LIFE_SPAN_HANDLER));
        assert!(!has_slot(usize::MAX, BROWSER_GET_HOST));
    }

    #[test]
    fn the_message_adds_the_script_to_new_documents() {
        let r = Ready {
            plugin: "better_youtube_embeds".into(),
            origin: "https://www.youtube.com".into(),
            text: "console.log(\"a\\nb\")".into(),
        };
        let v: serde_json::Value = serde_json::from_str(&add_script_message(7, &r)).unwrap();
        assert_eq!(v["id"], 7);
        assert_eq!(v["method"], "Page.addScriptToEvaluateOnNewDocument");
        assert_eq!(v["params"]["source"], r.text);
        assert_eq!(v["params"]["runImmediately"], true);
    }
}
