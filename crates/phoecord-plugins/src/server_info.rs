//! ServerInfo: facts about a server (Vencord: ServerInfo).
//!
//! Ported from Vencord `src/plugins/serverInfo/` (GPL-3.0-or-later, Copyright (c) 2023
//! Vendicated and contributors; authors Ven, Nuckyz). Vencord adds "Server Info" to the server
//! menu and opens a modal with the icon, banner, name, description and these fields: Server
//! Owner, Created At, Joined At, Vanity Link, Preferred Locale, Verification Level, Server Boosts,
//! Channels, Roles, with Friends, Blocked Users and Ignored Users tabs. The facts come from
//! `Host::rest`:
//!
//! - `GET /guilds/{id}?with_counts=true`: name, description, icon, banner, owner, vanity code,
//!   locale, verification level, boosts, roles, approximate member and online counts (an
//!   addition);
//! - `GET /guilds/{id}/channels`: channels, without categories (Vencord subtracts the null
//!   category of its store);
//! - `GET /users/@me/guilds/{id}/member`: when you joined.
//!
//! **The window** (task P.17): the server menu's "Server Info" entry ([`MenuKind::Server`],
//! task 2.3.11's menu) opens a plugin modal (2.3.12) titled with the server's name: the icon and
//! banner from Discord's CDN, the description, then the ten fields, times in UTC (a plugin has no
//! time zone). Vencord's tab bar is the modal's first four buttons (the open tab is the accent
//! one; a click draws the window again on that tab, which replaces it), then Close. The owner is
//! shown by name and the three lists fill in once the lookup below answers; until then they say
//! "Loading...", as Vencord's owner field does. Vencord's owner avatar and the clickable pictures
//! (its image modal) are not ported: a modal's picture is not clickable. Where no modal can be
//! drawn, the first tab's fields come as a notification. `/phoecord serverinfo [guild:<id>]`
//! (default: the server the command was typed in) answers the same fields in the chat.
//!
//! The Friends, Blocked Users and Ignored Users lists (task 2.4.2 b): your relationships come
//! from `READY` and the `RELATIONSHIP_*` events (type 1 friend, type 2 blocked, `user_ignored`);
//! the command, and the window, send **one** gateway op 8 (Request Guild Members) for the server
//! with those user ids (the window puts the owner first; at most [`MAX_IDS`], Discord's limit)
//! and a nonce of its own, and the `GUILD_MEMBERS_CHUNK`s with that nonce are collected and
//! dropped (the client never asked for them). When the last chunk is in, the command's three
//! lists come as a local message only you see, in the channel the command was typed in; the
//! window's fill its tabs, by display name. A REST member lookup per user would hit the
//! per-plugin rate limit.

use crate::commands::{Invocation, Kept, Subcommand, invocation, is_interaction, kept_answer};
use crate::state::dispatch_data;
use phoecord_core::plugin::HostResponse;
use phoecord_core::{
    ButtonTone, CloseReason, Event, EventKind, Host, Manifest, MenuEntry, MenuKind, Modal,
    ModalButton, ModalItem, Plugin, UiEvent, Val, Verdict,
};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

const PLUGIN_ID: &str = "server_info";
const SUB: &str = "serverinfo";
const DISCORD_EPOCH_MS: u64 = 1_420_070_400_000;
/// Channel type of a category.
const CATEGORY: i64 = 4;
/// Discord's limit on `user_ids` in one op 8.
const MAX_IDS: usize = 100;
/// Lookups waiting for their chunks, at most (the oldest is forgotten).
const MAX_PENDING: usize = 8;
/// Relationship types.
const FRIEND: i64 = 1;
const BLOCKED: i64 = 2;
/// Our nonces start with this, so the client's own op 8 answers are left alone.
const NONCE_PREFIX: &str = "phoecord-serverinfo-";
/// The server menu entry, and the window it opens.
const MENU: &str = "server_info";
const WINDOW: &str = "server_info";
/// The window's buttons: one per tab, as Vencord's tab bar, then Close.
const TAB_INFO: &str = "tab_info";
const TAB_FRIENDS: &str = "tab_friends";
const TAB_BLOCKED: &str = "tab_blocked";
const TAB_IGNORED: &str = "tab_ignored";
const CLOSE: &str = "close";
const CDN: &str = "https://cdn.discordapp.com";
/// The server icon's side and the banner's size in the window, in pixels.
const ICON_SIDE: u32 = 128;
const BANNER: (u32, u32) = (600, 240);
/// The longest list text a tab shows (the modal's own limit is `phoecord_core::modal::MAX_TEXT`).
const MAX_LIST_TEXT: usize = 3900;

#[derive(Default)]
struct Relations {
    friends: HashSet<u64>,
    blocked: HashSet<u64>,
    ignored: HashSet<u64>,
}

/// Where the answer to a lookup goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    /// The command's: a local message in this channel.
    Channel(u64),
    /// The window's: its tabs, when it is still open on this lookup.
    Window,
}

struct Pending {
    target: Target,
    asked: Vec<u64>,
    found: HashSet<u64>,
    /// The name of each member found (`global_name`, else `username`).
    names: HashMap<u64, String>,
    chunks_seen: i64,
    order: u64,
}

/// A tab of the window, as Vencord's tab bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Info,
    Friends,
    Blocked,
    Ignored,
}

impl Tab {
    const ALL: [Tab; 4] = [Tab::Info, Tab::Friends, Tab::Blocked, Tab::Ignored];

    fn button(self) -> &'static str {
        match self {
            Tab::Info => TAB_INFO,
            Tab::Friends => TAB_FRIENDS,
            Tab::Blocked => TAB_BLOCKED,
            Tab::Ignored => TAB_IGNORED,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Tab::Info => "server_info-tab-info",
            Tab::Friends => "server_info-tab-friends",
            Tab::Blocked => "server_info-tab-blocked",
            Tab::Ignored => "server_info-tab-ignored",
        }
    }

    fn from_button(action: &str) -> Option<Tab> {
        Tab::ALL.into_iter().find(|t| t.button() == action)
    }
}

