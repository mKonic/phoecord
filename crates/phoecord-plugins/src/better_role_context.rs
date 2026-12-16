//! BetterRoleContext: more entries in a role's context menu (Vencord: BetterRoleContext).
//!
//! Ported from Vencord `src/plugins/betterRoleContext/index.tsx` (GPL-3.0-or-later, Copyright (c)
//! 2024 Vendicated and contributors; authors Ven, goodbee, nightmaresan). Vencord adds to the role
//! menu (a role in the user profile or the member list): "Copy Role Color" (the role's colour as `#rrggbb`, when
//! it has one), "View Role Icon" (the role's icon in the image viewer, in the format of the
//! `roleIconFileFormat` setting: png, webp or jpg, png by default), "Copy Role ID", and, with
//! the right permissions, "Edit Role" and "View Role Members".
//!
//! Here (task 2.4.14) the actions are the functions below ([`entries`], [`run`]), run on a role
//! as Discord sends it (`id`, `color` or `colors.primary_color`, `icon`).
//!
//! **The window** (task P.20). Phoenix's role menu is not located (2.3.11's menus are the
//! message, user, channel and server ones), so the role menu's entries live in a window: "Member
//! Roles" in a member's menu ([`MenuKind::User`], in a server) shows their roles one at a time,
//! highest first: the role's icon, name, colour and id, then the entries that apply to it
//! (Vencord's order) as buttons, and Previous / Next when there are several. The server's roles
//! are kept from `READY`, `GUILD_CREATE`, `GUILD_UPDATE` and the `GUILD_ROLE_*` events; the
//! member's role ids come from `GET /users/{id}/profile?guild_id=…`, the call the client makes
//! for a profile. Where no window can be drawn, the roles come as a notification.
//!
//! Not ported: the entries in the client's own role menu (a role pill in the profile or the
//! member list), until that menu is located: then a role [`MenuKind`] can call [`run`] directly;
//! "Edit Role" and "View Role Members", which open Discord's own server settings and member list,
//! which a plugin cannot open on Phoenix.

use crate::outside;
use crate::state::{dispatch_data, is_one_of};
use phoecord_core::plugin::HostResponse;
use phoecord_core::{
    ButtonTone, CloseReason, Event, EventKind, Host, Manifest, MenuEntry, MenuKind, Modal,
    ModalButton, ModalItem, Plugin, UiEvent, Val, Verdict,
};
use std::collections::HashMap;
use std::sync::Mutex;

const PLUGIN_ID: &str = "better_role_context";
/// The user menu's entry (task P.20): the member's roles, one at a time, with the role menu's
/// entries as buttons.
const MENU_ROLES: &str = "member_roles";
const WINDOW: &str = "member_roles";
const PREVIOUS: &str = "previous";
const NEXT: &str = "next";
const CLOSE: &str = "close";
/// A role icon's side in the window, in pixels.
const ICON_SIDE: u32 = 64;
/// The dispatches the server roles are kept from.
const EVENTS: &[&str] = &[
    "READY",
    "GUILD_CREATE",
    "GUILD_UPDATE",
    "GUILD_DELETE",
    "GUILD_ROLE_CREATE",
    "GUILD_ROLE_UPDATE",
    "GUILD_ROLE_DELETE",
];

/// The formats `roleIconFileFormat` offers, the first being the default.
pub const ICON_FORMATS: [&str; 3] = ["png", "webp", "jpg"];

/// An entry of a role's menu (Vencord's item ids are `vc-copy-role-color`, `vc-view-role-icon` and
/// `vc-better-role-context-copy-role-id`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    CopyColor,
    ViewIcon,
    CopyId,
}

impl Entry {
    const ALL: [Entry; 3] = [Entry::CopyColor, Entry::ViewIcon, Entry::CopyId];

