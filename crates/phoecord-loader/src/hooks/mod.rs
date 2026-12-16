//! In-process hooks of the loader and their bridge to `phoecord-transport::Engine`
//! (tasks 2.2.2 HTTP transport, 2.2.3 Gateway dispatch, 2.2.4 Gateway send).
//!
//! * [`found`]: typed locators (`Found<T>`) over the `signatures/*.toml` entries; each one that
//!   fails turns off only its own hook.
//! * [`guard`]: the panic guard every hook entry runs under.
//! * [`view_wrap`]: PhoeCord code around a Phoenix view's render, keyed by view (2.3.10).
//! * [`theme`]: writes a loaded theme into the live `ManaTheme` palette by token name, from a detour on the accessor (2.3.1).
//! * [`mana_theme`]: the theme from the client's start, a detour on `App::set_global::<ManaTheme>` (2.4.20); [`theme`] is its fallback.
//! * [`http`], [`gateway`]: client data in, `Engine` call, verdict out.
//! * [`HookRuntime`]: the three entry points a detour calls ([`HookRuntime::request`],
//!   [`HookRuntime::response`], [`HookRuntime::dispatch`]). Each is guarded and gated by its
//!   locator, and each falls back to "pass the traffic through" on any failure.
//!
//! * [`abi`]: method, URL and body read out of the client's request, through reads that may fail.
//! * `detour` (Windows x64): the inline detour on `send`, read-only in part 1 of 2.2.2.
//!
//! What is not here yet: the `poll` vtable swap (needs the response layout), body replacement
//! (needs the `Bytes` vtable) and the Gateway detours (need the handler payload type); see
//! `docs/research/phoenix-recon.md`, "Open questions".

pub mod abi;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub use crate::linux::memory::ProcessMemory;
/// macOS: `mach_vm_read_overwrite` on its own task (P.89).
#[cfg(target_os = "macos")]
pub use crate::macos::memory::ProcessMemory;

/// The client's image, as `start..end` of its mappings, once a worker set it (the Linux worker
/// does, 3.4.4): what a check of a vtable or code pointer the client handed over compares with.
static IMAGE: std::sync::OnceLock<std::ops::Range<usize>> = std::sync::OnceLock::new();

/// The client's image range a worker set ([`set_image`]), if any.
pub fn image_range() -> Option<std::ops::Range<usize>> {
    IMAGE.get().cloned()
}

/// Sets [`in_image`]'s range; the first one set stays.
pub fn set_image(range: std::ops::Range<usize>) {
    let _ = IMAGE.set(range);
}

/// `addr` as the log writes it: `rva 0x…` (from the image's start) where the worker set the
/// image's range (Linux), else the address itself.
pub fn rva_text(addr: usize) -> String {
    match IMAGE.get() {
        Some(r) if r.contains(&addr) => format!("rva {:#x}", addr - r.start),
        _ => format!("{addr:#x}"),
    }
}

/// Whether `addr` lies in the client's image; `true` when no worker set the range (Windows keeps
/// its checks as they were).
pub fn in_image(addr: usize) -> bool {
    IMAGE.get().is_none_or(|r| r.contains(&addr))
}
/// This process's memory, read without faulting: `ReadProcessMemory` on itself on Windows
/// ([`detour::ProcessMemory`]), `process_vm_readv` on itself on Linux
/// ([`crate::linux::memory::ProcessMemory`], 3.4.4). Shared hook code reads through this one.
#[cfg(all(windows, target_arch = "x86_64"))]
pub use detour::ProcessMemory;

/// Where the loader has no native hooks (macOS, other CPUs) nothing is read: a stand-in so the
/// shared hook code builds, and every read is refused.
#[cfg(not(any(
    all(windows, target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "x86_64"),
    target_os = "macos"
)))]
#[derive(Clone, Copy, Debug, Default)]
pub struct ProcessMemory;