/// What the window's lookup found: names, and the members of each relationship list in the
/// order they were asked for (friends, blocked, ignored).
#[derive(Debug, Default)]
struct Found {
    names: HashMap<u64, String>,
    lists: [Vec<u64>; 3],
}

/// The open window.
struct Window {
    facts: Facts,
    /// The owner's name from their profile, asked when the window opens, so it does not wait on
    /// the member lookup.
    owner_name: Option<String>,
    tab: Tab,
    /// The lookup it waits for; `None` when none was needed.
    nonce: Option<String>,
    /// `None` while the lookup is out.
    found: Option<Found>,
    /// More than [`MAX_IDS`] users were to be looked up: the lists hold the first ones only.
    cut: bool,
}

#[derive(Default)]
struct State {
    rel: Relations,
    pending: HashMap<String, Pending>,
    counter: u64,
    window: Option<Window>,
}

/// A user's name as Vencord shows it: the display name, else the username.
fn display_name(user: &Val) -> Option<String> {
    ["global_name", "username"]
        .into_iter()
        .find_map(|k| user.str_at(&[k]).filter(|s| !s.is_empty()))
        .map(str::to_string)
}

/// Send one op 8 for `ids` in `guild` and remember where its answer goes; its nonce.
fn send_lookup(
    st: &mut State,
    host: &mut dyn Host,
    guild: u64,
    ids: Vec<u64>,
    target: Target,
) -> String {
    st.counter += 1;
    let nonce = format!("{NONCE_PREFIX}{}", st.counter);
    let mut d = Val::map();
    d.set("guild_id", Val::Str(guild.to_string()));
    d.set(
        "user_ids",
        Val::List(ids.iter().map(|i| Val::Str(i.to_string())).collect()),
    );
    d.set("presences", Val::Bool(false));
    d.set("nonce", Val::Str(nonce.clone()));
    // `emit_send` takes the op's `d`; the proxy frames it (a whole frame here went out as the `d`
    // of another, and Discord closed the session).
    host.emit_send(8, d);
    if st.pending.len() >= MAX_PENDING
        && let Some(oldest) = st
            .pending
            .iter()
            .min_by_key(|(_, p)| p.order)
            .map(|(k, _)| k.clone())
    {
        st.pending.remove(&oldest);
    }
    let order = st.counter;
    st.pending.insert(
        nonce.clone(),
        Pending {
            target,
            asked: ids,
            found: HashSet::new(),
            names: HashMap::new(),
            chunks_seen: 0,
            order,
        },
    );
    nonce
}

fn relationship_user(r: &Val) -> Option<u64> {
    r.id_at(&["id"])
        .or_else(|| r.id_at(&["user_id"]))
        .or_else(|| r.id_at(&["user", "id"]))
}

impl Relations {
    fn set(&mut self, r: &Val) {
        let Some(id) = relationship_user(r) else {
            return;
        };
        let kind = r.at(&["type"]).and_then(Val::as_i64);
        let ignored = r.at(&["user_ignored"]).and_then(Val::as_bool) == Some(true);
        for (set, on) in [
            (&mut self.friends, kind == Some(FRIEND)),
            (&mut self.blocked, kind == Some(BLOCKED)),
            (&mut self.ignored, ignored),
        ] {
            if on {
                set.insert(id);
            } else {
                set.remove(&id);
            }
        }
    }

    fn track(&mut self, name: &str, d: &Val) {
        match name {
            "READY" => {
                *self = Relations::default();
                for r in d.get("relationships").map(Val::as_list).unwrap_or_default() {
                    self.set(r);
                }
            }
            "RELATIONSHIP_ADD" | "RELATIONSHIP_UPDATE" => self.set(d),
            "RELATIONSHIP_REMOVE" => {
                if let Some(id) = relationship_user(d) {
                    self.friends.remove(&id);
                    self.blocked.remove(&id);
                    self.ignored.remove(&id);
                }
            }
            _ => {}
        }
    }

    /// Everyone in any of the three lists, friends first, sorted within each.
    fn ids(&self) -> Vec<u64> {
        let mut out: Vec<u64> = Vec::new();
        for set in [&self.friends, &self.blocked, &self.ignored] {
            let mut v: Vec<u64> = set.iter().copied().filter(|i| !out.contains(i)).collect();
            v.sort_unstable();
            out.extend(v);
        }
        out
    }
}

/// Vencord's names for the verification levels.
const VERIFICATION: &[&str] = &["None", "Low", "Medium", "High", "Highest"];

pub struct ServerInfo {
    manifest: Manifest,
    kept: Kept,
    state: Mutex<State>,
}

impl ServerInfo {
    pub fn new() -> ServerInfo {
        ServerInfo {
            manifest: {
                let mut m = Manifest::new(
                    PLUGIN_ID,
                    "ServerInfo",
                    env!("CARGO_PKG_VERSION"),
                    "Show facts about a server: owner, age, boosts, channels, roles",
                );
                m.authors = vec!["Cheterin Group".into()];
                m.vencord = Some("ServerInfo".into());
                m.menu = vec![
                    MenuEntry::new(MENU, "menu-server-info")
                        .with_icon("CircleInformation")
                        .in_menu(MenuKind::Server),
                ];
                m
            },
            kept: Kept::default(),
            state: Mutex::new(State::default()),
        }
    }

    /// Send the op 8 for `guild` and remember where to answer; the line to add to the answer.
    fn ask_members(&self, host: &mut dyn Host, guild: u64, channel: Option<u64>) -> String {
        let mut st = self.state.lock().unwrap();
        let mut ids = st.rel.ids();
        if ids.is_empty() {
            return String::new();
        }
        let Some(channel) = channel else {
            return String::new();
        };
        let cut = ids.len() > MAX_IDS;
        ids.truncate(MAX_IDS);
        send_lookup(&mut st, host, guild, ids, Target::Channel(channel));
        let key = if cut {
            "server_info-relations-asked-cut"
        } else {
            "server_info-relations-asked"
        };
        host.t(key, &[("max", &MAX_IDS.to_string())])
    }