    /// The window button's id.
    fn button(self) -> &'static str {
        match self {
            Entry::CopyColor => "copy_role_color",
            Entry::ViewIcon => "view_role_icon",
            Entry::CopyId => "copy_role_id",
        }
    }

    fn from_button(action: &str) -> Option<Entry> {
        Entry::ALL.into_iter().find(|e| e.button() == action)
    }

    /// The label's key in the plugin's strings.
    pub fn label(self) -> &'static str {
        match self {
            Entry::CopyColor => "menu-copy-role-color",
            Entry::ViewIcon => "menu-view-role-icon",
            Entry::CopyId => "menu-copy-role-id",
        }
    }
}

/// `role`'s colour as `#rrggbb`; `None` when it has none (0, as Discord sends "no colour").
pub fn color_string(role: &Val) -> Option<String> {
    let colour = role
        .at(&["colors", "primary_color"])
        .and_then(Val::as_i64)
        .or_else(|| role.get("color").and_then(Val::as_i64))
        .filter(|&c| c > 0)?;
    Some(format!("#{:06x}", colour & 0xff_ffff))
}

/// The format `roleIconFileFormat` names; anything else is png.
fn icon_format(host: &dyn Host) -> &'static str {
    host.setting("roleIconFileFormat")
        .and_then(|v| ICON_FORMATS.into_iter().find(|f| v.as_str() == Some(*f)))
        .unwrap_or(ICON_FORMATS[0])
}

/// The link of `role`'s icon in `format`; `None` when it has no icon.
pub fn icon_url(role: &Val, format: &str) -> Option<String> {
    let id = role.id_at(&["id"])?;
    let icon = role.str_at(&["icon"]).filter(|i| !i.is_empty())?;
    Some(format!(
        "https://cdn.discordapp.com/role-icons/{id}/{icon}.{format}"
    ))
}

/// The entries `role`'s menu gets, in Vencord's order.
pub fn entries(role: &Val) -> Vec<Entry> {
    let mut out = Vec::new();
    if color_string(role).is_some() {
        out.push(Entry::CopyColor);
    }
    if icon_url(role, ICON_FORMATS[0]).is_some() {
        out.push(Entry::ViewIcon);
    }
    if role.id_at(&["id"]).is_some() {
        out.push(Entry::CopyId);
    }
    out
}

/// What `entry` does for `role`: the colour goes to the clipboard, the icon to the browser; each
/// is shown as a notification where that cannot be done.
pub fn run(host: &mut dyn Host, entry: Entry, role: &Val) {
    let title = host.t(entry.label(), &[]);
    match entry {
        Entry::CopyColor => {
            if let Some(colour) = color_string(role) {
                outside::copy_or_tell(host, &title, &colour);
            }
        }
        Entry::ViewIcon => {
            if let Some(url) = icon_url(role, icon_format(host)) {
                outside::open_or_tell(host, &title, &url);
            }
        }
        Entry::CopyId => {
            if let Some(id) = role.id_at(&["id"]) {
                outside::copy_or_tell(host, &title, &id.to_string());
            }
        }
    }
}

/// Each server's roles as Discord sends them, by id; `@everyone` included.
#[derive(Default)]
struct Roles(HashMap<u64, HashMap<u64, Val>>);

impl Roles {
    fn guild(&mut self, g: &Val) {
        let (Some(id), Some(roles)) = (g.id_at(&["id"]), g.get("roles")) else {
            return;
        };
        let kept = self.0.entry(id).or_default();
        kept.clear();
        for r in roles.as_list() {
            if let Some(role) = r.id_at(&["id"]) {
                kept.insert(role, r.clone());
            }
        }
    }

