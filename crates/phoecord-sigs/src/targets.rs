//! The in-process transport's hook targets on one Desktop Phoenix image, found structurally:
//! the HTTP transport (`send`, the response future's vtable, the request and response layouts),
//! the host allocator shims, the gateway's inflater, per-frame handler, encoder and `send_text`,
//! and the two functions a next-frame callback is asked for with.
//!
//! Every address is an RVA (relative to the image base), so a result found in one process, or in
//! the exe on disk, is reused in another at a different base. Each target is located on its own:
//! a miss turns off only what needs it. [`Targets`] serializes, for the loader's per-build cache,
//! which trusts an entry only when [`crate::SOURCE`] (the locators' source hash) matches.

use crate::{
    Found,
    index::{Index, Isa},
    locate::{
        CodePatch,
        calls::CallButtons,
        chat::PaneCommands,
        ctrl_enter::CtrlEnter,
        elements::{ElementIds, ElementLayout, ElementRules},
        folder_icon::FolderGrid,
        frames::WindowRefresh,
        home_nav::{NavSlot, Row},
        http::{RequestLayout, ResponseLayout},
        mana_theme::ManaTheme,
        media_viewer::AvatarViewer,
        mention_avatars::MentionAvatars,
        mosaic::Mosaic,
        settings_page::SettingsPageFns,
        system_badge::TrayIcon,
        text_selection::TextSelection,
        transport,
        voice_join::VoiceJoin,
    },
};

/// `send` and what it reads and returns.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Http {
    /// Entry of `ReqwestTransport::send`.
    pub send: usize,
    /// The response future's vtable; `poll` is its slot `+0x18`.
    pub poll_vtable: usize,
    /// The `poll` function that slot holds.
    pub poll: usize,
    /// Where `send`'s request keeps its body, URL and method.
    pub request: RequestLayout,
    /// How `poll` hands back an answer, or why it was not decoded.
    pub response: Found<ResponseLayout>,
}

/// The host's `__rust_alloc` and `__rust_dealloc`, both or neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Allocator {
    pub alloc: usize,
    pub dealloc: usize,
}

/// The client's overlay render, `Workspace::render_overlays`: a function the UI thread runs while
/// it draws the main window, with the window and its `&mut Context` as its last two arguments.
/// The theme hook applies a theme there, where the client's `&mut App` is at hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OverlayRender {
    pub render: usize,
    /// How many arguments it takes counting the return slot first: five, four from build 2383.
    pub args: usize,
}

/// The names [`Targets::report`] prints, the signature names of `signatures/*.toml` where one
/// exists, in its order.
pub const NAMES: &[&str] = &[
    "http_send",
    "http_poll",
    "http request layout",
    "http response layout",
    "rust_alloc",
    "rust_dealloc",
    "gateway_inflate",
    "gateway_frame",
    "gateway_send",
    "gateway_send_text",
    "frame_schedule",
    "app_notify",
    "bytes_static_vtable",
    "client_state",
    "mana_theme",
    "overlay_render",
];