#[cfg(not(any(
    all(windows, target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "x86_64"),
    target_os = "macos"
)))]
impl abi::Memory for ProcessMemory {
    fn read(&self, _addr: usize, buf: &mut [u8]) -> bool {
        buf.is_empty()
    }
}
/// `ClientAccessGate`'s reader override (task 2.4.26); see its module doc for status.
pub mod access_gate;
pub mod account;
/// ViewIcons' click on a profile picture, on `Avatar`'s render closure (task 2.4.16).
pub mod ask;
/// FixImagesQuality's default mode on Phoenix (task 2.3.9).
pub mod attachment_size;
pub mod avatar;
/// ViewIcons' copy and save of an avatar in the client's media viewer (P.1).
pub mod avatar_viewer;
/// The theme's background picture behind the client, on the view-render wrap (task 3.1.4).
pub mod background;
/// ViewIcons' click on a profile's banner, on `BaseUserProfileBanner`'s render closures (P.1).
pub mod banner;
pub mod behaviour;
pub mod call_timer;
/// NoAccidentalCalls: the DM header's call buttons function replaced as a whole (task 2.4.23).
pub mod calls;
/// The picture URL hook (task 2.3.8).
pub mod cdn;
/// Plugins' scripts in the client's embedded web pages, through Phoenix's CEF on Linux.
#[cfg(feature = "dll")]
pub mod cef_scripts;
pub mod character_counter;
/// Translate's chat bar button over the chat input, drawn with the UI kit (task 2.4.11).
#[cfg(feature = "dll")]
pub mod chat_bar;
/// A click on a `div` of PhoeCord's own (task 2.3.24).
pub mod click;
pub mod client_state;
#[cfg(all(native_hooks, target_arch = "x86_64"))]
mod client_string;
/// ShikiCodeblocks' colours in the client's own code block (P.9).
pub mod code_block;
/// Colours outside the palette: `[remap]` on the client's colour builder (task 3.1.4).
pub mod colour_remap;
pub mod composer_probe;
#[cfg(native_hooks)]
pub mod context_menu;
pub mod deleted_messages;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod detour;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod early;
pub mod element;
/// Plugins' scripts in the client's embedded web pages, through WebView2.
#[cfg(feature = "dll")]
pub mod frame_scripts;
/// Asking the client for one more frame, for motion (task 2.4.9).
pub mod frames;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod gateway_frame;
#[cfg(native_hooks)]
pub mod gateway_recv;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod gateway_send;
pub mod gateway_send_text;
/// The author's name in a message's header, to draw after it (P.10).
pub mod header_name;
/// A card shown while the pointer is over a view's element (task P.25).
pub mod hover_card;
/// A picture from an `https` URL, built by the client's own functions (task 2.4.12).
pub mod image;
/// ImageZoom on the client's own media viewer (task 2.3.18): its zoom read and written.
pub mod image_zoom;
/// The UI kit's nodes as the client's elements (task 2.4.9).
pub mod kit_draw;
/// MentionAvatars: an avatar beside a user mention in messages (P.36).
pub mod mention_avatars;
/// Which plugin entries a context menu draws for its message or channel.
#[cfg(native_hooks)]
pub mod menu_gate;
/// What a menu hook shows and where its clicks go, on every target (`context_menu`, `chat_bar`, `shortcut`).
pub mod menu_sink;
pub mod radial_status;
/// SpotifyControls' now-playing card over the account panel (task 2.3.17).
pub mod spotify_player;
pub mod status_bubble_probe;
/// VoiceChatDoubleClick (P.74): a voice channel joins on the second click.
pub mod voice_join;
pub use crate::found;
/// MessageLogger's red text where the client takes the body's colour: the body builder.
#[cfg(feature = "dll")]
pub mod body_tint;
/// CtrlEnterSend (P.87): Enter and Ctrl+Enter swap in the message box.
pub mod ctrl_enter;
/// Env switches to find which half of the settings section a crash needs (task 2.3.24).
pub mod diag;
/// Joining the client's dismiss stack, so Escape closes a modal alone (task 2.3.24).
pub mod dismiss;
/// The element ID recorder: a read-only container layout hook while recording (Midnight's port).
#[cfg(native_hooks)]
pub mod element_ids;
#[cfg(native_hooks)]
pub mod element_rules;
pub mod gateway;
/// GifPaste: the picker's GIF send is taken.
pub mod gif_paste;
/// BetterGifPicker: the GIF picker's constructor opens it on favourites.
pub mod gif_picker_start;
pub mod gif_provider;
pub mod guard;
/// The author's name in a message's header on Discord 2.0.x, whose headers are UI nodes:
/// IrcColors' colour, the pronouns and the header marks (P.35, P.10).
pub mod header_nodes;
/// HideNitroClutter: the quest card and the rows above the DM list leave the client.
#[cfg(feature = "dll")]
pub mod hide_nitro_clutter;
pub mod http;
/// The client's text field on PhoeCord's pages (task 2.3.24).
pub mod input;
pub mod input_handler;
/// ComposerSelect (P.88): Ctrl+Shift+Up/Down extend the selection in the message box, Ctrl+Up/Down
/// move the caret by paragraph.
pub mod line_select;
/// The rail's and the DM list's order, and PinDMs' pin on a DM row (task 2.3.19).
#[cfg(feature = "dll")]
pub mod lists;
/// MessageClickActions' click and Backspace on a message row (task 2.4.18).
/// MessageLogger's marks pushed by the proxy for the message rows.
#[cfg(feature = "dll")]
pub mod logger_marks;
/// The theme from the client's start (task 2.4.20): a detour on `App::set_global::<ManaTheme>`.
pub mod mana_theme;
/// VoiceDownload's and PictureInPicture's buttons on the chat's own voice and video players
/// (P.16, P.83; Discord 2.0.x).
pub mod media_buttons;
/// MessageLogger's red over a deleted message's media (Vencord parity).
pub mod media_tint;
/// The member list's marks on Discord 2.0.x, whose rows are UI nodes.
#[cfg(feature = "dll")]
pub mod member_nodes;
/// PlatformIndicators on the member list, drawn with the UI kit (task 2.4.9).
#[cfg(feature = "dll")]
pub mod member_row;
pub mod message_body;
pub mod message_click;
pub mod message_command;
pub mod message_row;
/// The modals plugins open, over the layer stack (task 2.3.12).
pub mod modal;
/// The marks after a name in the member list: ForceOwnerCrown's crown (task 2.3.13).
#[cfg(feature = "dll")]
pub mod name_icons;
/// NoMosaic: a message's media one under another instead of the grid (task 2.4.15).
pub mod no_mosaic;
/// NoSystemBadge (P.64): no unread badge on the taskbar button or in the tray.
pub mod no_system_badge;
/// The server that is open, read off the server list for the member list's marks.
pub mod open_server;
/// The overlay over the whole client, on the view-render wrap (task 2.3.21).
pub mod overlay;
pub mod owner_crown;
/// What stands at a function's entry beside a mod that patched it (task 2.3.24).
pub mod patched_entry;
/// MessageLogger keeps your own deleted message in place: Phoenix's pending delete.
#[cfg(feature = "dll")]
pub mod pending_delete;
pub mod plain_folder_icon;
pub mod portable;
pub mod profile;
/// A log-only probe of `ProfileView`'s state where the viewed user's offset is not known.
pub mod profile_probe;
/// Phoenix's own restart (Ctrl+R) goes through `phoecord launch`, so it keeps PhoeCord.
#[cfg(windows)]
pub mod restart;
/// PermissionsViewer's button beside the client's own role pills, on the roles section's builder
/// (P.1).
pub mod role_button;
pub mod role_dots;
/// MessageLogger's and Translate's message row, drawn with the UI kit (task 2.4.9).
#[cfg(feature = "dll")]
pub mod row_ui;
/// PhoeCord's settings pages as the client's elements (task 2.3.24).
pub mod section_draw;
/// Plugin buttons under Home in the server list (task 2.4.24).
#[cfg(feature = "dll")]
pub mod server_list;
/// MemberCount's online and total counts in the server list's tooltip (task P.81).
#[cfg(feature = "dll")]
pub mod server_tooltip;
#[cfg(native_hooks)]
pub mod settings_host;
#[cfg(native_hooks)]
pub mod settings_page;
/// PhoeCord's section in the settings sidebar (task 2.3.24).
#[cfg(native_hooks)]
pub mod settings_sidebar;
/// The settings pane's title for PhoeCord's pages (task 2.3.24).
#[cfg(native_hooks)]
pub mod settings_title;
/// Plugin keys in the chat, QuickReply's Ctrl+Up and Ctrl+Down (task 2.3.15).
#[cfg(feature = "dll")]
pub mod shortcut;
pub mod skip;
/// StreamerModeOnStream's switch: the client's own streamer mode setter at the next frame (P.73).
pub mod streamer_mode;
/// Layout and colours of a `div` of PhoeCord's own (task 2.3.24).
pub mod style;
pub mod switch;
/// The live theme palette (task 2.3.1): [`theme::write_theme`] writes a loaded theme into it.
pub mod theme;
/// Plugin buttons in the title bar, rmcord's first (#541).
#[cfg(feature = "dll")]
pub mod title_bar;
pub mod toolbox;
/// The 2.4.23 plugins' one-instruction client patches, found structurally (SpotifyTweaks, ...).
pub mod tweaks;
/// TypingTweaks' typing line, drawn with the UI kit (task 2.3.15).
#[cfg(feature = "dll")]
pub mod typing;
pub mod typing_row;
/// CallTimer's time inside the user area's panel stack, on the stack's own `Div` (Sunbird's way).
pub mod user_stack;
pub mod view_layout;
pub mod view_wrap;
/// UserVoiceShow's speaker icon on the DM list (task P.82).
#[cfg(feature = "dll")]
pub mod voice_dm;
/// UserVoiceShow's speaker icon on the member list (task 2.4.27).
#[cfg(feature = "dll")]
pub mod voice_row;
/// CallTimer's hover card on a voice user's row (task P.25).
pub mod voice_user_card;
#[cfg(windows)]
pub mod volume;