    fn observe(&mut self, name: &str, d: &Val) {
        match name {
            "READY" => {
                self.0.clear();
                for g in d.get("guilds").map(Val::as_list).unwrap_or_default() {
                    self.guild(g);
                }
            }
            "GUILD_CREATE" | "GUILD_UPDATE" => self.guild(d),
            "GUILD_DELETE" => {
                // `unavailable: true` is an outage, not a leave.
                if d.get("unavailable").and_then(Val::as_bool) != Some(true)
                    && let Some(id) = d.id_at(&["id"])
                {
                    self.0.remove(&id);
                }
            }
            "GUILD_ROLE_CREATE" | "GUILD_ROLE_UPDATE" => {
                if let (Some(guild), Some(role)) = (d.id_at(&["guild_id"]), d.get("role"))
                    && let Some(id) = role.id_at(&["id"])
                {
                    self.0.entry(guild).or_default().insert(id, role.clone());
                }
            }
            "GUILD_ROLE_DELETE" => {
                if let (Some(guild), Some(role)) = (d.id_at(&["guild_id"]), d.id_at(&["role_id"]))
                    && let Some(roles) = self.0.get_mut(&guild)
                {
                    roles.remove(&role);
                }
            }
            _ => {}
        }
    }

    /// `ids`' roles in `guild` that are known, highest first, without `@everyone`.
    fn of(&self, guild: u64, ids: &[u64]) -> Vec<Val> {
        let Some(roles) = self.0.get(&guild) else {
            return Vec::new();
        };
        let mut out: Vec<Val> = ids
            .iter()
            .filter(|&&id| id != guild)
            .filter_map(|id| roles.get(id).cloned())
            .collect();
        let position = |r: &Val| r.get("position").and_then(Val::as_i64).unwrap_or(0);
        out.sort_by_key(|r| std::cmp::Reverse(position(r)));
        out
    }
}

/// The open window: a member's roles and the one shown.
struct Window {
    name: String,
    roles: Vec<Val>,
    at: usize,
}

#[derive(Default)]
struct State {
    roles: Roles,
    window: Option<Window>,
}

/// The window on its role: the role's name, colour, icon and id, Vencord's role menu entries
/// that apply to it as buttons, then Previous, Next and Close.
fn window(host: &dyn Host, w: &Window) -> Modal {
    let role = &w.roles[w.at];
    let at = (w.at + 1).to_string();
    let count = w.roles.len().to_string();
    let title = host.t(
        "member_roles-title",
        &[("name", &w.name), ("at", &at), ("count", &count)],
    );
    let mut m = Modal::new(WINDOW, title);
    if let Some(url) = icon_url(role, "png") {
        m = m.image(format!("{url}?size=128"), ICON_SIDE, ICON_SIDE);
    }
    let name = role.str_at(&["name"]).unwrap_or("?").to_string();
    m = m.text(name);
    let colour = color_string(role).unwrap_or_else(|| host.t("member_roles-no-colour", &[]));
    m = m.with(ModalItem::Muted(
        host.t("member_roles-colour", &[("value", &colour)]),
    ));
    let id = role
        .id_at(&["id"])
        .map(|i| i.to_string())
        .unwrap_or_default();
    m = m.with(ModalItem::Muted(
        host.t("member_roles-id", &[("value", &id)]),
    ));
    for entry in entries(role) {
        m = m.button(
            ModalButton::new(entry.button(), host.t(entry.label(), &[]))
                .tone(ButtonTone::Primary)
                .keep_open(),
        );
    }
    if w.roles.len() > 1 {
        m = m
            .button(ModalButton::new(PREVIOUS, host.t("member_roles-previous", &[])).keep_open())
            .button(ModalButton::new(NEXT, host.t("member_roles-next", &[])).keep_open());
    }
    m.button(ModalButton::new(CLOSE, host.t("member_roles-close", &[])))
}