/// Every target, each located on its own.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Targets {
    pub http: Found<Http>,
    pub allocator: Found<Allocator>,
    pub gateway_frames: Found<transport::GatewayFrames>,
    pub gateway_send: Found<usize>,
    pub gateway_send_text: Found<usize>,
    /// `schedule`, `closure_vtable` and `notify` are RVAs; `callbacks` is a field offset.
    pub frames: Found<transport::FrameRequests>,
    /// `bytes`'s static `Bytes` vtable, for replacing a request body.
    pub bytes_static: Found<usize>,
    /// The `ClientState` serializer `IDENTIFY` carries (the `full_ready` hook).
    pub client_state: Found<usize>,
    /// The client's theme global: every function is an RVA, `size`, `colors_size` and `layout`
    /// are sizes and offsets read from its code.
    pub mana_theme: Found<ManaTheme>,
    /// Where the theme hook applies a theme on the UI thread.
    pub overlay_render: Found<OverlayRender>,
    /// The client behaviour switches of the 2.4.23 plugins, each on its own.
    pub tweaks: Tweaks,
    /// The DM header's call buttons function ([`CallButtons`]), `func`'s RVA; NoAccidentalCalls
    /// (2.4.23) replaces the whole function. Kept apart from [`Targets::report`] like `tweaks`:
    /// a plugin's miss is not a failed build check.
    pub calls: Found<CallButtons>,
    /// `ChannelSidebar::column`'s RVA (`locate::channel::channel_sidebar`); CollapseChannels
    /// (2.4.23) replaces the whole function. Kept apart from [`Targets::report`] like `tweaks`.
    pub collapse_channels: Found<usize>,
    /// The in-app sound player's RVA (`locate::sounds::play`); no plugin uses it now (NotificationVolume
    /// was removed, 2026-12-13). Kept apart from [`Targets::report`] like `tweaks`.
    pub sound_play: Found<usize>,
    /// The picker's GIF send (`locate::gif_send`), which GifPaste takes. Kept apart from
    /// [`Targets::report`] like `tweaks`.
    pub gif_send: Found<usize>,
    /// The join functions a sidebar voice channel click reaches (`locate::voice_join`), as RVAs;
    /// VoiceChatDoubleClick (P.74) skips a single click. Kept apart from [`Targets::report`] like
    /// `tweaks`.
    pub voice_join: Found<VoiceJoin>,
    /// The dispatcher, focus observer, message box render and `Div::id` CtrlEnterSend (P.87) hooks
    /// (`locate::ctrl_enter`), as RVAs; the layouts are offsets. Kept apart from
    /// [`Targets::report`] like `tweaks`.
    pub ctrl_enter: Found<CtrlEnter>,
    /// Where a rich-text editor keeps its selection (`locate::text_selection`), offsets in its
    /// state; ComposerSelect (P.88) reads the caret there. Kept apart from [`Targets::report`]
    /// like `tweaks`.
    #[serde(default = "text_selection_not_run")]
    pub text_selection: Found<TextSelection>,
    /// GPUI's `TextSystem::resolve_font` RVA (`locate::resolve_font`); FontChanger (2.4.27)
    /// rewrites the family it is given. Kept apart from [`Targets::report`] like `tweaks`.
    pub resolve_font: Found<usize>,
    /// The chat pane's reply and edit commands (`locate::chat::pane_commands`), as RVAs;
    /// MessageClickActions (2.4.18) runs them on a double click. Kept apart from
    /// [`Targets::report`] like `tweaks`.
    pub pane_commands: Found<PaneCommands>,
    /// The builder of the menu on a person (`locate::menu::user_menu_builder`), an RVA: it takes the
    /// person's id in its first argument after the return slot and the server's in the third; the
    /// user context menu hook reads them there. Kept apart from [`Targets::report`] like `tweaks`.
    pub user_menu: Found<usize>,
    /// The server list's entry function and render (`locate::rail`); the plugin buttons under
    /// Home (2.4.24). Kept apart from [`Targets::report`] like `tweaks`.
    pub rail: Found<Rail>,
    /// The server that is open, as the server list keeps it (`locate::rail::open_server`): the
    /// entry function, which reads it, as an RVA, and where `Rail` keeps it. The member list's
    /// marks (ForceOwnerCrown, ShowHiddenThings) read the server from it. Kept apart from
    /// [`Targets::report`] like `tweaks`.
    #[serde(default = "open_server_not_run")]
    pub open_server: Found<OpenServer>,
    /// What draws a server's tooltip in the server list (`locate::server_tooltip`): the render's RVA
    /// and where its `self` keeps the server's id. MemberCount's counts (P.81) are put under the
    /// tooltip's line. Kept apart from [`Targets::report`] like `tweaks`.
    #[serde(default = "server_tooltip_not_run")]
    pub server_tooltip: Found<ServerTooltip>,
    /// The message's media mosaic (`locate::mosaic::mosaic`), `func` and `child` as RVAs;
    /// NoMosaic (2.4.15) detours `func`. Kept apart from [`Targets::report`] like `tweaks`.
    pub mosaic: Found<Mosaic>,
    /// The grid a collapsed server folder draws its servers' icons in (`locate::folder_icon`),
    /// checked for the arguments a Win64 hook takes, its functions as RVAs; PlainFolderIcon (P.67)
    /// detours `grid`. Kept apart from [`Targets::report`] like `tweaks`.
    #[serde(default = "folder_grid_not_run")]
    pub folder_grid: Found<FolderGrid>,
    /// The chat model's markup walk, its text run push, its inline item push and the custom emoji
    /// URL (`locate::mention_avatars`), as RVAs; MentionAvatars (P.36) detours `run_push` and
    /// `emoji_url`. Kept apart from [`Targets::report`] like `tweaks`.
    #[serde(default = "mention_avatars_not_run")]
    pub mention_avatars: Found<MentionAvatars>,
    /// The wrapper of `ITaskbarList3::SetOverlayIcon` (`locate::system_badge`), as an RVA;
    /// NoSystemBadge (P.64) detours it so the taskbar button gets no unread overlay. Kept apart
    /// from [`Targets::report`] like `tweaks`.
    #[serde(default = "not_run")]
    pub taskbar_overlay: Found<usize>,
    /// The tray icon's picture picker (`locate::system_badge`), as an RVA, and its unread and plain
    /// states; NoSystemBadge (P.64) detours it so the tray keeps its plain picture. Kept apart from
    /// [`Targets::report`] like `tweaks`.
    #[serde(default = "tray_icon_not_run")]
    pub tray_icon: Found<TrayIcon>,
    /// The builder of the media viewer's start for an avatar (`locate::media_viewer`), `build` as
    /// an RVA, and where its flags sit; ViewIcons (P.1) turns copy and save on once it returns.
    /// Kept apart from [`Targets::report`] like `tweaks`.
    #[serde(default = "avatar_viewer_not_run")]
    pub avatar_viewer: Found<AvatarViewer>,
    /// The image element's `into_any_element` (`locate::image::image_into_any`, #438) as an RVA,
    /// and the element's size: the loader's `element_image_into_any` in place of a per-build
    /// signature, taken only when the size is the one the loader builds.
    pub image_into_any: Found<(usize, usize)>,
    /// Each view render of [`crate::locate::views::VIEW_TYPES`] by its loader name, as an RVA
    /// (2.4.30): the loader's `*_render` targets in place of per-build signatures.
    #[serde(default)]
    pub view_renders: Vec<(String, Found<usize>)>,
    /// The names of the signature table that a structural locator also finds
    /// ([`crate::table`]), for builds without a table of their own.
    #[serde(default)]
    pub table: Vec<(String, Found<usize>)>,
    /// The struct layouts the hooks read ([`crate::table::Layouts`]).
    pub layouts: crate::table::Layouts,
    /// What PhoeCord's settings page hooks and calls, as RVAs
    /// ([`crate::locate::settings_page`]), where the loader's own AOBs miss (Discord 2.0.x).
    #[serde(default = "settings_page_not_run")]
    pub settings_page: Found<SettingsPageFns>,
    /// The `ClientAccessGate` read (`locate::access_gate`), an RVA: the loader patches it to
    /// [`crate::locate::NO_GATE`] so Phoenix's sign-in path always sees "no gate" (P.89, the macOS
    /// access screen; Windows has its own early hook, `hooks::access_gate`). Kept apart from
    /// [`Targets::report`] like `tweaks`: a miss turns this one feature off, it is not a failed
    /// build check.
    #[serde(default = "access_gate_not_run")]
    pub access_gate: Found<usize>,
    /// `client_access::enforced` (`locate::access_enforced`), an RVA: while it answers true the
    /// client drops every message alert. On macOS the loader patches it to
    /// [`crate::locate::RETURN_FALSE`] so a gated account, once past the access screen, still gets
    /// its alerts. Kept apart from [`Targets::report`] like `access_gate`.
    #[serde(default = "access_gate_not_run")]
    pub access_enforced: Found<usize>,
    /// GPUI's container layout and the window's element ID stack (`locate::elements`, from
    /// Sunbird's element rules): `layout.div_layout` and `layout.children_layout` as RVAs, the
    /// rest offsets. The element ID recorder (`hooks::element_ids`) hooks `div_layout` while it
    /// records. Kept apart from [`Targets::report`] like `tweaks`.
    #[serde(default = "element_ids_not_run")]
    pub element_ids: Found<ElementIds>,
    /// Everything the element rules engine hooks and writes (`locate::elements::element_rules`,
    /// from Sunbird's element rules): its code addresses ([`ElementRules::code`]) as RVAs, the
    /// rest offsets; `svg`, `nodes` and `paints` each may miss alone. Kept apart from
    /// [`Targets::report`] like `element_ids`.
    #[serde(default = "element_rules_not_run")]
    pub element_rules: Found<ElementRules>,
    /// GPUI's `TextSystem::add_fonts` RVA (`locate::add_fonts`): a theme's `@font-face` files are
    /// handed to it. Kept apart from [`Targets::report`] like `element_ids`.
    #[serde(default = "not_run")]
    pub add_fonts: Found<usize>,
    /// GPUI's inlined `Window::refresh` (`locate::frames::window_refresh`): `set_dirty` as an RVA,
    /// the window's `invalidator` and `refreshing` offsets. The element rules engine refreshes the
    /// window when its rules change, so views GPUI caches render with them at once. Kept apart from
    /// [`Targets::report`] like `element_ids`.
    #[serde(default = "window_refresh_not_run")]
    pub window_refresh: Found<WindowRefresh>,
    /// GPUI's `TaffyLayoutEngine::layout_bounds` RVA (`locate::elements::layout_bounds`): the
    /// element ID recorder reads each container's laid-out bounds from what it returns. Kept apart
    /// from [`Targets::report`] like `element_ids`.
    #[serde(default = "not_run")]
    pub layout_bounds: Found<usize>,
}

fn window_refresh_not_run() -> Found<WindowRefresh> {
    Err("not located by this locator code".to_owned())
}

fn element_rules_not_run() -> Found<ElementRules> {
    Err("not located by this locator code".to_owned())
}

fn element_ids_not_run() -> Found<ElementIds> {
    Err("not located by this locator code".to_owned())
}

fn text_selection_not_run() -> Found<TextSelection> {
    Err("not located by this locator code".to_owned())
}

fn access_gate_not_run() -> Found<usize> {
    Err("not located by this locator code".to_owned())
}

fn settings_page_not_run() -> Found<SettingsPageFns> {
    Err("not located by this locator code".to_owned())
}

fn stream_gates_not_run() -> Found<Vec<Patch>> {
    Err("not run on this cached result".into())
}