    /// A `GUILD_MEMBERS_CHUNK` with one of our nonces: collect it, answer after the last one.
    /// `true` when it was ours (and is dropped).
    fn chunk(&self, host: &mut dyn Host, d: &Val) -> bool {
        let Some(nonce) = d.str_at(&["nonce"]).filter(|n| n.starts_with(NONCE_PREFIX)) else {
            return false;
        };
        let mut st = self.state.lock().unwrap();
        let Some(p) = st.pending.get_mut(nonce) else {
            return true;
        };
        for m in d.get("members").map(Val::as_list).unwrap_or_default() {
            if let Some(id) = m.id_at(&["user", "id"]) {
                p.found.insert(id);
                if let Some(name) = m.get("user").and_then(display_name) {
                    p.names.insert(id, name);
                }
            }
        }
        p.chunks_seen += 1;
        let count = d.at(&["chunk_count"]).and_then(Val::as_i64).unwrap_or(1);
        host.log(&format!(
            "server_info: members chunk {}/{count}, {} found",
            p.chunks_seen,
            p.found.len()
        ));
        if p.chunks_seen < count {
            return true;
        }
        let p = st.pending.remove(nonce).expect("present above");
        let members = |set: &HashSet<u64>| -> Vec<u64> {
            p.asked
                .iter()
                .copied()
                .filter(|i| set.contains(i) && p.found.contains(i))
                .collect()
        };
        let lists = [
            members(&st.rel.friends),
            members(&st.rel.blocked),
            members(&st.rel.ignored),
        ];
        match p.target {
            Target::Channel(channel) => {
                let list = |ids: &[u64]| {
                    if ids.is_empty() {
                        "-".to_string()
                    } else {
                        let v: Vec<String> = ids.iter().map(|i| format!("<@{i}>")).collect();
                        v.join(", ")
                    }
                };
                let text = [
                    host.t("server_info-friends", &[("value", &list(&lists[0]))]),
                    host.t("server_info-blocked", &[("value", &list(&lists[1]))]),
                    host.t("server_info-ignored", &[("value", &list(&lists[2]))]),
                ]
                .join("\n");
                host.emit_dispatch(crate::commands::local_message(channel, &text));
            }
            Target::Window => {
                let Some(w) = st
                    .window
                    .as_mut()
                    .filter(|w| w.nonce.as_deref() == Some(nonce))
                else {
                    return true;
                };
                w.found = Some(Found {
                    names: p.names,
                    lists,
                });
                let modal = window(host, w);
                drop(st);
                if let Err(e) = host.open_modal(modal) {
                    host.log(&format!("server_info: no window ({e})"));
                }
            }
        }
        true
    }

    /// The server menu's "Server Info": the facts, then the window on its first tab, and the
    /// lookup its other tabs and the owner's name wait for.
    fn open_window(&self, host: &mut dyn Host, guild: u64) {
        let facts = match facts(host, guild) {
            Ok(f) => f,
            Err(e) => {
                let body = host.t("server_info-failed", &[("error", &e)]);
                host.notify("ServerInfo", &body);
                return;
            }
        };
        let owner_name =
            facts
                .owner
                .and_then(|id| match get(host, &format!("/users/{id}/profile")) {
                    Ok(profile) => display_name(profile.get("user")?),
                    Err(e) => {
                        host.log(&format!("server_info: the owner's profile ({e})"));
                        None
                    }
                });
        let mut st = self.state.lock().unwrap();
        // The owner first, so the first tab always gets a name; then the three lists.
        let mut ask: Vec<u64> = facts.owner.into_iter().collect();
        for id in st.rel.ids() {
            if !ask.contains(&id) {
                ask.push(id);
            }
        }
        let cut = ask.len() > MAX_IDS;
        ask.truncate(MAX_IDS);
        let (nonce, found) = if ask.is_empty() {
            (None, Some(Found::default()))
        } else {
            host.log(&format!("server_info: looking up {} members", ask.len()));
            let n = send_lookup(&mut st, host, guild, ask, Target::Window);
            (Some(n), None)
        };
        let w = Window {
            facts,
            owner_name,
            tab: Tab::Info,
            nonce,
            found,
            cut,
        };
        let modal = window(host, &w);
        st.window = Some(w);
        drop(st);
        if let Err(e) = host.open_modal(modal) {
            // No window on this host: the facts as a notification.
            host.log(&format!("server_info: no window ({e})"));
            let st = self.state.lock().unwrap();
            let body = st
                .window
                .as_ref()
                .map(|w| info_lines(host, w).join("\n"))
                .unwrap_or_default();
            let title = st
                .window
                .as_ref()
                .map(|w| w.facts.title())
                .unwrap_or_default();
            drop(st);
            self.state.lock().unwrap().window = None;
            host.notify(&title, &body);
        }
    }

    /// A tab button: the window again, on that tab.
    fn switch_tab(&self, host: &mut dyn Host, tab: Tab) {
        let mut st = self.state.lock().unwrap();
        let Some(w) = st.window.as_mut() else {
            return;
        };
        w.tab = tab;
        let modal = window(host, w);
        drop(st);
        if let Err(e) = host.open_modal(modal) {
            host.log(&format!("server_info: no window ({e})"));
        }
    }

    /// `/phoecord serverinfo`.
    pub fn command(&self) -> Box<dyn Subcommand> {
        kept_answer(PLUGIN_ID, SUB, "Show facts about a server", &self.kept)
            .option("guild", "Server id (default: this server)", false)
            .boxed()
    }
}

impl Default for ServerInfo {
    fn default() -> Self {
        Self::new()
    }
}