use found::HookPlan;
use gateway::{GatewayAction, GatewayOutcome};
use guard::{Breaker, LogFn};
use http::HttpOutcome;
use phoecord_transport::{Effects, Engine};
use std::sync::{Arc, OnceLock};

pub struct HookRuntime {
    engine: Arc<Engine>,
    plan: HookPlan,
    log: LogFn,
    http_request: Breaker,
    http_response: Breaker,
    gateway: Breaker,
    gateway_send: Breaker,
}

impl HookRuntime {
    /// Logs every locator that failed, so the log says which features are off.
    pub fn new(engine: Arc<Engine>, plan: HookPlan, log: LogFn) -> HookRuntime {
        for line in plan.failures() {
            log(&line);
        }
        HookRuntime {
            engine,
            plan,
            log,
            http_request: Breaker::new("http_request"),
            http_response: Breaker::new("http_response"),
            gateway: Breaker::new("gateway_dispatch"),
            gateway_send: Breaker::new("gateway_send"),
        }
    }

    pub fn plan(&self) -> &HookPlan {
        &self.plan
    }

    pub fn engine(&self) -> &Arc<Engine> {
        &self.engine
    }

    /// Entry of the `send` hook: a REST request about to leave the client.
    pub fn request(&self, method: &str, url: &str, body: Option<&[u8]>) -> HttpOutcome {
        if !self.plan.requests() {
            return pass_http();
        }
        self.http_request.guard_result(&self.log, pass_http, || {
            http::request(
                &self.engine,
                method,
                url,
                body,
                self.plan.can_replace_request_body(),
            )
        })
    }

