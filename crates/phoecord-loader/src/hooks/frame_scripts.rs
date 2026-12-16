//! Frame scripts: plugins' scripts in the client's embedded web pages (WebView2), such as a
//! YouTube or Spotify embed ([`phoecord_core::FrameScript`]).
//!
//! Phoenix links `WebView2Loader` statically. The loader creates the environment by calling
//! `CreateWebViewEnvironmentWithOptionsInternal`, an export of the runtime's
//! `EmbeddedBrowserWebView.dll`, which Phoenix loads only when the first embed is shown. So:
//!
//! 1. [`install`] asks `ntdll` to be told when a DLL is loaded (`LdrRegisterDllNotification`),
//!    or hooks at once when that DLL is already there.
//! 2. A detour on that export wraps the environment's completed handler in one of PhoeCord's own
//!    (a small COM object that forwards to the client's).
//! 3. When the environment arrives, the slots of its vtable that create a controller
//!    ([`ENV_SLOTS`]) are pointed at PhoeCord's functions, which wrap the controller's completed
//!    handler the same way.
//! 4. When a controller arrives, before the client sees it, each script is added to its web view
//!    with `AddScriptToExecuteOnDocumentCreated`; the client then navigates as it would have.
//!
//! The scripts are fixed when the loader starts, from the plugins that are on and their
//! settings: [`page_script`] wraps each one so it runs only in its own origin and path, with its
//! settings as a frozen object of booleans and numbers. Nothing is hooked when no plugin that is
//! on declares a frame script.
//!
//! The vtable slots and interface ids are from the WebView2 SDK's interface definitions (the
//! `webview2-com` bindings generated from `WebView2.idl`); the export's arguments are from static
//! RE of the loader (private recon note `re-2-3-18-viewer-2498-2026-12-08.md`, section 6).
//!
//! **Not run on Phoenix** (2.5.1).

use phoecord_core::{FrameScript, Manifest, SettingKind, Val};
use phoecord_transport::config::Config;

/// The runtime DLL that exports [`EXPORT`].
pub const MODULE: &str = "EmbeddedBrowserWebView.dll";
/// The export `WebView2Loader` calls to create an environment.
pub const EXPORT: &str = "CreateWebViewEnvironmentWithOptionsInternal";

/// The slots of the environment's vtable that create a controller, by the interface that adds
/// them: `(interface, slot, what it creates)`. Counted from `IUnknown`'s three; each interface
/// adds its methods after its base's (`ICoreWebView2Environment` 3..=7, `2` 8, `3` 9..=10, `4`
/// 11, `5` 12..=13, `6` 14, `7` 15, `8` 16..=18, `9` 19, `10` 20..=22).
pub const ENV_SLOTS: [(EnvInterface, usize, Creates); 4] = [
    (EnvInterface::Environment, 3, Creates::Controller),
    (EnvInterface::Environment3, 9, Creates::Composition),
    (
        EnvInterface::Environment10,
        21,
        Creates::ControllerWithOptions,
    ),
    (
        EnvInterface::Environment10,
        22,
        Creates::CompositionWithOptions,
    ),
];

/// `ICoreWebView2Controller::get_CoreWebView2`.
pub const CONTROLLER_CORE_WEBVIEW_SLOT: usize = 25;
/// `ICoreWebView2::AddScriptToExecuteOnDocumentCreated`.
pub const WEBVIEW_ADD_SCRIPT_SLOT: usize = 27;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnvInterface {
    Environment,
    Environment3,
    Environment10,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Creates {
    /// `CreateCoreWebView2Controller(hwnd, handler)`.
    Controller,
    /// `CreateCoreWebView2CompositionController(hwnd, handler)`.
    Composition,
    /// `CreateCoreWebView2ControllerWithOptions(hwnd, options, handler)`.
    ControllerWithOptions,
    /// `CreateCoreWebView2CompositionControllerWithOptions(hwnd, options, handler)`.
    CompositionWithOptions,
}

/// One script ready to add to a web view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ready {
    pub plugin: String,
    pub origin: String,
    pub text: String,
}