fn stream_hd_not_run() -> Found<Patch> {
    Err("not run on this cached result".into())
}

fn animate_not_run() -> Found<Patch> {
    Err("not run on this cached result".into())
}

fn settings_fade_not_run() -> Found<[Patch; 3]> {
    Err("not run on this cached result".into())
}

fn avatar_viewer_not_run() -> Found<AvatarViewer> {
    Err("not located by this locator code".to_owned())
}

fn mention_avatars_not_run() -> Found<MentionAvatars> {
    Err("not located by this locator code".to_owned())
}

fn not_run() -> Found<usize> {
    Err("not located by this locator code".to_owned())
}

fn tray_icon_not_run() -> Found<TrayIcon> {
    Err("not located by this locator code".to_owned())
}

fn folder_grid_not_run() -> Found<FolderGrid> {
    Err("not located by this locator code".to_owned())
}

fn open_server_not_run() -> Found<OpenServer> {
    Err("not located by this locator code".to_owned())
}

fn server_tooltip_not_run() -> Found<ServerTooltip> {
    Err("not located by this locator code".to_owned())
}

/// The server list's tooltip ([`crate::locate::server_tooltip::tooltip`]): `render` (an RVA) is
/// `fn(out: &mut Option<AnyElement>, &self, window, cx) -> out`, and `self` keeps the server's id
/// (a `u64`) at `guild`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ServerTooltip {
    pub render: usize,
    pub guild: isize,
}

/// Where the server list keeps the server that is open ([`crate::locate::rail::open_server`]):
/// an `Option<GuildId>` in `Rail`, its tag (1 when a server is open) a whole word at `field` and
/// the server's id at `field + 8`, read by the entry function `item` (an RVA), whose second
/// argument is the `Rail`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OpenServer {
    pub item: usize,
    pub field: isize,
}

/// The server list's entry function and render, with where its list state sits (RVAs and field
/// offsets, [`crate::locate::rail`]): the buttons under Home (2.4.24) draw in the entry function
/// and make the list measure its entries anew from the render.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Rail {
    /// `fn(out, &Rail, index, u32, bool, window, cx) -> out`, which draws entry `index`.
    pub item: usize,
    /// `fn(out, &Rail, window, cx) -> out`, the list's render.
    pub render: usize,
    /// Where `Rail` keeps its `ListState` (a pointer to the box of an `Rc<RefCell<_>>`).
    pub field: isize,
    /// Where that box keeps the `RefCell`'s borrow count.
    pub borrow: isize,
    /// `ListState::remeasure(&self)`.
    pub remeasure: usize,
}

/// A one-instruction rewrite of the client's code ([`CodePatch`] with its site as an RVA): `len`
/// bytes at `site`, `shipped` as the build has them and `patched` as the plugin wants them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Patch {
    pub site: usize,
    pub len: usize,
    pub shipped: [u8; 8],
    pub patched: [u8; 8],
}

impl Patch {
    fn of(found: CodePatch, rva: impl Fn(usize) -> usize) -> Patch {
        Patch {
            site: rva(found.site),
            len: found.len,
            shipped: found.shipped,
            patched: found.patched,
        }
    }

    /// The bytes the build has at `site`.
    pub fn shipped(&self) -> &[u8] {
        &self.shipped[..self.len.min(8)]
    }

    /// The bytes that replace them.
    pub fn patched(&self) -> &[u8] {
        &self.patched[..self.len.min(8)]
    }
}

/// What the 2.4.23 plugins that change the client's behaviour patch or replace, each located on
/// its own: a miss turns off only the plugin (or the switch) that needs it. RVAs.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Tweaks {
    /// SpotifyTweaks `keepPlayingInVoice`: the entry of the function that pauses Spotify after
    /// 30 s of talking in voice, made to return at once.
    pub spotify_auto_pause: Found<Patch>,
    /// SpotifyTweaks `keepActivityWhenIdle`: the presence builder's idle test, made to keep the
    /// Spotify activity.
    pub spotify_idle_activity: Found<Patch>,
    /// MoreQuickReactions: the RVA of the message hover bar's quick reaction count (the `3` of its
    /// `take(3)`) and the four code bytes that hold it — an `imm32` on x86-64, a `movz` on arm64.
    /// The count is set from config, so the loader rewrites these bytes rather than sigs building a
    /// finished patch.
    pub quick_reactions: Found<(usize, [u8; 4])>,
    /// SendAndForget: the entry of the function the forward dialog calls to open the one
    /// destination's channel, made to return at once.
    pub stay_after_forward: Found<Patch>,
    /// HideComposerButtons `gift`: the branch that leaves the chat bar's Nitro gift button out,
    /// made unconditional.
    pub composer_gift: Found<Patch>,
    /// AlwaysExpandRoles: the two patches that draw every role of a profile popout and leave
    /// out the "View All Roles" button (`locate::profile_roles`), in the order to write them.
    pub expand_roles: Found<[Patch; 2]>,
    /// DisableCallIdle `dmCall`: the entry of the solo DM call timer's `poll`, made to end its
    /// future at once.
    pub call_idle_dm: Found<Patch>,
    /// DisableCallIdle `guildAfk`: the entries of the server AFK move and disconnect timers'
    /// `poll`s, made to end their futures at once, in that order.
    pub call_idle_afk: Found<[Patch; 2]>,
    /// NoPendingCount `hideFriendRequestsCount`: the friend requests count made to answer 0, at
    /// its entry on x86-64, and on macOS arm64 at the end of it and of the Home count's and badge's
    /// copies of it (`locate::counts::friend_requests_patches`), in that order.
    pub no_friend_count: Found<Vec<Patch>>,
    /// NoAnimations `messageFade`: the two calls to Mana's instant-motion check in the message
    /// arrival and deleted row renders, made to answer true, in that order.
    pub no_message_fade: Found<[Patch; 2]>,
    /// NoOnboardingDelay: the two 3-second waits of a server's onboarding page, made zero
    /// (`locate::onboarding`), in address order.
    pub onboarding_delay: Found<[Patch; 2]>,
    /// ColorSighted: the status mark's geometry function made to see every status as online
    /// (`locate::color_sighted`), in address order.
    pub status_shape: Found<[Patch; 2]>,
    /// DontRoundMyTimestamps: relative timestamps rounded down (`locate::relative_time`), the
    /// six rounds of `relativeTime` and the next-change one made `floor`, then its `0.5` read at
    /// a `1.0`, in that order.
    pub round_down: Found<[Patch; 8]>,
    /// StreamerModeOnStream: the client's own `set_streamer_mode(enabled, automatic, cx)`
    /// (`locate::streamer_mode`), which `Host::set_streamer_mode` calls. Not a patch.
    pub streamer_mode: Found<usize>,
    /// FakeNitro `enableStreamQualityBypass`: one 4-byte patch per gated row of Phoenix's static
    /// `ApplicationStreamSettingRequirements` tables (`locate::stream::requirement_gates`), each
    /// opening the row's premium gates, in address order.
    #[serde(default = "stream_gates_not_run")]
    pub stream_gates: Found<Vec<Patch>>,
    /// FakeNitro `enableStreamQualityBypass`, the viewer tile's "HD" button: the premium check
    /// `can_use_hd_stream` answering true (`locate::stream::hd_gate_patch`), which the tile's
    /// quality state reads besides the tables above.
    #[serde(default = "stream_hd_not_run")]
    pub stream_hd: Found<Patch>,
    /// AlwaysAnimate: the `animate_emoji` setting's getter answering true
    /// (`locate::animate::emoji_patch`).
    #[serde(default = "animate_not_run")]
    pub animate_emoji: Found<Patch>,
    /// AlwaysAnimate: the `gif_auto_play` setting's getter answering true
    /// (`locate::animate::gif_patch`).
    #[serde(default = "animate_not_run")]
    pub animate_gifs: Found<Patch>,
    /// AlwaysAnimate: the `animate_stickers` setting's getter answering "always animate"
    /// (`locate::animate::sticker_patch`).
    #[serde(default = "animate_not_run")]
    pub animate_stickers: Found<Patch>,
    /// BetterSettings `disableFade`: the layer host's open, close and sidebar fade branches
    /// rewritten so the settings layers show and go at once (`locate::settings_fade`), in that
    /// order.
    #[serde(default = "settings_fade_not_run")]
    pub settings_fade: Found<[Patch; 3]>,
    /// The `Svg` element builders, as RVAs: what draws PhoeCord's icon buttons with the client's
    /// bundled icons (`locate::svg`). Not a patch; here so a miss is no failed build check.
    pub svg: Found<crate::locate::svg::SvgBuilders>,
    /// GPUI's `Img` builders (`locate::image`), as RVAs: `img(&str)` makes a picture from a URL
    /// the client's HTTP client loads, which the theme's background picture is drawn with where
    /// the client's own image element is not located (arm64). Not a patch; here so a miss is no
    /// failed build check.
    #[serde(default = "img_not_run")]
    pub img: Found<crate::locate::image::ImgBuilders>,
    /// HideNitroClutter: the Nitro Home row's slot above the DM list
    /// (`locate::home_nav`), its address and its `visible` function as RVAs (0 for none).
    #[serde(default = "nav_not_run")]
    pub nav_nitro: Found<NavSlot>,
    /// HideNitroClutter: the Shop row's slot.
    #[serde(default = "nav_not_run")]
    pub nav_shop: Found<NavSlot>,
    /// HideNitroClutter: the Quests row's slot.
    #[serde(default = "nav_not_run")]
    pub nav_quests: Found<NavSlot>,
    /// HideNitroClutter: the "In case you missed it" row's slot.
    #[serde(default = "nav_not_run")]
    pub nav_icymi: Found<NavSlot>,
}