    /// Entry of the `poll` hook: a REST answer about to reach the client.
    pub fn response(&self, method: &str, url: &str, status: u16, body: &[u8]) -> HttpOutcome {
        if !self.plan.responses() {
            return pass_http();
        }
        // The profile surface's facts come from the client's own answers (2.3.14).
        self.http_response.guard(
            &self.log,
            || (),
            || profile::observe_response(method, url, status, body),
        );
        self.http_response.guard_result(&self.log, pass_http, || {
            http::response(
                &self.engine,
                method,
                url,
                status,
                body,
                self.plan.can_replace_body(),
            )
        })
    }

    /// Entry of the incoming Gateway hook: one dispatch event, name and `d` as JSON (2.2.3).
    pub fn dispatch(&self, name: &str, data: &[u8]) -> GatewayOutcome {
        if !self.plan.gateway() {
            return pass_gateway();
        }
        if name == "READY" {
            self.gateway
                .guard(&self.log, || (), || self.log_ready(data));
        }
        self.gateway.guard_result(&self.log, pass_gateway, || {
            gateway::dispatch(&self.engine, name, data)
        })
    }

    /// One line per `READY`: how many guilds arrived partial, which says whether `full_ready`
    /// (2.2.7, [`client_state`]) took effect.
    fn log_ready(&self, data: &[u8]) {
        let Ok(d) = serde_json::from_slice::<serde_json::Value>(data) else {
            return;
        };
        let (partial, total) =
            phoecord_transport::full_ready::partial_guilds(&phoecord_core::Val::from_json(d));
        (self.log)(&format!(
            "READY: {total} guild(s), {partial} of them partial{}",
            if partial == 0 { " (full READY)" } else { "" }
        ));
    }
}