/// The script as the page gets it: `source` runs only when the document's origin and path match,
/// with `settings` bound to a frozen object of `values` (`(key, JavaScript literal)`), and an
/// exception it throws stays inside.
pub fn page_script(plugin: &str, frame: &FrameScript, values: &[(String, String)]) -> String {
    let quote = |s: &str| serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into());
    let settings: Vec<String> = values
        .iter()
        .map(|(k, v)| format!("{}: {v}", quote(k)))
        .collect();
    format!(
        "(function () {{\n\
         if (location.origin !== {origin} || !location.pathname.startsWith({path})) return;\n\
         const settings = Object.freeze({{{settings}}});\n\
         try {{\n\
         (function (settings) {{\n{source}\n}})(settings);\n\
         }} catch (e) {{\n\
         console.error({tag}, e);\n\
         }}\n\
         }})();\n",
        origin = quote(&frame.origin),
        path = quote(&frame.path),
        settings = settings.join(", "),
        source = frame.source,
        tag = quote(&format!("[PhoeCord] {plugin}:")),
    )
}

/// A setting's value as a JavaScript literal: the user's value when it has the setting's kind,
/// else the default. `None` for a kind that cannot be handed to a page.
pub fn literal(kind: SettingKind, set: Option<&toml::Value>, default: &Val) -> Option<String> {
    let number = |f: f64| f.is_finite().then(|| format!("{f:?}"));
    match kind {
        SettingKind::Bool => match set {
            Some(toml::Value::Boolean(b)) => Some(b.to_string()),
            _ => match default {
                Val::Bool(b) => Some(b.to_string()),
                _ => None,
            },
        },
        SettingKind::Number => {
            let user = match set {
                Some(toml::Value::Integer(i)) => Some(i.to_string()),
                Some(toml::Value::Float(f)) => number(*f),
                _ => None,
            };
            user.or_else(|| match default {
                Val::Int(i) => Some(i.to_string()),
                Val::Big(i) => Some(i.to_string()),
                Val::Float(f) => number(*f),
                _ => None,
            })
        }
        _ => None,
    }
}

/// [`wanted`] for the user's `config.toml` and the built-in plugins; `None` when the config
/// cannot be read.
pub fn configured() -> Option<(Vec<Ready>, Vec<String>)> {
    use phoecord_transport::config::Paths;
    let cfg = Config::load(&Paths::resolve().config).ok()?;
    let manifests: Vec<Manifest> = phoecord_plugins::builtin()
        .iter()
        .filter(|p| !p.manifest().frames.is_empty())
        .map(|p| p.manifest().clone())
        .collect();
    Some(wanted(&cfg, &manifests))
}

/// The scripts of the plugins that are on, ready to add, and why any other one was left out.
pub fn wanted(cfg: &Config, manifests: &[Manifest]) -> (Vec<Ready>, Vec<String>) {
    let mut ready = Vec::new();
    let mut refused = Vec::new();
    for m in manifests {
        if m.frames.is_empty() || !cfg.is_enabled(&m.id) {
            continue;
        }
        let table = cfg.plugins.get(&m.id);
        'frames: for frame in &m.frames {
            if let Some(why) = frame.problem(&m.settings) {
                refused.push(format!("{}: {why}", m.id));
                continue;
            }
            let mut values = Vec::new();
            for key in &frame.settings {
                // `problem` checked that each key is a bool or number spec of this plugin.
                let Some(spec) = m.settings.iter().find(|s| &s.key == key) else {
                    continue 'frames;
                };
                let set = table.and_then(|t| t.get(key));
                match literal(spec.kind, set, &spec.default) {
                    Some(v) => values.push((key.clone(), v)),
                    None => {
                        refused.push(format!("{}: setting {key:?} has no usable value", m.id));
                        continue 'frames;
                    }
                }
            }
            ready.push(Ready {
                plugin: m.id.clone(),
                origin: frame.origin.clone(),
                text: page_script(&m.id, frame, &values),
            });
        }
    }
    (ready, refused)
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub use com::install;