fn get(host: &mut dyn Host, route: &str) -> Result<Val, String> {
    match host.rest("GET", route, None)? {
        HostResponse {
            status: 200..=299,
            body,
            ..
        } => Ok(body.unwrap_or(Val::Null)),
        HostResponse { status, .. } => Err(format!("HTTP {status}")),
    }
}

/// Unix seconds a snowflake was made at.
fn created_at(id: u64) -> u64 {
    ((id >> 22) + DISCORD_EPOCH_MS) / 1000
}

/// What the REST calls found about a server: the fields of Vencord's "Server Info" tab, kept
/// raw so the command's answer and the window format them each their own way.
#[derive(Clone, Debug, Default, PartialEq)]
struct Facts {
    guild: u64,
    name: Option<String>,
    description: Option<String>,
    icon: Option<String>,
    banner: Option<String>,
    owner: Option<u64>,
    /// Unix seconds; `None` in a server you only lurk.
    joined: Option<i64>,
    vanity: Option<String>,
    locale: Option<String>,
    verification: Option<&'static str>,
    boosts: Option<i64>,
    tier: Option<i64>,
    members: Option<i64>,
    online: Option<i64>,
    /// Without categories.
    channels: Option<usize>,
    /// Without `@everyone`.
    roles: Option<usize>,
}

impl Facts {
    /// The server's name, or its id when Discord gave none.
    fn title(&self) -> String {
        self.name.clone().unwrap_or_else(|| self.guild.to_string())
    }
}

/// `GET` the server, its channels and your membership; an `Err` is the refusal of the first.
fn facts(host: &mut dyn Host, guild: u64) -> Result<Facts, String> {
    let g = get(host, &format!("/guilds/{guild}?with_counts=true"))?;
    // Both are extras: a refusal only leaves the field unknown.
    let channels = get(host, &format!("/guilds/{guild}/channels")).ok();
    let member = get(host, &format!("/users/@me/guilds/{guild}/member")).ok();
    let text = |k: &str| g.str_at(&[k]).filter(|s| !s.is_empty()).map(str::to_string);
    let int = |k: &str| g.get(k).and_then(Val::as_i64);
    Ok(Facts {
        guild,
        name: text("name"),
        description: text("description"),
        icon: text("icon"),
        banner: text("banner"),
        owner: g.id_at(&["owner_id"]),
        joined: member
            .as_ref()
            .and_then(|m| m.str_at(&["joined_at"]))
            .and_then(crate::friend_invites::iso_unix),
        vanity: text("vanity_url_code"),
        locale: text("preferred_locale"),
        verification: int("verification_level")
            .and_then(|l| usize::try_from(l).ok())
            .and_then(|l| VERIFICATION.get(l))
            .copied(),
        boosts: int("premium_subscription_count"),
        tier: int("premium_tier"),
        members: int("approximate_member_count"),
        online: int("approximate_presence_count"),
        channels: channels.map(|c| {
            c.as_list()
                .iter()
                .filter(|c| c.get("type").and_then(Val::as_i64) != Some(CATEGORY))
                .count()
        }),
        roles: g.get("roles").map(|r| r.as_list().len().saturating_sub(1)),
    })
}

/// The ten field lines of `facts`, `owner` and the two times already formatted.
fn field_lines(
    host: &dyn Host,
    f: &Facts,
    owner: &str,
    created: &str,
    joined: &str,
) -> Vec<String> {
    let dash = "-".to_string();
    let count = |n: Option<i64>| n.map_or_else(|| "?".to_string(), |n| n.to_string());
    let size = |n: Option<usize>| n.map_or_else(|| "?".to_string(), |n| n.to_string());
    let vanity = f
        .vanity
        .as_ref()
        .map_or_else(|| dash.clone(), |c| format!("discord.gg/{c}"));
    let locale = f.locale.clone().unwrap_or(dash);
    let verification = f.verification.unwrap_or("?");
    let (boosts, tier) = (count(f.boosts), count(f.tier));
    let (members, online) = (count(f.members), count(f.online));
    let (channels, roles) = (size(f.channels), size(f.roles));
    let rows: [(&str, &[(&str, &str)]); 10] = [
        ("server_info-owner", &[("value", owner)]),
        ("server_info-created", &[("value", created)]),
        ("server_info-joined", &[("value", joined)]),
        ("server_info-vanity", &[("value", &vanity)]),
        ("server_info-locale", &[("value", &locale)]),
        ("server_info-verification", &[("value", verification)]),
        ("server_info-boosts", &[("count", &boosts), ("tier", &tier)]),
        (
            "server_info-members",
            &[("count", &members), ("online", &online)],
        ),
        ("server_info-channels", &[("value", &channels)]),
        ("server_info-roles", &[("value", &roles)]),
    ];
    rows.iter().map(|(key, args)| host.t(key, args)).collect()
}

/// The answer, and the server when its facts were found (then the relationship lookup follows).
fn run(host: &mut dyn Host, inv: &Invocation) -> (String, Option<u64>) {
    let guild = match inv.get("guild") {
        Some(g) => match crate::commands::snowflake_arg(g) {
            Some(id) => id,
            None => return (host.t("server_info-bad-guild", &[]), None),
        },
        None => match inv.guild_id {
            Some(id) => id,
            None => return (host.t("server_info-bad-guild", &[]), None),
        },
    };
    let f = match facts(host, guild) {
        Ok(f) => f,
        Err(e) => return (host.t("server_info-failed", &[("error", &e)]), None),
    };
    let owner = f
        .owner
        .map_or_else(|| "?".to_string(), |id| format!("<@{id}>"));
    let created = format!("<t:{}:F>", created_at(guild));
    let joined = f
        .joined
        .map_or_else(|| "-".to_string(), |t| format!("<t:{t}:F>"));
    let mut out = format!("**{}**", f.title());
    if let Some(d) = &f.description {
        out.push('\n');
        out.push_str(d);
    }
    for line in field_lines(host, &f, &owner, &created, &joined) {
        out.push('\n');
        out.push_str(&line);
    }
    (out, Some(guild))
}