impl HookRuntime {
    /// Entry of the outgoing Gateway hook (2.2.4, `send_text` or the encoder): one frame as JSON
    /// text.
    pub fn send(&self, frame: &[u8]) -> GatewayOutcome {
        if !self.plan.outgoing() {
            return pass_gateway();
        }
        self.gateway_send.guard_result(&self.log, pass_gateway, || {
            gateway::send(&self.engine, frame)
        })
    }
}

fn pass_http() -> HttpOutcome {
    HttpOutcome {
        action: http::HttpAction::Pass,
        effects: Effects::default(),
    }
}

fn pass_gateway() -> GatewayOutcome {
    GatewayOutcome {
        action: GatewayAction::Pass,
        extra: Vec::new(),
        sends: Vec::new(),
    }
}

static RUNTIME: OnceLock<HookRuntime> = OnceLock::new();

/// Makes `runtime` the one the detours reach. The first call wins; returns whether this was it.
pub fn install(runtime: HookRuntime) -> bool {
    RUNTIME.set(runtime).is_ok()
}

/// The installed runtime, if any; a detour with none passes the call through.
pub fn runtime() -> Option<&'static HookRuntime> {
    RUNTIME.get()
}

#[cfg(test)]
mod tests {
    use super::found::*;
    use super::*;
    use crate::signatures::{ResolveError, SignatureSet};
    use phoecord_plugin_runtime::Chain;
    use phoecord_transport::{config::Config, host::Shared};
    use std::sync::Mutex;

    const TEXT_RVA: u32 = 0x1000;
    const IMAGE_LEN: u32 = 0x2000;

    /// Distinct one-byte markers at known offsets of a fake `.text`.
    fn text() -> Vec<u8> {
        let mut t = vec![0xCCu8; 0x100];
        for (i, b) in [
            (0x10, 0xA1),
            (0x20, 0xA2),
            (0x30, 0xA3),
            (0x40, 0xA4),
            (0x50, 0xA5),
            (0x58, 0xA6),
            (0x68, 0xA7),
            (0x78, 0xA8),
            (0x88, 0xA9),
            (0x98, 0xAA),
        ] {
            t[i] = b;
        }
        // Two copies of one marker: ambiguous.
        t[0x60] = 0xB1;
        t[0x70] = 0xB1;
        t
    }

    fn sigs(toml: &str) -> Vec<crate::signatures::Signature> {
        let set = SignatureSet::parse(&format!("[build.\"1\"]\n{toml}")).unwrap();
        let v = crate::version::ClientVersion {
            file_version: Some("1".into()),
            text_hash: "00".into(),
            text_rva: TEXT_RVA,
            text_len: 0x100,
        };
        set.select(&v).unwrap().1.to_vec()
    }

    fn plan(toml: &str) -> HookPlan {
        let sigs = sigs(toml);
        HookPlan::locate(&Scan {
            sigs: &sigs,
            text: &text(),
            text_rva: TEXT_RVA,
            image_len: IMAGE_LEN,
            structural: None,
            build: "0.1.0.2208",
        })
    }

    const ALL: &str = r#"
        http_send = { aob = "A1" }
        http_poll = { aob = "A2" }
        rust_alloc = { aob = "A3" }
        rust_dealloc = { aob = "A4" }
        gateway_registry = { aob = "A5" }
        gateway_send = { aob = "A6" }
        bytes_static_vtable = { aob = "A7" }
        gateway_inflate = { aob = "A8" }
        gateway_frame = { aob = "A9" }
        gateway_send_text = { aob = "AA" }
    "#;