fn nav_not_run() -> Found<NavSlot> {
    Err("not run on this cached result".into())
}

fn img_not_run() -> Found<crate::locate::image::ImgBuilders> {
    Err("not run on this cached result".into())
}

/// The names [`Tweaks::report`] prints, in its order.
pub const TWEAK_NAMES: &[&str] = &[
    "spotify_auto_pause",
    "spotify_idle_activity",
    "quick_reactions",
    "stay_after_forward",
    "composer_gift",
    "expand_roles",
    "call_idle_dm",
    "call_idle_afk",
    "no_friend_count",
    "no_message_fade",
    "onboarding_delay",
    "status_shape",
    "round_down",
    "streamer_mode",
    "stream_gates",
    "stream_hd",
    "animate_emoji",
    "animate_gifs",
    "animate_stickers",
    "settings_fade",
    "svg",
    "img",
    "nav_nitro",
    "nav_shop",
    "nav_quests",
    "nav_icymi",
];

impl Tweaks {
    /// Every tweak missed for the same reason.
    pub fn missed(why: &str) -> Tweaks {
        Tweaks {
            spotify_auto_pause: Err(why.to_owned()),
            spotify_idle_activity: Err(why.to_owned()),
            quick_reactions: Err(why.to_owned()),
            stay_after_forward: Err(why.to_owned()),
            composer_gift: Err(why.to_owned()),
            expand_roles: Err(why.to_owned()),
            call_idle_dm: Err(why.to_owned()),
            call_idle_afk: Err(why.to_owned()),
            no_friend_count: Err(why.to_owned()),
            no_message_fade: Err(why.to_owned()),
            onboarding_delay: Err(why.to_owned()),
            status_shape: Err(why.to_owned()),
            round_down: Err(why.to_owned()),
            streamer_mode: Err(why.to_owned()),
            stream_gates: Err(why.to_owned()),
            stream_hd: Err(why.to_owned()),
            animate_emoji: Err(why.to_owned()),
            animate_gifs: Err(why.to_owned()),
            animate_stickers: Err(why.to_owned()),
            settings_fade: Err(why.to_owned()),
            svg: Err(why.to_owned()),
            img: Err(why.to_owned()),
            nav_nitro: Err(why.to_owned()),
            nav_shop: Err(why.to_owned()),
            nav_quests: Err(why.to_owned()),
            nav_icymi: Err(why.to_owned()),
        }
    }

    /// Runs every tweak's locator on `ix`; `rva` turns an address into an RVA.
    fn locate(ix: &Index<'_>, rva: impl Fn(usize) -> usize + Copy) -> Tweaks {
        use crate::locate::{
            animate, call_idle, color_sighted, composer, counts, forward, message_fade, onboarding,
            profile_roles, reactions, relative_time, settings_fade, spotify, streamer_mode,
        };
        Tweaks {
            spotify_auto_pause: spotify::auto_pause(ix).map(|p| Patch::of(p, rva)),
            spotify_idle_activity: spotify::idle_activity(ix).map(|p| Patch::of(p, rva)),
            quick_reactions: reactions::quick_reaction_take(ix).and_then(|site| {
                let code: [u8; 4] = ix
                    .image
                    .read(site, 4)
                    .and_then(|b| b.try_into().ok())
                    .ok_or_else(|| format!("quick reaction count at {site:#x} unreadable"))?;
                Ok((rva(site), code))
            }),
            stay_after_forward: forward::stay_after_forward(ix).map(|p| Patch::of(p, rva)),
            composer_gift: composer::composer_gift(ix).map(|p| Patch::of(p, rva)),
            expand_roles: profile_roles::expand_roles(ix).map(|p| p.map(|p| Patch::of(p, rva))),
            call_idle_dm: call_idle::dm_idle_patch(ix).map(|p| Patch::of(p, rva)),
            call_idle_afk: call_idle::guild_afk_patches(ix).map(|p| p.map(|p| Patch::of(p, rva))),
            no_friend_count: counts::friend_requests_patches(ix)
                .map(|all| all.into_iter().map(|p| Patch::of(p, rva)).collect()),
            no_message_fade: message_fade::fade_patches(ix).map(|p| p.map(|p| Patch::of(p, rva))),
            onboarding_delay: onboarding::delay_patches(ix).map(|p| p.map(|p| Patch::of(p, rva))),
            status_shape: color_sighted::shape_patches(ix).map(|p| p.map(|p| Patch::of(p, rva))),
            round_down: relative_time::floor_patches(ix).map(|p| p.map(|p| Patch::of(p, rva))),
            streamer_mode: streamer_mode::set_streamer_mode(ix).map(rva),
            stream_gates: crate::locate::stream::requirement_gates(ix)
                .map(|all| all.into_iter().map(|p| Patch::of(p, rva)).collect()),
            stream_hd: crate::locate::stream::hd_gate_patch(ix).map(|p| Patch::of(p, rva)),
            animate_emoji: animate::emoji_patch(ix).map(|p| Patch::of(p, rva)),
            animate_gifs: animate::gif_patch(ix).map(|p| Patch::of(p, rva)),
            animate_stickers: animate::sticker_patch(ix).map(|p| Patch::of(p, rva)),
            settings_fade: settings_fade::fade_patches(ix).map(|p| p.map(|p| Patch::of(p, rva))),
            svg: crate::locate::svg::svg_builders(ix).map(|s| crate::locate::svg::SvgBuilders {
                new: rva(s.new),
                path: rva(s.path),
                into_any: rva(s.into_any),
                ..s
            }),
            img: crate::locate::gpui::gpui(ix)
                .and_then(|gpui| crate::locate::gpui_layout::gpui_layouts(ix, &gpui))
                .and_then(|layouts| {
                    crate::locate::image::img_builders(ix, layouts.div.interactivity_size)
                })
                .map(|i| crate::locate::image::ImgBuilders {
                    new: rva(i.new),
                    into_any: rva(i.into_any),
                    ..i
                }),
            nav_nitro: nav(ix, Row::Nitro, rva),
            nav_shop: nav(ix, Row::Shop, rva),
            nav_quests: nav(ix, Row::Quests, rva),
            nav_icymi: nav(ix, Row::Icymi, rva),
        }
    }