/// A server picture on Discord's CDN: animated ones (`a_`) as GIF, the rest as PNG.
fn cdn_picture(kind: &str, guild: u64, hash: &str, size: u32) -> String {
    let ext = if hash.starts_with("a_") { "gif" } else { "png" };
    format!("{CDN}/{kind}/{guild}/{hash}.{ext}?size={size}")
}

/// The field lines of the first tab, times in UTC and the owner by name once it is known.
fn info_lines(host: &dyn Host, w: &Window) -> Vec<String> {
    let f = &w.facts;
    let owner = match (f.owner, &w.found) {
        (None, _) => "?".to_string(),
        _ if w.owner_name.is_some() => w.owner_name.clone().unwrap_or_default(),
        (Some(id), Some(found)) => found
            .names
            .get(&id)
            .cloned()
            .unwrap_or_else(|| id.to_string()),
        (Some(_), None) => host.t("server_info-loading", &[]),
    };
    let ms = |secs: i64| crate::rmcord::utc_text(secs.saturating_mul(1000));
    let created = ms(i64::try_from(created_at(f.guild)).unwrap_or(i64::MAX / 1000));
    let joined = f.joined.map_or_else(|| "-".to_string(), ms);
    field_lines(host, f, &owner, &created, &joined)
}

/// The window as it stands: Vencord's modal with its tab bar as buttons.
fn window(host: &dyn Host, w: &Window) -> Modal {
    let f = &w.facts;
    let mut m = Modal::new(WINDOW, f.title());
    match w.tab {
        Tab::Info => {
            if let Some(icon) = &f.icon {
                m = m.image(
                    cdn_picture("icons", f.guild, icon, 512),
                    ICON_SIDE,
                    ICON_SIDE,
                );
            }
            if let Some(banner) = &f.banner {
                m = m.image(
                    cdn_picture("banners", f.guild, banner, 1024),
                    BANNER.0,
                    BANNER.1,
                );
            }
            if let Some(d) = &f.description {
                m = m.with(ModalItem::Muted(d.clone()));
            }
            for line in info_lines(host, w) {
                m = m.text(line);
            }
        }
        tab => match &w.found {
            None => m = m.with(ModalItem::Muted(host.t("server_info-loading", &[]))),
            Some(found) => {
                let ids = &found.lists[tab as usize - 1];
                if ids.is_empty() {
                    m = m.with(ModalItem::Muted(host.t("server_info-window-none", &[])));
                } else {
                    let mut text = String::new();
                    for id in ids {
                        let name = found
                            .names
                            .get(id)
                            .cloned()
                            .unwrap_or_else(|| id.to_string());
                        if text.chars().count() + name.chars().count() + 1 > MAX_LIST_TEXT {
                            text.push_str("\n…");
                            break;
                        }
                        if !text.is_empty() {
                            text.push('\n');
                        }
                        text.push_str(&name);
                    }
                    m = m.text(text);
                }
                if w.cut {
                    let max = MAX_IDS.to_string();
                    m = m.with(ModalItem::Muted(
                        host.t("server_info-window-cut", &[("max", &max)]),
                    ));
                }
            }
        },
    }
    for tab in Tab::ALL {
        let mut label = host.t(tab.label(), &[]);
        if tab != Tab::Info
            && let Some(found) = &w.found
        {
            label.push_str(&format!(" ({})", found.lists[tab as usize - 1].len()));
        }
        let tone = if tab == w.tab {
            ButtonTone::Primary
        } else {
            ButtonTone::Plain
        };
        m = m.button(ModalButton::new(tab.button(), label).tone(tone).keep_open());
    }
    m.button(ModalButton::new(
        CLOSE,
        host.t("server_info-window-close", &[]),
    ))
}

impl Plugin for ServerInfo {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn wants(&self, event: &EventKind) -> bool {
        match event {
            EventKind::RestRequest { method, route } => is_interaction(method, route),
            EventKind::Dispatch { name } => matches!(
                *name,
                "READY"
                    | "RELATIONSHIP_ADD"
                    | "RELATIONSHIP_UPDATE"
                    | "RELATIONSHIP_REMOVE"
                    | "GUILD_MEMBERS_CHUNK"
            ),
            EventKind::Ui { name } => matches!(
                *name,
                "server_menu_action" | "modal_action" | "modal_closed"
            ),
            _ => false,
        }
    }

    fn wants_gateway(&self) -> bool {
        true
    }