    fn runtime_with(plan: HookPlan) -> (HookRuntime, Arc<Mutex<Vec<String>>>) {
        let dir = std::env::temp_dir().join(format!("phoecord-test-hooks-{}", std::process::id()));
        let chain = Chain::new(vec![Box::new(phoecord_plugins::no_track::NoTrack::new())]);
        let engine = Arc::new(Engine::new(chain, Shared::new(dir), Config::default()));
        let lines = Arc::new(Mutex::new(Vec::new()));
        let sink = lines.clone();
        let log: LogFn = Arc::new(move |l| sink.lock().unwrap().push(l.to_string()));
        (HookRuntime::new(engine, plan, log), lines)
    }

    #[test]
    fn every_locator_resolves_on_a_good_table() {
        let p = plan(ALL);
        assert_eq!(p.send.as_ref().unwrap().rva, TEXT_RVA + 0x10);
        assert_eq!(p.poll.as_ref().unwrap().rva, TEXT_RVA + 0x20);
        let a = p.allocator.as_ref().unwrap();
        assert_eq!(
            (a.rva, a.target.dealloc_rva),
            (TEXT_RVA + 0x30, TEXT_RVA + 0x40)
        );
        assert_eq!(p.registry.as_ref().unwrap().rva, TEXT_RVA + 0x50);
        assert_eq!(p.gateway_send.as_ref().unwrap().rva, TEXT_RVA + 0x58);
        assert_eq!(p.send_text.as_ref().unwrap().rva, TEXT_RVA + 0x98);
        assert!(p.failures().is_empty());
    }

    #[test]
    fn a_missing_signature_disables_only_its_hook() {
        let p = plan(&ALL.replace("http_poll = { aob = \"A2\" }", ""));
        assert_eq!(
            p.poll.as_ref().unwrap_err(),
            &LocatorError::Missing(HTTP_POLL)
        );
        assert!(p.requests() && p.gateway() && p.can_replace_body());
        assert!(!p.responses());
        assert_eq!(p.failures().len(), 1);
    }

    #[test]
    fn the_encoder_stands_in_for_a_missing_send_text() {
        let p = plan(&ALL.replace("gateway_send_text = { aob = \"AA\" }", ""));
        assert!(p.send_text.is_err() && p.outgoing());
        let p = plan(&ALL.replace("gateway_send = { aob = \"A6\" }", ""));
        assert!(p.gateway_send.is_err() && p.outgoing());
        let p = plan(
            &ALL.replace("gateway_send_text = { aob = \"AA\" }", "")
                .replace("gateway_send = { aob = \"A6\" }", ""),
        );
        assert!(!p.outgoing());
    }

    #[test]
    fn invalid_signatures_are_reported_by_kind() {
        let p = plan(
            r#"
            http_send = { aob = "9E" }
            http_poll = { aob = "B1" }
            rust_alloc = { aob = "A3" }
            gateway_registry = { aob = "A5", rip = 0x2000 }
        "#,
        );
        assert_eq!(
            p.send.as_ref().unwrap_err(),
            &LocatorError::Unresolved(HTTP_SEND, ResolveError::NotFound)
        );
        assert_eq!(
            p.poll.as_ref().unwrap_err(),
            &LocatorError::Unresolved(HTTP_POLL, ResolveError::Ambiguous(2))
        );
        // One shim alone is no allocator.
        assert_eq!(
            p.allocator.as_ref().unwrap_err(),
            &LocatorError::Missing(RUST_DEALLOC)
        );
        assert!(matches!(
            p.registry.as_ref().unwrap_err(),
            LocatorError::Unresolved(GATEWAY_REGISTRY, ResolveError::BadRip)
        ));
        assert!(!p.requests() && !p.responses() && !p.can_replace_body() && !p.gateway());
    }