    /// One line per tweak, `(name, Ok(RVA) or Err(why))`, in [`TWEAK_NAMES`]' order. Kept apart
    /// from [`Targets::report`]: a plugin's miss is not a failed build check.
    pub fn report(&self) -> Vec<(&'static str, Result<String, String>)> {
        let patch = |p: &Found<Patch>| {
            p.as_ref()
                .map(|p| {
                    format!(
                        "{:#010x} {:02x?} -> {:02x?}",
                        p.site,
                        p.shipped(),
                        p.patched()
                    )
                })
                .map_err(Clone::clone)
        };
        let pair = |p: &Found<[Patch; 2]>| {
            p.as_ref()
                .map(|[a, b]| {
                    let one = |p: &Patch| {
                        format!(
                            "{:#010x} {:02x?} -> {:02x?}",
                            p.site,
                            p.shipped(),
                            p.patched()
                        )
                    };
                    format!("{}; {}", one(a), one(b))
                })
                .map_err(Clone::clone)
        };
        vec![
            ("spotify_auto_pause", patch(&self.spotify_auto_pause)),
            ("spotify_idle_activity", patch(&self.spotify_idle_activity)),
            (
                "quick_reactions",
                self.quick_reactions
                    .as_ref()
                    .map(|(site, code)| format!("{site:#010x} {code:02x?}"))
                    .map_err(Clone::clone),
            ),
            ("stay_after_forward", patch(&self.stay_after_forward)),
            ("composer_gift", patch(&self.composer_gift)),
            ("expand_roles", pair(&self.expand_roles)),
            ("call_idle_dm", patch(&self.call_idle_dm)),
            ("call_idle_afk", pair(&self.call_idle_afk)),
            (
                "no_friend_count",
                self.no_friend_count
                    .as_ref()
                    .map(|all| {
                        all.iter()
                            .map(|p| format!("{:#010x}", p.site))
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .map_err(Clone::clone),
            ),
            ("no_message_fade", pair(&self.no_message_fade)),
            ("onboarding_delay", pair(&self.onboarding_delay)),
            ("status_shape", pair(&self.status_shape)),
            (
                "round_down",
                self.round_down
                    .as_ref()
                    .map(|all| {
                        all.iter()
                            .map(|p| {
                                format!(
                                    "{:#010x} {:02x?} -> {:02x?}",
                                    p.site,
                                    p.shipped(),
                                    p.patched()
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("; ")
                    })
                    .map_err(Clone::clone),
            ),
            (
                "streamer_mode",
                self.streamer_mode
                    .as_ref()
                    .map(|v| format!("{v:#010x}"))
                    .map_err(Clone::clone),
            ),
            (
                "stream_gates",
                self.stream_gates
                    .as_ref()
                    .map(|all| {
                        all.iter()
                            .map(|p| format!("{:#010x}", p.site))
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .map_err(Clone::clone),
            ),
            (
                "stream_hd",
                self.stream_hd
                    .as_ref()
                    .map(|p| format!("{:#010x}", p.site))
                    .map_err(Clone::clone),
            ),
            ("animate_emoji", patch(&self.animate_emoji)),
            ("animate_gifs", patch(&self.animate_gifs)),
            ("animate_stickers", patch(&self.animate_stickers)),
            (
                "settings_fade",
                self.settings_fade
                    .as_ref()
                    .map(|all| {
                        all.iter()
                            .map(|p| {
                                format!(
                                    "{:#010x} {:02x?} -> {:02x?}",
                                    p.site,
                                    p.shipped(),
                                    p.patched()
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("; ")
                    })
                    .map_err(Clone::clone),
            ),
            (
                "svg",
                self.svg
                    .as_ref()
                    .map(|s| format!("{s:x?}"))
                    .map_err(Clone::clone),
            ),
            (
                "img",
                self.img
                    .as_ref()
                    .map(|i| format!("{i:x?}"))
                    .map_err(Clone::clone),
            ),
            ("nav_nitro", nav_line(&self.nav_nitro)),
            ("nav_shop", nav_line(&self.nav_shop)),
            ("nav_quests", nav_line(&self.nav_quests)),
            ("nav_icymi", nav_line(&self.nav_icymi)),
        ]
    }
}

/// A row's slot found by `locate::home_nav`, as RVAs (a null `visible` stays 0).
fn nav(ix: &Index<'_>, row: Row, rva: impl Fn(usize) -> usize) -> Found<NavSlot> {
    crate::locate::home_nav::nav_slot(ix, row).map(|n| NavSlot {
        slot: rva(n.slot),
        visible: if n.visible == 0 { 0 } else { rva(n.visible) },
    })
}

/// [`Tweaks::report`]'s line for a row's slot.
fn nav_line(n: &Found<NavSlot>) -> Result<String, String> {
    n.as_ref()
        .map(|n| format!("{:#010x} (visible {:#x})", n.slot, n.visible))
        .map_err(Clone::clone)
}

impl Targets {
    /// Whether everything a full start rests on was found: the transport (`send`, the allocator,
    /// the gateway's frames and `send_text`, the frame requests, `ClientState`) and the struct
    /// layouts the settings surface reads. A build where this holds starts with every hook
    /// (`[phoenix] gate_only = "auto"`), each of which still turns off alone when its own target
    /// misses.
    #[must_use]
    pub fn core_found(&self) -> bool {
        self.http.is_ok()
            && self.allocator.is_ok()
            && self.gateway_frames.is_ok()
            && self.gateway_send_text.is_ok()
            && self.frames.is_ok()
            && self.client_state.is_ok()
            && self.layouts.switch_row.is_ok()
            && self.layouts.settings_page_byte.is_ok()
    }

    /// Targets that all miss with `why`.
    fn missed_all(why: &str) -> Targets {
        let not_x86 = || why.to_owned();
        Targets {
            http: Err(not_x86()),
            allocator: Err(not_x86()),
            gateway_frames: Err(not_x86()),
            gateway_send: Err(not_x86()),
            gateway_send_text: Err(not_x86()),
            frames: Err(not_x86()),
            bytes_static: Err(not_x86()),
            client_state: Err(not_x86()),
            mana_theme: Err(not_x86()),
            overlay_render: Err(not_x86()),
            tweaks: Tweaks::missed(&not_x86()),
            calls: Err(not_x86()),
            collapse_channels: Err(not_x86()),
            sound_play: Err(not_x86()),
            gif_send: Err(not_x86()),
            voice_join: Err(not_x86()),
            ctrl_enter: Err(not_x86()),
            text_selection: Err(not_x86()),
            resolve_font: Err(not_x86()),
            pane_commands: Err(not_x86()),
            user_menu: Err(not_x86()),
            rail: Err(not_x86()),
            open_server: Err(not_x86()),
            server_tooltip: Err(not_x86()),
            mosaic: Err(not_x86()),
            folder_grid: Err(not_x86()),
            taskbar_overlay: Err(not_x86()),
            tray_icon: Err(not_x86()),
            avatar_viewer: Err(not_x86()),
            mention_avatars: Err(not_x86()),
            image_into_any: Err(not_x86()),
            view_renders: Vec::new(),
            table: Vec::new(),
            layouts: crate::table::Layouts::missed(&not_x86()),
            settings_page: Err(not_x86()),
            access_gate: Err(not_x86()),
            access_enforced: Err(not_x86()),
            element_ids: Err(not_x86()),
            element_rules: Err(not_x86()),
            add_fonts: Err(not_x86()),
            window_refresh: Err(not_x86()),
            layout_bounds: Err(not_x86()),
        }
    }

    /// Runs every target's locator on `ix`: an x86-64 Windows image whose function table carries
    /// its image base, or an x86-64 Linux ELF (System V), a PIE linked at 0, whose RVAs are its
    /// link addresses (task 3.4.2).
    pub fn locate(ix: &Index<'_>) -> Targets {
        let base = match (ix.isa, ix.image.pdata) {
            (Isa::X86_64 { win64: true }, Some(pdata)) => pdata.image_base,
            (Isa::X86_64 { win64: false }, None)
                if ix.image.format == crate::image::Format::Elf =>
            {
                0
            }
            // macOS Phoenix (P.89): RVAs from `__TEXT`, where dyld puts the Mach header (the
            // base `LC_FUNCTION_STARTS` counts from; the image's segments are its sections).
            // Every locator runs; the ones that decode x86-64 code answer that they miss.
            (Isa::Aarch64, _) if ix.image.format == crate::image::Format::MachO => {
                match ix.image.function_starts.as_ref() {
                    Some(starts) => starts.text,
                    None => {
                        return Targets::missed_all("a Mach-O without LC_FUNCTION_STARTS");
                    }
                }
            }
            _ => return Targets::missed_all("not an x86-64 Windows or Linux image"),
        };
        let rva = |addr: usize| addr.wrapping_sub(base);
        let http = crate::locate::http::http_transport(ix);
        let allocator = match &http {
            Ok(found) => match (found.host_alloc, found.host_dealloc) {
                (Some(alloc), Some(dealloc)) => Ok(Allocator { alloc, dealloc }),
                _ => Err("the host allocator was not found from send".to_owned()),
            },
            Err(_) => Err("needs the http transport".to_owned()),
        };
        let frames = allocator
            .as_ref()
            .map_err(|_| "needs the host allocator".to_owned())
            .and_then(|a| transport::frame_requests(ix, a.alloc))
            .map(|f| transport::FrameRequests {
                schedule: rva(f.schedule),
                callbacks: f.callbacks,
                closure_vtable: rva(f.closure_vtable),
                notify: rva(f.notify),
            });
        Targets {
            http: http.map(|h| Http {
                send: rva(h.send_fn),
                poll_vtable: rva(h.poll_vtable),
                poll: rva(h.poll_fn),
                request: h.request,
                response: h.response,
            }),
            allocator: allocator.map(|a| Allocator {
                alloc: rva(a.alloc),
                dealloc: rva(a.dealloc),
            }),
            gateway_frames: transport::gateway_frames(ix).map(|g| transport::GatewayFrames {
                inflate: rva(g.inflate),
                frame: rva(g.frame),
            }),
            gateway_send: transport::gateway_send(ix).map(rva),
            gateway_send_text: transport::gateway_send_text(ix).map(rva),
            frames,
            bytes_static: transport::bytes_static(ix).map(rva),
            client_state: transport::client_state(ix).map(rva),
            mana_theme: crate::locate::mana_theme::mana_theme(ix).map(|t| ManaTheme {
                set_global: rva(t.set_global),
                global: rva(t.global),
                sync_pool: rva(t.sync_pool),
                sync_theme: rva(t.sync_theme),
                drop_in_place: rva(t.drop_in_place),
                get_mut: rva(t.get_mut),
                ..t
            }),
            overlay_render: overlay_render(ix).map(|o| OverlayRender {
                render: rva(o.render),
                ..o
            }),
            tweaks: Tweaks::locate(ix, rva),
            calls: crate::locate::calls::call_buttons(ix).map(|c| CallButtons {
                func: rva(c.func),
                video: c.video,
            }),
            collapse_channels: crate::locate::channel::channel_sidebar(ix).map(|cs| rva(cs.column)),
            sound_play: crate::locate::sounds::play(ix).map(rva),
            gif_send: crate::locate::gif_send::send(ix).map(rva),
            voice_join: crate::locate::voice_join::voice_join(ix).map(|v| VoiceJoin {
                joins: v.joins.into_iter().map(rva).collect(),
                ..v
            }),
            ctrl_enter: crate::locate::ctrl_enter::ctrl_enter(ix).map(|c| CtrlEnter {
                dispatch: rva(c.dispatch),
                drop_event: rva(c.drop_event),
                observer: rva(c.observer),
                render: rva(c.render),
                div_id: rva(c.div_id),
                ..c
            }),
            text_selection: crate::locate::text_selection::text_selection(ix.image),
            resolve_font: crate::locate::resolve_font(ix).map(|f| rva(f.start)),
            pane_commands: crate::locate::chat::pane_commands(ix).map(|p| PaneCommands {
                reply: rva(p.reply),
                edit: rva(p.edit),
                ..p
            }),
            user_menu: crate::locate::menu::user_menu_builder(ix).map(rva),
            rail: crate::locate::rail::item(ix).and_then(|item| {
                let list = crate::locate::rail::list(ix)?;
                Ok(Rail {
                    item: rva(item),
                    render: rva(list.render),
                    field: list.field,
                    borrow: list.borrow,
                    remeasure: rva(list.remeasure),
                })
            }),
            open_server: crate::locate::rail::open_server(ix).map(|o| OpenServer {
                item: rva(o.item),
                field: o.field,
            }),
            server_tooltip: crate::locate::server_tooltip::tooltip(ix).map(|t| ServerTooltip {
                render: rva(t.render),
                guild: t.guild,
            }),
            mosaic: crate::locate::mosaic::mosaic(ix).map(|m| Mosaic {
                func: rva(m.func),
                child: rva(m.child),
                ..m
            }),
            folder_grid: crate::locate::folder_icon::checked(ix).map(|g| FolderGrid {
                grid: rva(g.grid),
                layer: rva(g.layer),
                source: rva(g.source),
                folder_id: rva(g.folder_id),
                ..g
            }),
            taskbar_overlay: crate::locate::system_badge::taskbar_overlay(ix).map(rva),
            tray_icon: crate::locate::system_badge::tray_icon(ix).map(|t| TrayIcon {
                picker: rva(t.picker),
                ..t
            }),
            mention_avatars: crate::locate::mention_avatars::mention_avatars(ix).map(|m| {
                MentionAvatars {
                    walk: rva(m.walk),
                    run_push: rva(m.run_push),
                    inline_push: rva(m.inline_push),
                    emoji_url: rva(m.emoji_url),
                    ..m
                }
            }),
            avatar_viewer: crate::locate::media_viewer::avatar_viewer(ix).map(|v| AvatarViewer {
                build: rva(v.build),
                ..v
            }),
            image_into_any: crate::locate::image::image_into_any(ix)
                .map(|(f, size)| (rva(f), size)),
            view_renders: view_renders(ix, rva),
            table: crate::table::locate(ix, &rva),
            settings_page: crate::locate::settings_page::settings_page(ix).map(|s| {
                SettingsPageFns {
                    render: rva(s.render),
                    switch_row: rva(s.switch_row),
                    switch_label: rva(s.switch_label),
                    switch_into_any: rva(s.switch_into_any),
                }
            }),
            access_gate: crate::locate::access_gate(ix).map(|f| rva(f.start)),
            access_enforced: crate::locate::access_enforced(ix).map(|f| rva(f.start)),
            element_ids: crate::locate::elements::element_ids(ix).map(|e| ElementIds {
                layout: ElementLayout {
                    div_layout: rva(e.layout.div_layout),
                    children_layout: rva(e.layout.children_layout),
                    ..e.layout
                },
                ..e
            }),
            element_rules: crate::locate::elements::element_rules(ix).map(|e| e.map_code(rva)),
            add_fonts: crate::locate::add_fonts(ix).map(rva),
            window_refresh: crate::locate::frames::window_refresh(ix).map(|w| WindowRefresh {
                set_dirty: rva(w.set_dirty),
                ..w
            }),
            layout_bounds: crate::locate::elements::layout_bounds(ix).map(rva),
            layouts: crate::table::Layouts::locate(ix, &rva),
        }
    }

    /// `call_buttons`, `channel_sidebar`'s column, `pane_commands`, `avatar_viewer`, `mosaic`,
    /// `folder_grid` and `mention_avatars`, apart from [`Targets::report`] like
    /// [`Tweaks::report`]: a plugin's miss is not a failed build check.
    pub fn calls_report(&self) -> Vec<(&'static str, Result<String, String>)> {
        vec![
            (
                "call_buttons",
                self.calls
                    .as_ref()
                    .map(|c| format!("{:#010x} (video +{:#x})", c.func, c.video))
                    .map_err(Clone::clone),
            ),
            (
                "resolve_font",
                self.resolve_font
                    .as_ref()
                    .map(|&v| format!("{v:#010x}"))
                    .map_err(Clone::clone),
            ),
            (
                "sound_play",
                self.sound_play
                    .as_ref()
                    .map(|&v| format!("{v:#010x}"))
                    .map_err(Clone::clone),
            ),
            (
                "ctrl_enter",
                self.ctrl_enter
                    .as_ref()
                    .map(|c| {
                        format!(
                            "dispatch {:#010x}, observer {:#010x} ({:?}), {} {:#010x} (editor +{:#x}), Div::id {:#010x}",
                            c.dispatch,
                            c.observer,
                            c.observer_args,
                            if c.bar { "button row" } else { "field render" },
                            c.render,
                            c.editor,
                            c.div_id
                        )
                    })
                    .map_err(Clone::clone),
            ),
            (
                "gif_send",
                self.gif_send
                    .as_ref()
                    .map(|&v| format!("{v:#010x}"))
                    .map_err(Clone::clone),
            ),
            (
                "voice_join",
                self.voice_join
                    .as_ref()
                    .map(|v| {
                        let joins: Vec<String> =
                            v.joins.iter().map(|j| format!("{j:#010x}")).collect();
                        format!("{} (channel at arg {})", joins.join(", "), v.channel_arg)
                    })
                    .map_err(Clone::clone),
            ),
            (
                "channel_sidebar_column",
                self.collapse_channels
                    .as_ref()
                    .map(|&v| format!("{v:#010x}"))
                    .map_err(Clone::clone),
            ),
            (
                "server_list",
                self.rail
                    .as_ref()
                    .map(|r| {
                        format!(
                            "entries {:#010x}, render {:#010x}, remeasure {:#010x} (list +{:#x}, borrow +{:#x})",
                            r.item, r.render, r.remeasure, r.field, r.borrow
                        )
                    })
                    .map_err(Clone::clone),
            ),
            (
                "open_server",
                self.open_server
                    .as_ref()
                    .map(|o| format!("entries {:#010x}, open server at +{:#x}", o.item, o.field))
                    .map_err(Clone::clone),
            ),
            (
                "server_tooltip",
                self.server_tooltip
                    .as_ref()
                    .map(|t| format!("render {:#010x}, server id at +{:#x}", t.render, t.guild))
                    .map_err(Clone::clone),
            ),
            (
                "pane_commands",
                self.pane_commands
                    .as_ref()
                    .map(|p| format!("reply {:#010x}, edit {:#010x}", p.reply, p.edit))
                    .map_err(Clone::clone),
            ),
            (
                "avatar_viewer",
                self.avatar_viewer
                    .as_ref()
                    .map(|v| {
                        format!(
                            "{:#010x}, items +{:#x}, hide options +{:#x}, copy +{:#x}, save +{:#x}",
                            v.build, v.items, v.hide_options, v.copy, v.save
                        )
                    })
                    .map_err(Clone::clone),
            ),
            (
                "mosaic",
                self.mosaic
                    .as_ref()
                    .map(|m| {
                        format!(
                            "{:#010x}, child {:#010x}, items +{:#x}/+{:#x}, stride {:#x}",
                            m.func, m.child, m.items_ptr, m.items_len, m.stride
                        )
                    })
                    .map_err(Clone::clone),
            ),
            (
                "taskbar_overlay",
                self.taskbar_overlay
                    .as_ref()
                    .map(|f| format!("{f:#010x}"))
                    .map_err(Clone::clone),
            ),
            (
                "tray_icon",
                self.tray_icon
                    .as_ref()
                    .map(|t| format!("{:#010x} (unread {}, plain {})", t.picker, t.unread, t.plain))
                    .map_err(Clone::clone),
            ),
            (
                "folder_grid",
                self.folder_grid
                    .as_ref()
                    .map(|g| {
                        format!(
                            "{:#010x} ({:?} args{}), layer {:#010x} (mask {:#x}), source {:#010x}, \
                             {:x?}",
                            g.grid,
                            g.args,
                            if g.takes_name { ", with the name" } else { "" },
                            g.layer,
                            g.mask_size,
                            g.source,
                            g.layout
                        )
                    })
                    .map_err(Clone::clone),
            ),
            (
                "mention_avatars",
                self.mention_avatars
                    .as_ref()
                    .map(|m| {
                        format!(
                            "walk {:#010x}, run push {:#010x} ({} user runs), inline push \
                             {:#010x}, emoji URL {:#010x}",
                            m.walk, m.run_push, m.user_runs, m.inline_push, m.emoji_url
                        )
                    })
                    .map_err(Clone::clone),
            ),
            (
                "access_gate",
                self.access_gate
                    .as_ref()
                    .map(|&v| format!("{v:#010x}"))
                    .map_err(Clone::clone),
            ),
            (
                "access_enforced",
                self.access_enforced
                    .as_ref()
                    .map(|&v| format!("{v:#010x}"))
                    .map_err(Clone::clone),
            ),
            (
                "element_ids",
                self.element_ids
                    .as_ref()
                    .map(|e| {
                        format!(
                            "div layout {:#010x}, children {:#010x}, element id +{:#x}, \
                             interactivity +{:#x}, ID stack {:x?}, names {:x?}",
                            e.layout.div_layout,
                            e.layout.children_layout,
                            e.layout.element_id,
                            e.interactivity,
                            e.layout.id_stack,
                            e.layout.names
                        )
                    })
                    .map_err(Clone::clone),
            ),
            (
                "element_rules",
                self.element_rules
                    .as_ref()
                    .map(|e| {
                        let code = e
                            .code()
                            .iter()
                            .map(|(what, at)| format!("{what} {at:#010x}"))
                            .collect::<Vec<_>>()
                            .join(", ");
                        let miss = |part: &str, why: Option<&String>| {
                            why.map(|why| format!("; no {part} ({why})"))
                                .unwrap_or_default()
                        };
                        format!(
                            "{code}; styles {:x?}{}{}{}",
                            e.styles,
                            miss("svg layout", e.svg.as_ref().err()),
                            miss("layout request", e.nodes.as_ref().err()),
                            miss("paints", e.paints.as_ref().err()),
                        )
                    })
                    .map_err(Clone::clone),
            ),
            (
                "add_fonts",
                self.add_fonts
                    .as_ref()
                    .map(|&v| format!("{v:#010x}"))
                    .map_err(Clone::clone),
            ),
            (
                "window_refresh",
                self.window_refresh
                    .as_ref()
                    .map(|w| {
                        format!(
                            "set_dirty {:#010x}, invalidator +{:#x}, refreshing +{:#x}",
                            w.set_dirty, w.invalidator, w.refreshing
                        )
                    })
                    .map_err(Clone::clone),
            ),
            (
                "layout_bounds",
                self.layout_bounds
                    .as_ref()
                    .map(|&v| format!("{v:#010x}"))
                    .map_err(Clone::clone),
            ),
        ]
    }

    /// One line per target, `(name, Ok(RVAs) or Err(why))`, in a fixed order: what `phoecord sigs`
    /// and `phoecord check` print.
    pub fn report(&self) -> Vec<(&'static str, Result<String, String>)> {
        let hex = |v: usize| format!("{v:#010x}");
        let http = self.http.as_ref().map_err(Clone::clone);
        vec![
            ("http_send", http.clone().map(|h| hex(h.send))),
            (
                "http_poll",
                http.clone()
                    .map(|h| format!("vtable {} (poll {})", hex(h.poll_vtable), hex(h.poll))),
            ),
            (
                "http request layout",
                http.clone().map(|h| {
                    format!(
                        "body {:#x} url {:#x} method {:#x} size {:#x}",
                        h.request.body, h.request.url, h.request.method, h.request.size
                    )
                }),
            ),
            (
                "http response layout",
                http.and_then(|h| h.response.clone().map(|r| format!("{r:x?}"))),
            ),
            (
                "rust_alloc",
                self.allocator
                    .as_ref()
                    .map(|a| hex(a.alloc))
                    .map_err(Clone::clone),
            ),
            (
                "rust_dealloc",
                self.allocator
                    .as_ref()
                    .map(|a| hex(a.dealloc))
                    .map_err(Clone::clone),
            ),
            (
                "gateway_inflate",
                self.gateway_frames
                    .as_ref()
                    .map(|g| hex(g.inflate))
                    .map_err(Clone::clone),
            ),
            (
                "gateway_frame",
                self.gateway_frames
                    .as_ref()
                    .map(|g| hex(g.frame))
                    .map_err(Clone::clone),
            ),
            (
                "gateway_send",
                self.gateway_send
                    .as_ref()
                    .map(|v| hex(*v))
                    .map_err(Clone::clone),
            ),
            (
                "gateway_send_text",
                self.gateway_send_text
                    .as_ref()
                    .map(|v| hex(*v))
                    .map_err(Clone::clone),
            ),
            (
                "frame_schedule",
                self.frames
                    .as_ref()
                    .map(|f| format!("{} (callbacks +{:#x})", hex(f.schedule), f.callbacks))
                    .map_err(Clone::clone),
            ),
            (
                "app_notify",
                self.frames
                    .as_ref()
                    .map(|f| hex(f.notify))
                    .map_err(Clone::clone),
            ),
            (
                "bytes_static_vtable",
                self.bytes_static
                    .as_ref()
                    .map(|v| hex(*v))
                    .map_err(Clone::clone),
            ),
            (
                "client_state",
                self.client_state
                    .as_ref()
                    .map(|v| hex(*v))
                    .map_err(Clone::clone),
            ),
            (
                "overlay_render",
                self.overlay_render
                    .as_ref()
                    .map(|o| format!("{} ({} args)", hex(o.render), o.args))
                    .map_err(Clone::clone),
            ),
            (
                "mana_theme",
                self.mana_theme
                    .as_ref()
                    .map(|t| {
                        format!(
                            "set_global {} global {} sync {} pool {} drop {} get_mut {} \
                             size {:#x} colors {:#x} {:x?}",
                            hex(t.set_global),
                            hex(t.global),
                            hex(t.sync_theme),
                            hex(t.sync_pool),
                            hex(t.drop_in_place),
                            hex(t.get_mut),
                            t.size,
                            t.colors_size,
                            t.layout
                        )
                    })
                    .map_err(Clone::clone),
            ),
        ]
    }
}

/// `Workspace::render_overlays`, found through the GPUI builders and layouts the native modal's
/// locator needs; addresses, not RVAs.
fn overlay_render(ix: &Index<'_>) -> Found<OverlayRender> {
    let gpui = crate::locate::gpui::gpui(ix).map_err(|e| format!("needs the builders ({e})"))?;
    let layouts = crate::locate::gpui_layout::gpui_layouts(ix, &gpui)
        .map_err(|e| format!("needs the layouts ({e})"))?;
    let modal = crate::locate::modal::modal(ix, gpui.div_into_any, &layouts.div)?;
    Ok(OverlayRender {
        render: modal.overlay_render,
        args: modal.overlay_args,
    })
}
/// [`Targets::view_renders`]: every view of `VIEW_TYPES` found from its type name, given
/// `Div::into_any_element` from the GPUI builders; nothing when the builders miss.
fn view_renders(ix: &Index<'_>, rva: impl Fn(usize) -> usize) -> Vec<(String, Found<usize>)> {
    let Ok(gpui) = crate::locate::gpui::gpui(ix) else {
        return Vec::new();
    };
    crate::locate::views::VIEW_TYPES
        .iter()
        .map(|&(name, type_name)| {
            let found =
                crate::locate::views::view_render(ix, type_name.as_bytes(), gpui.div_into_any)
                    .map(&rva);
            // The root view's render closure is not reached by its type name on arm64: it is found
            // by what it draws.
            let found = match found {
                Err(_) if name == "app_render" && ix.isa == crate::index::Isa::Aarch64 => {
                    crate::locate::app::app_render(ix).map(&rva)
                }
                found => found,
            };
            (name.to_owned(), found)
        })
        .collect()
}