#[cfg(all(windows, target_arch = "x86_64"))]
mod com {
    use super::{
        CONTROLLER_CORE_WEBVIEW_SLOT, Creates, ENV_SLOTS, EXPORT, EnvInterface, MODULE, Ready,
        WEBVIEW_ADD_SCRIPT_SLOT,
    };
    use crate::hooks::guard::{Breaker, LogFn};
    use crate::pe::Pe;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
    use std::sync::{Arc, OnceLock};
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};
    use windows_sys::core::{GUID, HRESULT};

    const S_OK: HRESULT = 0;
    const E_POINTER: HRESULT = 0x8000_4003_u32 as HRESULT;
    const E_NOINTERFACE: HRESULT = 0x8000_4002_u32 as HRESULT;

    const IID_IUNKNOWN: GUID = GUID::from_u128(0x00000000_0000_0000_c000_000000000046);
    const IID_ENVIRONMENT: GUID = GUID::from_u128(0xb96d755e_0319_4e92_a296_23436f46a1fc);
    const IID_ENVIRONMENT3: GUID = GUID::from_u128(0x80a22ae3_be7c_4ce2_afe1_5a50056cdeeb);
    const IID_ENVIRONMENT10: GUID = GUID::from_u128(0xee0eb9df_6f12_46ce_b53f_3f47b9c928e0);
    const IID_CONTROLLER: GUID = GUID::from_u128(0x4d00c0d1_9434_4eb6_8078_8697a560334f);
    const IID_ENV_DONE: GUID = GUID::from_u128(0x4e8a3389_c9d8_4bd2_b6b5_124fee6cc14d);
    const IID_CONTROLLER_DONE: GUID = GUID::from_u128(0x6c4819f3_c9b7_4260_8127_c9f5bde7f68c);
    const IID_COMPOSITION_DONE: GUID = GUID::from_u128(0x02fab84b_1428_4fb7_ad45_1b2e64736184);

    /// The scripts, as UTF-16 with a trailing 0, set once by [`install`].
    static SCRIPTS: OnceLock<Vec<Vec<u16>>> = OnceLock::new();
    static HOOKED: AtomicBool = AtomicBool::new(false);
    /// The relocated original of [`EXPORT`].
    static CREATE_ENV: AtomicUsize = AtomicUsize::new(0);
    /// The originals of the [`ENV_SLOTS`], in the same order.
    static ENV_ORIGINALS: [AtomicUsize; 4] = [const { AtomicUsize::new(0) }; 4];
    static BREAKER: Breaker = Breaker::new("frame_scripts");

    fn log() -> &'static LogFn {
        static LOG: OnceLock<LogFn> = OnceLock::new();
        LOG.get_or_init(|| Arc::new(|m: &str| crate::log::Logger::from_env().log(m)))
    }

    fn eq(a: &GUID, b: &GUID) -> bool {
        a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    // ---- calls through a COM object's vtable ----

    /// The function in `slot` of the vtable of the COM object `obj`.
    ///
    /// # Safety
    /// `obj` must be a live COM object whose vtable has at least `slot + 1` entries.
    unsafe fn slot(obj: *mut c_void, slot: usize) -> usize {
        // SAFETY: forwarded from the caller's contract.
        unsafe { *(*(obj as *const *const usize)).add(slot) }
    }

    /// `IUnknown::QueryInterface`: the object as `iid`, with a reference the caller releases.
    ///
    /// # Safety
    /// `obj` must be a live COM object.
    unsafe fn query(obj: *mut c_void, iid: &GUID) -> Option<*mut c_void> {
        type Qi = unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT;
        let mut out = std::ptr::null_mut();
        // SAFETY: slot 0 of every COM vtable is `QueryInterface`.
        let hr = unsafe {
            let qi: Qi = std::mem::transmute(slot(obj, 0));
            qi(obj, iid, &mut out)
        };
        (hr >= 0 && !out.is_null()).then_some(out)
    }

    /// `IUnknown::Release`.
    ///
    /// # Safety
    /// `obj` must be a live COM object the caller holds a reference to; it gives that up.
    unsafe fn release(obj: *mut c_void) {
        type Release = unsafe extern "system" fn(*mut c_void) -> u32;
        // SAFETY: slot 2 of every COM vtable is `Release`.
        unsafe {
            let f: Release = std::mem::transmute(slot(obj, 2));
            f(obj);
        }
    }

    // ---- PhoeCord's completed handler ----

    /// A completed handler of PhoeCord's own around the client's: `Invoke` runs `on_done` with
    /// the result, then the client's `Invoke` with the same arguments.
    #[repr(C)]
    struct Handler {
        vtbl: *const HandlerVtbl,
        refs: AtomicU32,
        /// The client's handler, with a reference this one holds.
        inner: *mut c_void,
        iid: GUID,
        on_done: unsafe fn(*mut c_void),
    }

    #[repr(C)]
    struct HandlerVtbl {
        query: unsafe extern "system" fn(*mut Handler, *const GUID, *mut *mut c_void) -> HRESULT,
        add_ref: unsafe extern "system" fn(*mut Handler) -> u32,
        release: unsafe extern "system" fn(*mut Handler) -> u32,
        invoke: unsafe extern "system" fn(*mut Handler, HRESULT, *mut c_void) -> HRESULT,
    }

    /// The three completed handlers have the same shape: `Invoke(HRESULT, Interface*)`.
    static HANDLER_VTBL: HandlerVtbl = HandlerVtbl {
        query: handler_query,
        add_ref: handler_add_ref,
        release: handler_release,
        invoke: handler_invoke,
    };

    unsafe extern "system" fn handler_query(
        this: *mut Handler,
        iid: *const GUID,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        // SAFETY: COM passes a valid `iid` and `out`; `this` is a live handler of ours.
        unsafe {
            if !iid.is_null() && (eq(&*iid, &IID_IUNKNOWN) || eq(&*iid, &(*this).iid)) {
                handler_add_ref(this);
                *out = this.cast();
                return S_OK;
            }
            *out = std::ptr::null_mut();
        }
        E_NOINTERFACE
    }

    unsafe extern "system" fn handler_add_ref(this: *mut Handler) -> u32 {
        // SAFETY: `this` is a live handler of ours.
        unsafe { (*this).refs.fetch_add(1, Ordering::Relaxed) + 1 }
    }

    unsafe extern "system" fn handler_release(this: *mut Handler) -> u32 {
        // SAFETY: `this` is a live handler of ours; the last reference frees it, once.
        unsafe {
            let left = (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
            if left == 0 {
                let boxed = Box::from_raw(this);
                release(boxed.inner);
            }
            left
        }
    }

    unsafe extern "system" fn handler_invoke(
        this: *mut Handler,
        hr: HRESULT,
        result: *mut c_void,
    ) -> HRESULT {
        // SAFETY: `this` is a live handler of ours; `result` is what the runtime hands its
        // handler (a live object of the handler's interface, or null on failure).
        unsafe {
            let h = &*this;
            if hr >= 0 && !result.is_null() {
                BREAKER.guard(log(), || (), || (h.on_done)(result));
            }
            type Invoke = unsafe extern "system" fn(*mut c_void, HRESULT, *mut c_void) -> HRESULT;
            // Slot 3 of each completed handler is `Invoke`.
            let invoke: Invoke = std::mem::transmute(slot(h.inner, 3));
            invoke(h.inner, hr, result)
        }
    }

    /// PhoeCord's handler around `inner`, with one reference for the caller, or `None` when
    /// `inner` is not a handler of `iid` (then the call goes on untouched).
    ///
    /// # Safety
    /// `inner` must be null or a live COM object.
    unsafe fn wrap(
        inner: *mut c_void,
        iid: GUID,
        on_done: unsafe fn(*mut c_void),
    ) -> Option<*mut c_void> {
        if inner.is_null() || BREAKER.is_tripped() {
            return None;
        }
        // SAFETY: `inner` is a live COM object; the reference `query` adds is the handler's.
        let inner = unsafe { query(inner, &iid) }?;
        let h = Box::new(Handler {
            vtbl: &HANDLER_VTBL,
            refs: AtomicU32::new(1),
            inner,
            iid,
            on_done,
        });
        Some(Box::into_raw(h).cast())
    }

    /// Runs `call` with PhoeCord's handler around `handler` (or `handler` itself when it cannot
    /// be wrapped), then drops the reference `wrap` gave.
    ///
    /// # Safety
    /// `handler` must be null or a live COM object.
    unsafe fn with_wrapped(
        handler: *mut c_void,
        iid: GUID,
        on_done: unsafe fn(*mut c_void),
        call: impl FnOnce(*mut c_void) -> HRESULT,
    ) -> HRESULT {
        // SAFETY: forwarded from the caller's contract.
        match unsafe { wrap(handler, iid, on_done) } {
            Some(ours) => {
                let hr = call(ours);
                // SAFETY: `ours` holds the reference `wrap` gave; the runtime took its own.
                unsafe { release(ours) };
                hr
            }
            None => call(handler),
        }
    }

    // ---- the environment ----

    type CreateEnv = unsafe extern "system" fn(usize, usize, usize, usize, *mut c_void) -> HRESULT;

    /// Detour on [`EXPORT`]: `(checkRunningInstance, runtimeType, userDataFolder, options,
    /// handler)`; the first four go through untouched.
    unsafe extern "system" fn create_env(
        a: usize,
        b: usize,
        c: usize,
        d: usize,
        handler: *mut c_void,
    ) -> HRESULT {
        // SAFETY: `CREATE_ENV` holds the original's trampoline once the detour is on, and the
        // runtime passes its completed handler, a COM object, last.
        unsafe {
            let original: CreateEnv = std::mem::transmute(CREATE_ENV.load(Ordering::Acquire));
            with_wrapped(handler, IID_ENV_DONE, on_environment, |h| {
                original(a, b, c, d, h)
            })
        }
    }

    /// Points the [`ENV_SLOTS`] of the new environment's vtable at PhoeCord's functions.
    unsafe fn on_environment(env: *mut c_void) {
        for (i, (interface, index, creates)) in ENV_SLOTS.iter().enumerate() {
            let iid = match interface {
                EnvInterface::Environment => IID_ENVIRONMENT,
                EnvInterface::Environment3 => IID_ENVIRONMENT3,
                EnvInterface::Environment10 => IID_ENVIRONMENT10,
            };
            // SAFETY: `env` is the live environment the runtime handed over.
            let Some(obj) = (unsafe { query(env, &iid) }) else {
                continue;
            };
            let ours = match creates {
                Creates::Controller => create_controller as *const () as usize,
                Creates::Composition => create_composition as *const () as usize,
                Creates::ControllerWithOptions => {
                    create_controller_with_options as *const () as usize
                }
                Creates::CompositionWithOptions => {
                    create_composition_with_options as *const () as usize
                }
            };
            // SAFETY: `obj` is `env` as `interface`, whose vtable has `index`.
            if let Err(why) = unsafe { point_slot(obj, *index, ours, &ENV_ORIGINALS[i]) } {
                log()(&format!("frame_scripts: {creates:?} not hooked ({why})"));
            }
            // SAFETY: `query` gave a reference.
            unsafe { release(obj) };
        }
    }

    /// Writes `ours` into `slot` of `obj`'s vtable, keeping what was there in `original`. A
    /// vtable already pointing at `ours` is left as it is; a second vtable whose original differs
    /// from the one kept is refused, since a slot keeps one original.
    ///
    /// # Safety
    /// `obj` must be a live COM object whose vtable has `slot`.
    unsafe fn point_slot(
        obj: *mut c_void,
        slot: usize,
        ours: usize,
        original: &AtomicUsize,
    ) -> Result<(), &'static str> {
        // SAFETY: forwarded from the caller's contract.
        let entry = unsafe { (*(obj as *const *mut usize)).add(slot) };
        // SAFETY: `entry` is inside the vtable.
        let now = unsafe { entry.read_volatile() };
        if now == ours {
            return Ok(());
        }
        match original.compare_exchange(0, now, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => {}
            Err(kept) if kept == now => {}
            Err(_) => return Err("a second vtable with another original"),
        }
        let mut old = 0;
        // SAFETY: the vtable is mapped; its protection is put back right after.
        unsafe {
            if VirtualProtect(entry.cast(), 8, PAGE_READWRITE, &mut old) == 0 {
                return Err("the vtable's page could not be made writable");
            }
            // An aligned 8-byte store: a thread calling through the slot meanwhile sees the old
            // function or the new one, both of which work.
            AtomicUsize::from_ptr(entry).store(ours, Ordering::Release);
            VirtualProtect(entry.cast(), 8, old, &mut old);
        }
        Ok(())
    }

    /// The original of the `i`th [`ENV_SLOTS`] entry.
    fn env_original(i: usize) -> usize {
        ENV_ORIGINALS[i].load(Ordering::Acquire)
    }

    type CreateController = unsafe extern "system" fn(*mut c_void, usize, *mut c_void) -> HRESULT;
    type CreateWithOptions =
        unsafe extern "system" fn(*mut c_void, usize, *mut c_void, *mut c_void) -> HRESULT;

    unsafe extern "system" fn create_controller(
        this: *mut c_void,
        hwnd: usize,
        handler: *mut c_void,
    ) -> HRESULT {
        // SAFETY: the slot is pointed here only after its original was kept.
        unsafe {
            let original: CreateController = std::mem::transmute(env_original(0));
            with_wrapped(handler, IID_CONTROLLER_DONE, on_controller, |h| {
                original(this, hwnd, h)
            })
        }
    }

    unsafe extern "system" fn create_composition(
        this: *mut c_void,
        hwnd: usize,
        handler: *mut c_void,
    ) -> HRESULT {
        // SAFETY: as in `create_controller`.
        unsafe {
            let original: CreateController = std::mem::transmute(env_original(1));
            with_wrapped(handler, IID_COMPOSITION_DONE, on_composition, |h| {
                original(this, hwnd, h)
            })
        }
    }

    unsafe extern "system" fn create_controller_with_options(
        this: *mut c_void,
        hwnd: usize,
        options: *mut c_void,
        handler: *mut c_void,
    ) -> HRESULT {
        // SAFETY: as in `create_controller`.
        unsafe {
            let original: CreateWithOptions = std::mem::transmute(env_original(2));
            with_wrapped(handler, IID_CONTROLLER_DONE, on_controller, |h| {
                original(this, hwnd, options, h)
            })
        }
    }

    unsafe extern "system" fn create_composition_with_options(
        this: *mut c_void,
        hwnd: usize,
        options: *mut c_void,
        handler: *mut c_void,
    ) -> HRESULT {
        // SAFETY: as in `create_controller`.
        unsafe {
            let original: CreateWithOptions = std::mem::transmute(env_original(3));
            with_wrapped(handler, IID_COMPOSITION_DONE, on_composition, |h| {
                original(this, hwnd, options, h)
            })
        }
    }

    // ---- the controller ----

    /// A composition controller is not a controller; the same object answers as one.
    unsafe fn on_composition(composition: *mut c_void) {
        // SAFETY: `composition` is the live object the runtime handed over.
        if let Some(controller) = unsafe { query(composition, &IID_CONTROLLER) } {
            // SAFETY: `query` gave a live controller with a reference.
            unsafe {
                on_controller(controller);
                release(controller);
            }
        }
    }

    /// Adds every script to the controller's web view.
    unsafe fn on_controller(controller: *mut c_void) {
        type GetWebView = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT;
        type AddScript = unsafe extern "system" fn(*mut c_void, *const u16, *mut c_void) -> HRESULT;
        let Some(scripts) = SCRIPTS.get() else {
            return;
        };
        let mut webview = std::ptr::null_mut();
        // SAFETY: `controller` is a live `ICoreWebView2Controller`; the web view it gives has a
        // reference released below; `add` gets a 0-terminated string and no handler.
        unsafe {
            let get: GetWebView =
                std::mem::transmute(slot(controller, CONTROLLER_CORE_WEBVIEW_SLOT));
            if get(controller, &mut webview) < 0 || webview.is_null() {
                return;
            }
            let add: AddScript = std::mem::transmute(slot(webview, WEBVIEW_ADD_SCRIPT_SLOT));
            let mut added = 0;
            for script in scripts {
                if add(webview, script.as_ptr(), std::ptr::null_mut()) >= 0 {
                    added += 1;
                }
            }
            release(webview);
            log()(&format!(
                "frame_scripts: {added} of {} added to a web view",
                scripts.len()
            ));
        }
    }

    // ---- hooking the export ----

    /// Detours [`EXPORT`] in the mapped `module`.
    ///
    /// # Safety
    /// `base..base + len` must be the mapped image of [`MODULE`].
    unsafe fn hook_module(base: usize, len: usize) -> Result<(), String> {
        if HOOKED.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        // SAFETY: forwarded from the caller's contract.
        let image = unsafe { std::slice::from_raw_parts(base as *const u8, len) };
        let pe = Pe::parse_mapped(image).map_err(|e| e.0.to_string())?;
        let rva = pe
            .export_rva(EXPORT)
            .map_err(|e| e.0.to_string())?
            .ok_or_else(|| format!("{MODULE} has no {EXPORT}"))?;
        let target = base + rva as usize;
        let mut set = crate::hook::global()
            .lock()
            .map_err(|_| "hook set poisoned".to_string())?;
        // SAFETY: `target` is the export's entry; `create_env` has its signature.
        let hook = unsafe { set.add(target as *const (), create_env as *const ()) }
            .map_err(|e| e.to_string())?;
        CREATE_ENV.store(hook.original() as usize, Ordering::Release);
        set.install_all().map_err(|e| e.to_string())
    }

    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum: u16,
        buffer: *const u16,
    }

    #[repr(C)]
    struct DllLoaded {
        flags: u32,
        full_name: *const UnicodeString,
        base_name: *const UnicodeString,
        base: *mut c_void,
        size: u32,
    }

    const LDR_DLL_NOTIFICATION_REASON_LOADED: u32 = 1;

    /// Called by `ntdll` for each DLL loaded, under the loader lock: no other DLL is loaded here.
    unsafe extern "system" fn dll_loaded(reason: u32, data: *const DllLoaded, _ctx: *mut c_void) {
        if reason != LDR_DLL_NOTIFICATION_REASON_LOADED
            || data.is_null()
            || HOOKED.load(Ordering::Acquire)
        {
            return;
        }
        BREAKER.guard(
            log(),
            || (),
            || {
                // SAFETY: `ntdll` hands a valid record for the time of the call.
                let (name, base, size) = unsafe {
                    let d = &*data;
                    let n = &*d.base_name;
                    let name = std::slice::from_raw_parts(n.buffer, usize::from(n.length / 2));
                    (
                        String::from_utf16_lossy(name),
                        d.base as usize,
                        d.size as usize,
                    )
                };
                if !name.eq_ignore_ascii_case(MODULE) {
                    return;
                }
                // SAFETY: `base..base + size` is the image `ntdll` just mapped.
                match unsafe { hook_module(base, size) } {
                    Ok(()) => log()(&format!("frame_scripts: {EXPORT} hooked")),
                    Err(why) => log()(&format!("frame_scripts: off ({why})")),
                }
            },
        );
    }

    type Register = unsafe extern "system" fn(
        u32,
        unsafe extern "system" fn(u32, *const DllLoaded, *mut c_void),
        *mut c_void,
        *mut *mut c_void,
    ) -> i32;

    /// Adds `scripts` to every web view the client creates from now on. Returns whether the
    /// hook is in place or waits for [`MODULE`].
    pub fn install(scripts: &[Ready], log_line: &dyn Fn(&str)) -> bool {
        if scripts.is_empty() {
            return false;
        }
        if SCRIPTS
            .set(scripts.iter().map(|r| wide(&r.text)).collect())
            .is_err()
        {
            return true;
        }
        let module = wide(MODULE);
        // SAFETY: plain module lookups by name; a module found stays mapped while the client
        // uses web views, and its headers give the image's length.
        unsafe {
            let loaded = GetModuleHandleW(module.as_ptr());
            if !loaded.is_null() {
                let headers = std::slice::from_raw_parts(loaded as *const u8, 0x1000);
                let len = match Pe::image_size(headers) {
                    Ok(len) => len,
                    Err(e) => {
                        log_line(&format!("frame_scripts: off ({})", e.0));
                        return false;
                    }
                };
                return match hook_module(loaded as usize, len) {
                    Ok(()) => {
                        log_line(&format!("frame_scripts: {EXPORT} hooked"));
                        true
                    }
                    Err(why) => {
                        log_line(&format!("frame_scripts: off ({why})"));
                        false
                    }
                };
            }
            let ntdll = GetModuleHandleW(wide("ntdll.dll").as_ptr());
            let Some(register) =
                GetProcAddress(ntdll, c"LdrRegisterDllNotification".as_ptr().cast())
            else {
                log_line("frame_scripts: off (no LdrRegisterDllNotification)");
                return false;
            };
            let register: Register = std::mem::transmute(register);
            let mut cookie = std::ptr::null_mut();
            if register(0, dll_loaded, std::ptr::null_mut(), &mut cookie) < 0 {
                log_line("frame_scripts: off (the DLL notification was refused)");
                return false;
            }
        }
        log_line(&format!(
            "frame_scripts: {} script(s), waiting for {MODULE}",
            scripts.len()
        ));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use phoecord_core::SettingSpec;

    fn manifest() -> Manifest {
        let mut m = Manifest::new("better_embeds", "B", "1", "d");
        m.settings = vec![
            SettingSpec::new("block_ads", SettingKind::Bool, Val::Bool(true), "s-b"),
            SettingSpec::new("volume", SettingKind::Number, Val::Int(10), "s-v"),
            SettingSpec::new("note", SettingKind::Text, Val::Str(String::new()), "s-n"),
        ];
        m.frames = vec![
            FrameScript::new("https://www.youtube.com", "/embed/", "run(settings);")
                .with_settings(["block_ads", "volume"]),
        ];
        m
    }

    fn config(toml: &str) -> Config {
        toml::from_str(toml).unwrap()
    }

    #[test]
    fn the_script_is_guarded_and_gets_its_settings() {
        let f = FrameScript::new("https://open.spotify.com", "/embed/", "go();");
        let s = page_script(
            "p",
            &f,
            &[("volume".into(), "10".into()), ("on".into(), "true".into())],
        );
        assert!(s.contains(
            "if (location.origin !== \"https://open.spotify.com\" || !location.pathname.startsWith(\"/embed/\")) return;"
        ));
        assert!(s.contains("const settings = Object.freeze({\"volume\": 10, \"on\": true});"));
        assert!(s.contains("(function (settings) {\ngo();\n})(settings);"));
        assert!(s.contains("console.error(\"[PhoeCord] p:\", e);"));
        assert!(s.starts_with("(function () {") && s.ends_with("})();\n"));
    }

    #[test]
    fn literals_take_the_users_value_of_the_right_kind() {
        let t = toml::Value::Boolean(false);
        let i = toml::Value::Integer(42);
        let f = toml::Value::Float(0.5);
        let nan = toml::Value::Float(f64::NAN);
        let s = toml::Value::String("x".into());
        let yes = Val::Bool(true);
        let ten = Val::Int(10);
        assert_eq!(
            literal(SettingKind::Bool, Some(&t), &yes).as_deref(),
            Some("false")
        );
        assert_eq!(
            literal(SettingKind::Bool, Some(&s), &yes).as_deref(),
            Some("true")
        );
        assert_eq!(
            literal(SettingKind::Bool, None, &yes).as_deref(),
            Some("true")
        );
        assert_eq!(
            literal(SettingKind::Number, Some(&i), &ten).as_deref(),
            Some("42")
        );
        assert_eq!(
            literal(SettingKind::Number, Some(&f), &ten).as_deref(),
            Some("0.5")
        );
        assert_eq!(
            literal(SettingKind::Number, Some(&nan), &ten).as_deref(),
            Some("10")
        );
        assert_eq!(
            literal(SettingKind::Number, Some(&s), &ten).as_deref(),
            Some("10")
        );
        assert_eq!(
            literal(SettingKind::Text, Some(&s), &Val::Str("x".into())),
            None
        );
    }

    #[test]
    fn only_plugins_that_are_on_give_scripts() {
        let m = manifest();
        let (ready, refused) = wanted(&config(""), std::slice::from_ref(&m));
        assert!(ready.is_empty() && refused.is_empty());
        let cfg = config("[plugins.better_embeds]\nenabled = true\nvolume = 30\n");
        let (ready, refused) = wanted(&cfg, std::slice::from_ref(&m));
        assert!(refused.is_empty());
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].plugin, "better_embeds");
        assert_eq!(ready[0].origin, "https://www.youtube.com");
        assert!(
            ready[0]
                .text
                .contains("Object.freeze({\"block_ads\": true, \"volume\": 30})")
        );
    }

    #[test]
    fn a_broken_frame_script_is_refused_not_run() {
        let mut m = manifest();
        m.frames[0] = m.frames[0].clone().with_settings(["note"]);
        m.frames.push(FrameScript::new("http://x.com", "/", "x"));
        let cfg = config("[plugins.better_embeds]\nenabled = true\n");
        let (ready, refused) = wanted(&cfg, &[m]);
        assert!(ready.is_empty());
        assert_eq!(refused.len(), 2, "{refused:?}");
    }

    #[test]
    fn the_slots_follow_the_interfaces_order() {
        // `ICoreWebView2Environment` adds 5 methods after IUnknown's 3, then each later
        // interface adds: 2 → 1, 3 → 2, 4 → 1, 5 → 2, 6 → 1, 7 → 1, 8 → 3, 9 → 1, 10 → 3.
        let adds = [5, 1, 2, 1, 2, 1, 1, 3, 1, 3];
        let start = |n: usize| 3 + adds[..n - 1].iter().sum::<usize>();
        assert_eq!(ENV_SLOTS[0].1, start(1));
        assert_eq!(ENV_SLOTS[1].1, start(3));
        // `ICoreWebView2Environment10`: ControllerOptions, then the two `...WithOptions`.
        assert_eq!(ENV_SLOTS[2].1, start(10) + 1);
        assert_eq!(ENV_SLOTS[3].1, start(10) + 2);
    }
}