    fn on_event(&self, host: &mut dyn Host, event: Event<'_>) -> Verdict {
        match event {
            Event::Ui(UiEvent::ServerMenuAction {
                entry: MENU,
                guild_id,
            }) => {
                self.open_window(host, guild_id);
                return Verdict::Pass;
            }
            Event::Ui(UiEvent::ModalAction {
                modal: WINDOW,
                action,
            }) => {
                if let Some(tab) = Tab::from_button(action) {
                    self.switch_tab(host, tab);
                }
                return Verdict::Pass;
            }
            Event::Ui(UiEvent::ModalClosed {
                modal: WINDOW,
                reason,
            }) => {
                // A window replaced by its next tab is not the user closing it.
                if reason != CloseReason::Replaced {
                    self.state.lock().unwrap().window = None;
                }
                return Verdict::Pass;
            }
            Event::Ui(_) => return Verdict::Pass,
            _ => {}
        }
        if let Event::Dispatch { name, payload, .. } = event {
            let d = dispatch_data(payload);
            if name == "GUILD_MEMBERS_CHUNK" {
                return if self.chunk(host, d) {
                    Verdict::Drop
                } else {
                    Verdict::Pass
                };
            }
            self.state.lock().unwrap().rel.track(name, d);
            return Verdict::Pass;
        }
        if let Event::RestRequest {
            method,
            route,
            body: Some(body),
        } = event
            && is_interaction(method, route)
            && let Some(inv) = invocation(body)
            && inv.sub == SUB
        {
            let (mut answer, found) = run(host, &inv);
            if let Some(guild) = found {
                let line = self.ask_members(host, guild, inv.channel_id);
                if !line.is_empty() {
                    answer.push('\n');
                    answer.push_str(&line);
                }
            }
            *self.kept.lock() = Some(answer);
        }
        Verdict::Pass
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::Args;
    use crate::testutil::{Rec, j};

    /// Made 2015-01-01T00:00:01Z (1000 ms after the Discord epoch).
    const GUILD: u64 = 1000 << 22;

    fn run(p: &ServerInfo, h: &mut Rec, guild_opt: Option<&str>, here: Option<u64>) -> String {
        let opts = guild_opt.map_or(String::new(), |g| {
            format!(r#"{{"type":3,"name":"guild","value":"{g}"}}"#)
        });
        let here = here.map_or(String::new(), |g| format!(r#""guild_id":"{g}","#));
        let mut body = j(&format!(
            r#"{{"type":2,"channel_id":"9",{here}"data":{{"name":"phoecord","options":[{{"type":1,"name":"serverinfo","options":[{opts}]}}]}}}}"#
        ));
        p.on_event(
            h,
            Event::RestRequest {
                method: "POST",
                route: "/interactions",
                body: Some(&mut body),
            },
        );
        p.command().run(h, &Args { options: vec![] })
    }

    #[test]
    fn lists_vencords_fields_for_this_server() {
        let p = ServerInfo::new();
        let g = GUILD.to_string();
        let mut h = Rec::default()
            .answer(
                "GET",
                &format!("/guilds/{g}?with_counts=true"),
                200,
                r#"{"name":"Test","description":"A place","owner_id":"5","vanity_url_code":"test",
                    "preferred_locale":"en-US","verification_level":2,"premium_subscription_count":7,
                    "premium_tier":2,"roles":[{"id":"1"},{"id":"2"},{"id":"3"}],
                    "approximate_member_count":40,"approximate_presence_count":12}"#,
            )
            .answer(
                "GET",
                &format!("/guilds/{g}/channels"),
                200,
                r#"[{"type":4},{"type":0},{"type":2}]"#,
            )
            .answer(
                "GET",
                &format!("/users/@me/guilds/{g}/member"),
                200,
                r#"{"joined_at":"2020-01-01T00:00:00+00:00"}"#,
            );
        let out = run(&p, &mut h, None, Some(GUILD));
        assert_eq!(
            out,
            "**Test**\nA place\nServer Owner: <@5>\nCreated At: <t:1420070401:F>\n\
             Joined At: <t:1577836800:F>\nVanity Link: discord.gg/test\nPreferred Locale: en-US\n\
             Verification Level: Medium\nServer Boosts: 7 (Level 2)\nMembers: 40 (12 online)\n\
             Channels: 2\nRoles: 2"
        );
    }

    #[test]
    fn missing_extras_leave_fields_unknown() {
        let p = ServerInfo::new();
        let mut h = Rec::default().answer("GET", "/guilds/77?with_counts=true", 200, "{}");
        let out = run(&p, &mut h, Some("77"), None);
        assert!(out.starts_with("**77**\nServer Owner: ?\n"), "{out}");
        assert!(
            out.contains("Joined At: -") && out.contains("Channels: ?"),
            "{out}"
        );
        assert!(out.contains("Verification Level: ?"), "{out}");
    }

    #[test]
    fn needs_a_server_and_reports_refusals() {
        let p = ServerInfo::new();
        let mut h = Rec::default();
        assert!(run(&p, &mut h, None, None).contains("Run it in a server"));
        assert!(run(&p, &mut h, Some("x"), None).contains("Run it in a server"));
        assert!(run(&p, &mut h, Some("77"), None).contains("HTTP 404"));
    }

    fn dispatch(p: &ServerInfo, h: &mut Rec, frame: &str) -> Verdict {
        let mut f = j(frame);
        let name = f.str_at(&["t"]).unwrap().to_string();
        p.on_event(
            h,
            Event::Dispatch {
                name: &name,
                payload: &mut f,
                extra: &mut Vec::new(),
            },
        )
    }

    #[test]
    fn friends_blocked_and_ignored_come_from_one_op_8() {
        let p = ServerInfo::new();
        dispatch(
            &p,
            &mut Rec::default(),
            r#"{"op":0,"t":"READY","d":{"relationships":[
                {"id":"11","type":1},{"id":"12","type":1},{"id":"21","type":2},
                {"id":"31","type":1,"user_ignored":true},{"id":"41","type":3}]}}"#,
        );
        let mut h = Rec::default().answer("GET", "/guilds/77?with_counts=true", 200, "{}");
        let out = run(&p, &mut h, Some("77"), None);
        assert!(out.ends_with("follow in a moment."), "{out}");
        assert_eq!(h.sent.len(), 1);
        let (op, frame) = &h.sent[0];
        assert_eq!(*op, 8);
        assert_eq!(frame.str_at(&["guild_id"]), Some("77"));
        assert_eq!(
            frame.at(&["user_ids"]),
            Some(&j(r#"["11","12","31","21"]"#))
        );
        let nonce = frame.str_at(&["nonce"]).unwrap().to_string();
        // The client's own chunks pass untouched.
        assert!(matches!(
            dispatch(
                &p,
                &mut h,
                r#"{"op":0,"t":"GUILD_MEMBERS_CHUNK","d":{"nonce":"x","chunk_count":1,"members":[]}}"#
            ),
            Verdict::Pass
        ));
        let first = format!(
            r#"{{"op":0,"t":"GUILD_MEMBERS_CHUNK","d":{{"nonce":"{nonce}","chunk_index":0,"chunk_count":2,"members":[{{"user":{{"id":"11"}}}}]}}}}"#
        );
        assert!(matches!(dispatch(&p, &mut h, &first), Verdict::Drop));
        assert!(h.dispatched.is_empty(), "waits for the last chunk");
        let last = format!(
            r#"{{"op":0,"t":"GUILD_MEMBERS_CHUNK","d":{{"nonce":"{nonce}","chunk_index":1,"chunk_count":2,"members":[{{"user":{{"id":"31"}}}}],"not_found":["12","21"]}}}}"#
        );
        assert!(matches!(dispatch(&p, &mut h, &last), Verdict::Drop));
        let text = h.dispatched[0]
            .str_at(&["d", "content"])
            .unwrap()
            .to_string();
        assert_eq!(
            text,
            "Friends: <@11>, <@31>
Blocked Users: -
Ignored Users: <@31>"
        );
    }

    #[test]
    fn without_relationships_no_lookup_is_sent() {
        let p = ServerInfo::new();
        let mut h = Rec::default().answer("GET", "/guilds/77?with_counts=true", 200, "{}");
        run(&p, &mut h, Some("77"), None);
        assert!(h.sent.is_empty());
    }

    fn ui(p: &ServerInfo, h: &mut Rec, event: UiEvent<'_>) {
        p.on_event(h, Event::Ui(event));
    }

    fn click(p: &ServerInfo, h: &mut Rec, guild_id: u64) {
        ui(
            p,
            h,
            UiEvent::ServerMenuAction {
                entry: MENU,
                guild_id,
            },
        );
    }

    fn texts(m: &Modal) -> Vec<String> {
        m.body
            .iter()
            .map(|i| match i {
                ModalItem::Text(t) | ModalItem::Muted(t) | ModalItem::Alert(t) => t.clone(),
                ModalItem::Image { url, .. } => format!("image {url}"),
                ModalItem::Field { id, .. } => format!("field {id}"),
                _ => String::new(),
            })
            .collect()
    }

    fn buttons(m: &Modal) -> Vec<(String, ButtonTone)> {
        m.buttons
            .iter()
            .map(|b| (b.label.clone(), b.tone))
            .collect()
    }

    /// A host that draws modals and knows server 77: owner 5, an icon and a banner.
    fn server_77() -> Rec {
        let mut h = Rec::default()
            .answer(
                "GET",
                "/guilds/77?with_counts=true",
                200,
                r#"{"name":"Test","description":"A place","owner_id":"5","icon":"a_ic",
                    "banner":"bn","verification_level":1,"roles":[{"id":"1"}]}"#,
            )
            .answer(
                "GET",
                "/users/@me/guilds/77/member",
                200,
                r#"{"joined_at":"2020-01-01T00:00:00+00:00"}"#,
            );
        h.draws_modals = true;
        h
    }

    #[test]
    fn the_entry_is_in_the_server_menu() {
        let p = ServerInfo::new();
        let menu: Vec<(&str, MenuKind)> = p
            .manifest()
            .menu
            .iter()
            .map(|e| (e.id.as_str(), e.menu))
            .collect();
        assert_eq!(menu, [(MENU, MenuKind::Server)]);
        assert!(p.wants(&EventKind::Ui {
            name: "server_menu_action"
        }));
        assert_eq!(Rec::default().t("menu-server-info", &[]), "Server Info");
    }

    #[test]
    fn the_owner_is_named_from_their_profile_without_waiting_for_the_member_lookup() {
        let p = ServerInfo::new();
        let mut host = server_77().answer(
            "GET",
            "/users/5/profile",
            200,
            r#"{"user":{"id":"5","username":"boss","global_name":"The Boss"}}"#,
        );
        p.open_window(&mut host, 77);
        let st = p.state.lock().unwrap();
        let lines = texts(&window(&host, st.window.as_ref().unwrap()));
        assert!(lines.iter().any(|l| l.contains("The Boss")), "{lines:?}");
        assert!(!lines.iter().any(|l| l.contains("Loading")), "{lines:?}");
    }

    #[test]
    fn the_window_shows_vencords_first_tab_and_names_the_owner_when_the_chunk_comes() {
        let p = ServerInfo::new();
        dispatch(
            &p,
            &mut Rec::default(),
            r#"{"op":0,"t":"READY","d":{"relationships":[{"id":"11","type":1},{"id":"21","type":2}]}}"#,
        );
        let mut h = server_77();
        click(&p, &mut h, 77);
        assert_eq!(h.modals.len(), 1);
        let m = &h.modals[0];
        assert_eq!((m.id.as_str(), m.title.as_str()), (WINDOW, "Test"));
        assert_eq!(
            texts(m),
            [
                "image https://cdn.discordapp.com/icons/77/a_ic.gif?size=512",
                "image https://cdn.discordapp.com/banners/77/bn.png?size=1024",
                "A place",
                "Server Owner: Loading...",
                "Created At: 2015-01-01 00:00 UTC",
                "Joined At: 2020-01-01 00:00 UTC",
                "Vanity Link: -",
                "Preferred Locale: -",
                "Verification Level: Low",
                "Server Boosts: ? (Level ?)",
                "Members: ? (? online)",
                "Channels: ?",
                "Roles: 0",
            ]
        );
        assert_eq!(
            buttons(m),
            [
                ("Server Info".into(), ButtonTone::Primary),
                ("Friends".into(), ButtonTone::Plain),
                ("Blocked Users".into(), ButtonTone::Plain),
                ("Ignored Users".into(), ButtonTone::Plain),
                ("Close".into(), ButtonTone::Plain),
            ]
        );
        // One op 8: the owner first, then the relationships.
        assert_eq!(h.sent.len(), 1);
        let frame = &h.sent[0].1;
        assert_eq!(frame.at(&["user_ids"]), Some(&j(r#"["5","11","21"]"#)));
        let nonce = frame.str_at(&["nonce"]).unwrap().to_string();
        let chunk = format!(
            r#"{{"op":0,"t":"GUILD_MEMBERS_CHUNK","d":{{"nonce":"{nonce}","chunk_count":1,"members":[
                {{"user":{{"id":"5","username":"boss","global_name":"The Boss"}}}},
                {{"user":{{"id":"11","username":"pal"}}}}]}}}}"#
        );
        assert!(matches!(dispatch(&p, &mut h, &chunk), Verdict::Drop));
        assert!(h.dispatched.is_empty(), "the window's answer is no message");
        assert_eq!(h.modals.len(), 2, "the window is drawn again");
        let m = &h.modals[1];
        assert_eq!(texts(m)[3], "Server Owner: The Boss");
        assert_eq!(
            buttons(m).into_iter().map(|(l, _)| l).collect::<Vec<_>>(),
            [
                "Server Info",
                "Friends (1)",
                "Blocked Users (0)",
                "Ignored Users (0)",
                "Close"
            ]
        );
    }

    #[test]
    fn tab_buttons_switch_the_window_and_a_close_forgets_it() {
        let p = ServerInfo::new();
        dispatch(
            &p,
            &mut Rec::default(),
            r#"{"op":0,"t":"READY","d":{"relationships":[{"id":"11","type":1},{"id":"12","type":1}]}}"#,
        );
        let mut h = server_77();
        click(&p, &mut h, 77);
        let tab = |h: &mut Rec, action| {
            ui(
                &p,
                h,
                UiEvent::ModalAction {
                    modal: WINDOW,
                    action,
                },
            );
            h.modals.last().cloned().unwrap()
        };
        // Before the chunk: the lists are loading.
        let m = tab(&mut h, TAB_FRIENDS);
        assert_eq!(texts(&m), ["Loading..."]);
        assert_eq!(m.buttons[1].tone, ButtonTone::Primary);
        let nonce = h.sent[0].1.str_at(&["nonce"]).unwrap().to_string();
        let chunk = format!(
            r#"{{"op":0,"t":"GUILD_MEMBERS_CHUNK","d":{{"nonce":"{nonce}","chunk_count":1,"members":[
                {{"user":{{"id":"12","username":"two"}}}},{{"user":{{"id":"11","username":"one"}}}}]}}}}"#
        );
        dispatch(&p, &mut h, &chunk);
        assert_eq!(texts(h.modals.last().unwrap()), ["one\ntwo"], "asked order");
        assert_eq!(texts(&tab(&mut h, TAB_BLOCKED)), ["No one here."]);
        // The replaced window is still the open one; Escape forgets it.
        ui(
            &p,
            &mut h,
            UiEvent::ModalClosed {
                modal: WINDOW,
                reason: CloseReason::Replaced,
            },
        );
        assert_eq!(texts(&tab(&mut h, TAB_INFO))[3], "Server Owner: 5");
        ui(
            &p,
            &mut h,
            UiEvent::ModalClosed {
                modal: WINDOW,
                reason: CloseReason::Escape,
            },
        );
        let before = h.modals.len();
        tab(&mut h, TAB_FRIENDS);
        assert_eq!(h.modals.len(), before, "no window, no redraw");
    }

    #[test]
    fn a_late_chunk_for_a_closed_window_is_dropped_quietly() {
        let p = ServerInfo::new();
        let mut h = server_77();
        click(&p, &mut h, 77);
        let nonce = h.sent[0].1.str_at(&["nonce"]).unwrap().to_string();
        ui(
            &p,
            &mut h,
            UiEvent::ModalClosed {
                modal: WINDOW,
                reason: CloseReason::Button,
            },
        );
        let chunk = format!(
            r#"{{"op":0,"t":"GUILD_MEMBERS_CHUNK","d":{{"nonce":"{nonce}","chunk_count":1,"members":[]}}}}"#
        );
        assert!(matches!(dispatch(&p, &mut h, &chunk), Verdict::Drop));
        assert_eq!(h.modals.len(), 1);
    }

    #[test]
    fn without_an_owner_or_relationships_nothing_is_looked_up() {
        let p = ServerInfo::new();
        let mut h = Rec {
            draws_modals: true,
            ..Rec::default()
        }
        .answer(
            "GET",
            "/guilds/77?with_counts=true",
            200,
            r#"{"name":"Bare"}"#,
        );
        click(&p, &mut h, 77);
        assert!(h.sent.is_empty());
        let m = &h.modals[0];
        assert_eq!(texts(m)[0], "Server Owner: ?");
        assert_eq!(m.buttons[1].label, "Friends (0)");
    }

    #[test]
    fn without_a_window_the_facts_come_as_a_notification() {
        let p = ServerInfo::new();
        let mut h = server_77();
        h.draws_modals = false;
        click(&p, &mut h, 77);
        assert_eq!(h.notes.len(), 1);
        let (title, body) = &h.notes[0];
        assert_eq!(title, "Test");
        assert!(
            body.starts_with("Server Owner: Loading...\nCreated At:"),
            "{body}"
        );
        // A tab click later finds no window.
        ui(
            &p,
            &mut h,
            UiEvent::ModalAction {
                modal: WINDOW,
                action: TAB_FRIENDS,
            },
        );
        assert!(h.modals.is_empty());
    }

    #[test]
    fn a_refused_server_is_a_notification() {
        let p = ServerInfo::new();
        let mut h = Rec {
            draws_modals: true,
            ..Rec::default()
        };
        click(&p, &mut h, 77);
        assert!(h.modals.is_empty());
        assert_eq!(
            h.notes,
            [("ServerInfo".into(), "Discord refused: HTTP 404".into())]
        );
    }

    #[test]
    fn the_window_speaks_russian() {
        let p = ServerInfo::new();
        let mut h = server_77();
        h.lang = "ru";
        click(&p, &mut h, 77);
        let m = &h.modals[0];
        assert_eq!(texts(m)[3], "Владелец: Загрузка...");
        assert_eq!(m.buttons[0].label, "О сервере");
    }
}