/// A member's role ids and their name, from the profile the client also asks for.
fn member_roles(host: &mut dyn Host, guild: u64, user: u64) -> Result<(Vec<u64>, String), String> {
    let route = format!("/users/{user}/profile?guild_id={guild}");
    let body = match host.rest("GET", &route, None)? {
        HostResponse {
            status: 200..=299,
            body,
            ..
        } => body.unwrap_or(Val::Null),
        HostResponse { status, .. } => return Err(format!("HTTP {status}")),
    };
    let roles = body
        .at(&["guild_member", "roles"])
        .map(|r| r.as_list().iter().filter_map(Val::snowflake).collect())
        .unwrap_or_default();
    let name = ["nick", "global_name", "username"]
        .into_iter()
        .find_map(|k| {
            let path: &[&str] = if k == "nick" {
                &["guild_member", "nick"]
            } else {
                &["user", k]
            };
            body.str_at(path).filter(|s| !s.is_empty())
        })
        .unwrap_or("?")
        .to_string();
    Ok((roles, name))
}

pub struct BetterRoleContext {
    manifest: Manifest,
    state: Mutex<State>,
}

impl BetterRoleContext {
    pub fn new() -> BetterRoleContext {
        let mut m = Manifest::new(
            PLUGIN_ID,
            "BetterRoleContext",
            env!("CARGO_PKG_VERSION"),
            "Adds options to copy role color / edit role / view role icon when right clicking roles in the user profile or in the member list",
        );
        m.authors = vec!["Ven".into(), "goodbee".into(), "nightmaresan".into()];
        m.vencord = Some("BetterRoleContext".into());
        m.menu = vec![
            MenuEntry::new(MENU_ROLES, "menu-member-roles")
                .with_icon("Tag")
                .in_menu(MenuKind::User),
        ];
        BetterRoleContext {
            manifest: m,
            state: Mutex::new(State::default()),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The user menu's "Member Roles": the window on the member's highest role.
    fn open(&self, host: &mut dyn Host, guild: Option<u64>, user: u64) {
        let title = host.t("menu-member-roles", &[]);
        let Some(guild) = guild else {
            let body = host.t("member_roles-not-in-server", &[]);
            return host.notify(&title, &body);
        };
        let (ids, name) = match member_roles(host, guild, user) {
            Ok(found) => found,
            Err(e) => {
                let body = host.t("member_roles-failed", &[("error", &e)]);
                return host.notify(&title, &body);
            }
        };
        let roles = self.state().roles.of(guild, &ids);
        if roles.is_empty() {
            let body = host.t("member_roles-none", &[("name", &name)]);
            return host.notify(&title, &body);
        }
        let w = Window { name, roles, at: 0 };
        self.show(host, w);
    }

    /// Draws `w` (replacing the open window) and keeps it; without a window, the role list as a
    /// notification.
    fn show(&self, host: &mut dyn Host, w: Window) {
        let modal = window(host, &w);
        match host.open_modal(modal) {
            Ok(()) => self.state().window = Some(w),
            Err(e) => {
                host.log(&format!("better_role_context: no window ({e})"));
                let lines: Vec<String> = w
                    .roles
                    .iter()
                    .map(|r| {
                        let name = r.str_at(&["name"]).unwrap_or("?");
                        let id = r.id_at(&["id"]).unwrap_or(0);
                        match color_string(r) {
                            Some(c) => format!("{name} ({c}, {id})"),
                            None => format!("{name} ({id})"),
                        }
                    })
                    .collect();
                let title = host.t("menu-member-roles", &[]);
                host.notify(&title, &lines.join("\n"));
            }
        }
    }

    /// A button of the open window.
    fn action(&self, host: &mut dyn Host, action: &str) {
        let Some(mut w) = self.state().window.take() else {
            return;
        };
        if let Some(entry) = Entry::from_button(action) {
            let role = w.roles[w.at].clone();
            self.state().window = Some(w);
            return run(host, entry, &role);
        }
        let n = w.roles.len();
        match action {
            PREVIOUS => w.at = (w.at + n - 1) % n,
            NEXT => w.at = (w.at + 1) % n,
            _ => {
                self.state().window = Some(w);
                return;
            }
        }
        self.show(host, w);
    }
}

impl Default for BetterRoleContext {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for BetterRoleContext {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn wants_gateway(&self) -> bool {
        true
    }

    fn wants(&self, event: &EventKind) -> bool {
        match event {
            EventKind::Dispatch { name } => is_one_of(name, EVENTS),
            EventKind::Ui { name } => {
                matches!(*name, "user_menu_action" | "modal_action" | "modal_closed")
            }
            _ => false,
        }
    }

    fn on_event(&self, host: &mut dyn Host, event: Event<'_>) -> Verdict {
        match event {
            Event::Dispatch { name, payload, .. } if is_one_of(name, EVENTS) => {
                self.state().roles.observe(name, dispatch_data(payload));
            }
            Event::Ui(UiEvent::UserMenuAction {
                entry: MENU_ROLES,
                user_id,
                guild_id,
                ..
            }) => self.open(host, guild_id, user_id),
            Event::Ui(UiEvent::ModalAction {
                modal: WINDOW,
                action,
            }) => self.action(host, action),
            // A window replaced by the next role is not the user closing it.
            Event::Ui(UiEvent::ModalClosed {
                modal: WINDOW,
                reason,
            }) if reason != CloseReason::Replaced => self.state().window = None,
            _ => {}
        }
        Verdict::Pass
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Rec, j};

    #[test]
    fn a_roles_colour_and_icon() {
        let role = j(r#"{"id":"300","color":15158332,"icon":"abc123"}"#);
        assert_eq!(color_string(&role).as_deref(), Some("#e74c3c"));
        let gradient =
            j(r#"{"id":"301","color":1,"colors":{"primary_color":255,"secondary_color":0}}"#);
        assert_eq!(color_string(&gradient).as_deref(), Some("#0000ff"));
        assert_eq!(color_string(&j(r#"{"id":"302","color":0}"#)), None);
        assert_eq!(
            icon_url(&role, "webp").as_deref(),
            Some("https://cdn.discordapp.com/role-icons/300/abc123.webp")
        );
        assert_eq!(icon_url(&j(r#"{"id":"300","icon":null}"#), "png"), None);
        assert_eq!(
            entries(&role),
            [Entry::CopyColor, Entry::ViewIcon, Entry::CopyId]
        );
        assert_eq!(entries(&j(r#"{"id":"1","color":0}"#)), [Entry::CopyId]);
    }

    #[test]
    fn the_entries_copy_the_colour_and_open_the_icon_in_the_chosen_format() {
        let role = j(r#"{"id":"300","color":15158332,"icon":"abc123"}"#);
        let mut host = Rec::default();
        // No clipboard or browser in tests: each is shown instead.
        run(&mut host, Entry::CopyColor, &role);
        run(&mut host, Entry::ViewIcon, &role);
        run(&mut host, Entry::CopyId, &role);
        host.settings
            .insert("roleIconFileFormat".into(), Val::Str("jpg".into()));
        run(&mut host, Entry::ViewIcon, &role);
        host.settings
            .insert("roleIconFileFormat".into(), Val::Str("gif".into()));
        run(&mut host, Entry::ViewIcon, &role);
        let shown: Vec<&str> = host.notes.iter().map(|(_, b)| b.as_str()).collect();
        assert_eq!(
            shown,
            [
                "#e74c3c",
                "https://cdn.discordapp.com/role-icons/300/abc123.png",
                "300",
                "https://cdn.discordapp.com/role-icons/300/abc123.jpg",
                "https://cdn.discordapp.com/role-icons/300/abc123.png",
            ]
        );
        assert_eq!(host.notes[0].0, "Copy Role Color");
    }

    const GUILD: u64 = 10;

    /// The plugin with server 10's roles from `READY`: `@everyone`, Mod (red, an icon, highest),
    /// Member (no colour).
    fn plugin() -> BetterRoleContext {
        let p = BetterRoleContext::new();
        let mut ready = j(r#"{"op":0,"t":"READY","d":{"guilds":[{"id":"10","roles":[
            {"id":"10","name":"@everyone","position":0},
            {"id":"301","name":"Member","color":0,"position":1},
            {"id":"300","name":"Mod","color":15158332,"icon":"abc","position":2}]}]}}"#);
        p.on_event(
            &mut Rec::default(),
            Event::Dispatch {
                name: "READY",
                payload: &mut ready,
                extra: &mut Vec::new(),
            },
        );
        p
    }

    fn host(roles: &str) -> Rec {
        let mut h = Rec::default().answer(
            "GET",
            "/users/7/profile?guild_id=10",
            200,
            &format!(
                r#"{{"user":{{"id":"7","username":"bob","global_name":"Bob"}},"guild_member":{{"roles":{roles}}}}}"#
            ),
        );
        h.draws_modals = true;
        h
    }

    fn open(p: &BetterRoleContext, h: &mut Rec, guild_id: Option<u64>) {
        p.on_event(
            h,
            Event::Ui(UiEvent::UserMenuAction {
                entry: MENU_ROLES,
                user_id: 7,
                guild_id,
                channel_id: None,
            }),
        );
    }

    fn press(p: &BetterRoleContext, h: &mut Rec, action: &str) {
        p.on_event(
            h,
            Event::Ui(UiEvent::ModalAction {
                modal: WINDOW,
                action,
            }),
        );
    }

    fn texts(m: &Modal) -> Vec<String> {
        m.body
            .iter()
            .map(|i| match i {
                ModalItem::Text(t) | ModalItem::Muted(t) => t.clone(),
                ModalItem::Image { url, .. } => format!("image {url}"),
                _ => String::new(),
            })
            .collect()
    }

    fn button_ids(m: &Modal) -> Vec<&str> {
        m.buttons.iter().map(|b| b.id.as_str()).collect()
    }

    #[test]
    fn the_entry_is_in_the_user_menu() {
        let p = BetterRoleContext::new();
        let menu: Vec<(&str, MenuKind)> = p
            .manifest()
            .menu
            .iter()
            .map(|e| (e.id.as_str(), e.menu))
            .collect();
        assert_eq!(menu, [(MENU_ROLES, MenuKind::User)]);
        assert!(p.wants(&EventKind::Ui {
            name: "user_menu_action"
        }));
        assert!(p.wants(&EventKind::Dispatch {
            name: "GUILD_ROLE_UPDATE"
        }));
    }

    #[test]
    fn the_window_shows_the_highest_role_with_its_entries_and_pages_through() {
        let p = plugin();
        let mut h = host(r#"["301","300","999"]"#);
        open(&p, &mut h, Some(GUILD));
        assert_eq!(h.rest_calls[0].0, "GET /users/7/profile?guild_id=10");
        let m = &h.modals[0];
        assert_eq!(m.title, "Bob's roles (1 of 2)");
        assert_eq!(
            texts(m),
            [
                "image https://cdn.discordapp.com/role-icons/300/abc.png?size=128",
                "Mod",
                "Colour: #e74c3c",
                "ID: 300",
            ]
        );
        assert_eq!(
            button_ids(m),
            [
                "copy_role_color",
                "view_role_icon",
                "copy_role_id",
                PREVIOUS,
                NEXT,
                CLOSE
            ]
        );
        // A role entry runs on the shown role and leaves the window as it is.
        press(&p, &mut h, "copy_role_id");
        assert_eq!(h.notes.last().map(|(_, b)| b.as_str()), Some("300"));
        assert_eq!(h.modals.len(), 1);
        press(&p, &mut h, NEXT);
        let m = h.modals.last().unwrap();
        assert_eq!(m.title, "Bob's roles (2 of 2)");
        assert_eq!(texts(m), ["Member", "Colour: none", "ID: 301"]);
        assert_eq!(button_ids(m), ["copy_role_id", PREVIOUS, NEXT, CLOSE]);
        // Around the end.
        press(&p, &mut h, NEXT);
        assert_eq!(h.modals.last().unwrap().title, "Bob's roles (1 of 2)");
        press(&p, &mut h, PREVIOUS);
        assert_eq!(h.modals.last().unwrap().title, "Bob's roles (2 of 2)");
    }

    #[test]
    fn roles_follow_the_role_events() {
        let p = plugin();
        let dispatch = |name: &str, d: &str| {
            let mut f = j(&format!(r#"{{"op":0,"t":"{name}","d":{d}}}"#));
            p.on_event(
                &mut Rec::default(),
                Event::Dispatch {
                    name,
                    payload: &mut f,
                    extra: &mut Vec::new(),
                },
            );
        };
        dispatch(
            "GUILD_ROLE_UPDATE",
            r#"{"guild_id":"10","role":{"id":"301","name":"Regular","color":255,"position":3}}"#,
        );
        dispatch("GUILD_ROLE_DELETE", r#"{"guild_id":"10","role_id":"300"}"#);
        let mut h = host(r#"["300","301"]"#);
        open(&p, &mut h, Some(GUILD));
        let m = &h.modals[0];
        assert_eq!(m.title, "Bob's roles (1 of 1)");
        assert_eq!(texts(m), ["Regular", "Colour: #0000ff", "ID: 301"]);
        assert_eq!(
            button_ids(m),
            ["copy_role_color", "copy_role_id", CLOSE],
            "one role: no paging"
        );
    }

    #[test]
    fn a_close_forgets_the_window_but_a_replacement_does_not() {
        let p = plugin();
        let mut h = host(r#"["300","301"]"#);
        open(&p, &mut h, Some(GUILD));
        let close = |h: &mut Rec, reason| {
            p.on_event(
                h,
                Event::Ui(UiEvent::ModalClosed {
                    modal: WINDOW,
                    reason,
                }),
            );
        };
        close(&mut h, CloseReason::Replaced);
        press(&p, &mut h, NEXT);
        assert_eq!(h.modals.len(), 2);
        close(&mut h, CloseReason::Escape);
        press(&p, &mut h, NEXT);
        assert_eq!(h.modals.len(), 2, "no window, nothing drawn");
    }

    #[test]
    fn what_cannot_be_shown_is_a_notification() {
        let p = plugin();
        // Not in a server.
        let mut h = host("[]");
        open(&p, &mut h, None);
        // No roles.
        open(&p, &mut h, Some(GUILD));
        // The profile refused.
        let mut refused = Rec {
            draws_modals: true,
            ..Rec::default()
        };
        open(&p, &mut refused, Some(GUILD));
        let notes: Vec<&str> = h
            .notes
            .iter()
            .chain(&refused.notes)
            .map(|(_, b)| b.as_str())
            .collect();
        assert_eq!(
            notes,
            [
                "Open it on a member in a server.",
                "Bob has no roles here.",
                "Discord refused: HTTP 404",
            ]
        );
        assert!(h.modals.is_empty());
        // No window on this host: the list instead.
        let mut plain = host(r#"["300","301"]"#);
        plain.draws_modals = false;
        open(&p, &mut plain, Some(GUILD));
        assert_eq!(
            plain.notes,
            [(
                "Member Roles".into(),
                "Mod (#e74c3c, 300)\nMember (301)".into()
            )]
        );
    }

    #[test]
    fn the_window_speaks_russian() {
        let p = plugin();
        let mut h = host(r#"["300"]"#);
        h.lang = "ru";
        open(&p, &mut h, Some(GUILD));
        let m = &h.modals[0];
        assert_eq!(m.title, "Роли Bob (1 из 1)");
        assert_eq!(m.buttons[0].label, "Копировать цвет роли");
    }
}