    #[test]
    fn an_address_outside_the_image_is_refused() {
        let sigs = sigs(r#"http_send = { aob = "A1" }"#);
        let p = HookPlan::locate(&Scan {
            sigs: &sigs,
            text: &text(),
            text_rva: TEXT_RVA,
            image_len: TEXT_RVA + 0x10,
            structural: None,
            build: "",
        });
        assert_eq!(
            p.send.unwrap_err(),
            LocatorError::OutOfImage(HTTP_SEND, TEXT_RVA + 0x10)
        );
    }

    #[test]
    fn a_hook_without_a_locator_never_reaches_the_engine() {
        // `/science` would be answered locally by the NoTrack plugin; with the hook off it passes.
        let (rt, lines) = runtime_with(plan(r#"gateway_registry = { aob = "A5" }"#));
        let out = rt.request("POST", "https://discord.com/api/v9/science", None);
        assert_eq!(out.action, http::HttpAction::Pass);
        assert!(rt.response("GET", "/users/@me", 200, b"{}").action == http::HttpAction::Pass);
        // The three misses were logged at start, once each.
        assert!(
            lines
                .lock()
                .unwrap()
                .iter()
                .any(|l| l.contains("http_send"))
        );
    }

    #[test]
    fn requests_and_dispatch_reach_the_engine() {
        let (rt, _) = runtime_with(plan(ALL));
        let out = rt.request("POST", "https://discord.com/api/v9/science", Some(b"{}"));
        assert_eq!(
            out.action,
            http::HttpAction::Reply {
                status: 204,
                body: None
            }
        );
        let out = rt.request("GET", "https://discord.com/api/v9/users/@me", None);
        assert_eq!(out.action, http::HttpAction::Pass);
        // A body that is not JSON is left alone.
        let out = rt.request(
            "POST",
            "/api/v9/channels/1/attachments",
            Some(b"--boundary"),
        );
        assert_eq!(out.action, http::HttpAction::Pass);
        let out = rt.dispatch("MESSAGE_CREATE", br#"{"content":"hi"}"#);
        assert_eq!(out.action, GatewayAction::Pass);
    }

    #[test]
    fn a_bundled_connection_icon_is_answered_locally() {
        let (rt, _) = runtime_with(plan(ALL));
        let url = "https://discord.com/__phoecord/icons/github.png";
        let out = rt.request("GET", url, None);
        let http::HttpAction::Reply { status, body } = out.action else {
            panic!("not answered locally");
        };
        assert_eq!(status, 200);
        assert!(body.unwrap().starts_with(b"\x89PNG"));
        // Another icon name or method goes on to Discord.
        let other = "https://discord.com/__phoecord/icons/nope.png";
        assert_eq!(
            rt.request("GET", other, None).action,
            http::HttpAction::Pass
        );
        assert_eq!(rt.request("POST", url, None).action, http::HttpAction::Pass);
    }

    #[test]
    fn dispatch_with_no_gateway_plugin_passes_without_parsing() {
        let (rt, lines) = runtime_with(plan(ALL));
        let out = rt.dispatch("MESSAGE_CREATE", b"not json");
        // No plugin of this chain listens to the gateway, so the data is not even parsed.
        assert_eq!(out.action, GatewayAction::Pass);
        assert!(!rt.gateway.is_tripped());
        let _ = lines;
    }

    #[test]
    fn a_panic_is_caught_logged_and_trips_the_hook() {
        let log_lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = log_lines.clone();
        let log: LogFn = Arc::new(move |l| sink.lock().unwrap().push(l.to_string()));
        let b = Breaker::new("t");
        let mut ran_after = false;
        let v = b.guard(&log, || "fallback", || -> &str { panic!("boom") });
        assert_eq!(v, "fallback");
        assert!(b.is_tripped());
        // Once tripped the body no longer runs.
        let v = b.guard(
            &log,
            || "fallback",
            || {
                ran_after = true;
                "body"
            },
        );
        assert_eq!((v, ran_after), ("fallback", false));
        let lines = log_lines.lock().unwrap();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("boom") && lines[0].contains("disabled"));
    }

    #[test]
    fn a_failed_call_is_logged_and_falls_back_but_keeps_the_hook() {
        let log_lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = log_lines.clone();
        let log: LogFn = Arc::new(move |l| sink.lock().unwrap().push(l.to_string()));
        let b = Breaker::new("t");
        let v = b.guard_result(&log, || 0, || Err::<i32, _>("bad state".into()));
        assert_eq!(v, 0);
        assert!(!b.is_tripped());
        assert_eq!(b.guard_result(&log, || 0, || Ok(7)), 7);
        assert!(log_lines.lock().unwrap()[0].contains("bad state"));
    }

    #[test]
    fn a_logger_that_panics_does_not_escape() {
        let log: LogFn = Arc::new(|_| panic!("log broke"));
        let b = Breaker::new("t");
        assert_eq!(b.guard(&log, || 1, || -> i32 { panic!("x") }), 1);
    }
}
