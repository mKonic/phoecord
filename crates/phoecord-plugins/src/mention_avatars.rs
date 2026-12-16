//! MentionAvatars: a user's avatar beside their @mention in messages (Vencord: MentionAvatars, the
//! idea only; no code is taken from it).
//!
//! Phoenix builds a message's text in native code: the loader detours the run push of the chat
//! model's markup walk (`phoecord_loader::hooks::mention_avatars`, structural locator
//! `phoecord_sigs::locate::mention_avatars`, read on Stable 2.0.101321). Before a user mention's
//! `@name` it pushes an inline item of the kind a custom emoji is, whose id is the user's, and the
//! detour of the custom emoji URL gives that id the user's avatar picture instead of an emoji.
//!
//! This plugin notes the avatar of each user the client is told about ([`Avatars`], shared with
//! the loader): the users of the gateway's dispatches (messages and their `mentions`, members,
//! presences, the signed-in user) and of the REST answers that carry users (a channel's messages,
//! members, profiles). It reads them and changes nothing; a user it has not seen gets Discord's
//! default avatar for their id. Nobody is asked about anything.
//!
//! In-process, the plugin sees the gateway and REST. On a proxy launch the loader's
//! observer sees only the gateway. While its hooks are active, the loader also subscribes
//! to the proxy's stream of user ids and avatar hashes from message history. The proxy
//! forwards neither message contents nor user records and keeps no extra user cache.
//!
//! No settings (`[plugins.mention_avatars]`, off by default). Vencord's `showAtSymbol` is not
//! ported. Read when the client starts: turning it on or off needs a client restart. Found on
//! Stable 2.0.101321 and 2.0.101652, not on 0.1.0.2498 or 0.1.0.2208.

use crate::bounded::Bounded;
use crate::state::dispatch_data;
use phoecord_core::{Event, EventKind, Host, Manifest, Plugin, Val, Verdict};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};

pub const PLUGIN_ID: &str = "mention_avatars";
/// The CDN the client loads avatars from.
pub const CDN: &str = "https://cdn.discordapp.com";
/// The avatar's size in pixels asked of the CDN: twice a mention's line, for sharp edges.
pub const SIZE: u32 = 32;
/// Users whose avatar is remembered.
const USERS: usize = 20_000;
/// Mentions drawn with an avatar, remembered for the URL detour.
const SHOWN: usize = 4_096;
/// Discord's default avatars, picked from the user id.
const DEFAULT_AVATARS: u64 = 6;

/// The dispatches whose user objects carry an avatar.
const DISPATCHES: &[&str] = &[
    "READY",
    "READY_SUPPLEMENTAL",
    "MESSAGE_CREATE",
    "MESSAGE_UPDATE",
    "GUILD_CREATE",
    "GUILD_MEMBER_ADD",
    "GUILD_MEMBER_UPDATE",
    "GUILD_MEMBERS_CHUNK",
    "PRESENCE_UPDATE",
    "RELATIONSHIP_ADD",
    "CHANNEL_CREATE",
    "THREAD_MEMBERS_UPDATE",
    "TYPING_START",
    "USER_UPDATE",
];

/// Only mentions from a channel history response. `None` means the avatar was cleared.
type Batch = Vec<(u64, Option<String>)>;

/// One loader subscription. Dropping it releases its queue even if no further pages arrive.
pub struct History {
    _sender: Arc<SyncSender<Batch>>,
    pub updates: Receiver<Batch>,
}

/// The avatars of the users the client was told about, and the mentions drawn with one.
#[derive(Default)]
pub struct Avatars {
    /// A user's avatar hash, `None` for a user without one.
    users: Mutex<Option<Bounded<u64, Option<String>>>>,
    /// The ids the loader pushed as an inline avatar: only their URLs are swapped.
    shown: Mutex<Option<Bounded<u64, ()>>>,
    hooked: AtomicBool,
    history: Mutex<Vec<Weak<SyncSender<Batch>>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Avatars {
    /// Subscribe before the client opens a channel. A slow or disconnected loader must never
    /// stall a history request. Lost updates just leave the normal default avatar in place.
    pub fn subscribe(&self) -> History {
        let (sender, updates) = sync_channel(8);
        let sender = Arc::new(sender);
        let mut listeners = lock(&self.history);
        listeners.retain(|s| s.strong_count() != 0);
        listeners.push(Arc::downgrade(&sender));
        History {
            _sender: sender,
            updates,
        }
    }

    fn relay_mentions(&self, messages: &Val) {
        let listeners: Vec<_> = lock(&self.history)
            .iter()
            .filter_map(Weak::upgrade)
            .collect();
        if listeners.is_empty() {
            return;
        }
        // Only the `mentions` arrays, not authors, names, attachments or message text.
        let mut users = std::collections::HashMap::new();
        for message in messages.as_list() {
            let Some(mentions) = message.get("mentions") else {
                continue;
            };
            for user in mentions.as_list() {
                let Some(id) = user_id(user) else { continue };
                let hash = match user.get("avatar") {
                    Some(Val::Str(hash)) if is_hash(hash) => Some(hash.clone()),
                    Some(Val::Null) => None,
                    _ => continue,
                };
                users.insert(id, hash);
            }
        }
        // One tuple is at most 60 bytes as JSON. Keep each push under the 64 KiB IPC limit.
        let updates: Batch = users.into_iter().collect();
        for batch in updates.chunks(512) {
            for listener in &listeners {
                let _ = listener.try_send(batch.to_vec());
            }
        }
    }

    /// Notes `id`'s avatar, `None` for none. A hash that is not one is not noted.
    pub fn learn(&self, id: u64, hash: Option<&str>) {
        if hash.is_some_and(|h| !is_hash(h)) {
            return;
        }
        let mut users = lock(&self.users);
        let users = users.get_or_insert_with(|| Bounded::new(USERS));
        if users.get(&id).map(Option::as_deref) == Some(hash) {
            return;
        }
        users.put(id, hash.map(str::to_owned));
    }

    /// The avatar hash noted for `id`: `None` when nothing is, `Some(None)` for a user without
    /// one.
    pub fn hash(&self, id: u64) -> Option<Option<String>> {
        lock(&self.users).as_ref()?.get(&id).cloned()
    }

    /// The URL of `id`'s avatar: their own, else Discord's default one for the id.
    pub fn url(&self, id: u64) -> String {
        match self.hash(id).flatten() {
            Some(hash) => format!("{CDN}/avatars/{id}/{hash}.webp?size={SIZE}"),
            None => default_url(id),
        }
    }

    /// Notes that `id` is drawn as an inline avatar (the loader's run detour).
    pub fn show(&self, id: u64) {
        let mut shown = lock(&self.shown);
        shown
            .get_or_insert_with(|| Bounded::new(SHOWN))
            .insert(id, ());
    }

    /// The avatar URL for an inline item `id`, when the loader pushed it as an avatar (the
    /// loader's URL detour); `None` for any other id, a real emoji's.
    pub fn shown_url(&self, id: u64) -> Option<String> {
        lock(&self.shown).as_ref()?.get(&id)?;
        Some(self.url(id))
    }

    /// The loader's detours are in place.
    pub fn mark_hooked(&self) {
        self.hooked.store(true, Ordering::Release);
    }

    pub fn hooked(&self) -> bool {
        self.hooked.load(Ordering::Acquire)
    }
}

/// Discord's default avatar for `id` (the scheme of users without a discriminator).
pub fn default_url(id: u64) -> String {
    format!("{CDN}/embed/avatars/{}.png", (id >> 22) % DEFAULT_AVATARS)
}

/// An avatar hash: 32 lowercase hex digits, `a_` first for an animated one.
fn is_hash(h: &str) -> bool {
    let hex = h.strip_prefix("a_").unwrap_or(h);
    hex.len() == 32
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The model the plugin and the loader share in a process.
pub fn shared_avatars() -> Arc<Avatars> {
    static SHARED: OnceLock<Arc<Avatars>> = OnceLock::new();
    SHARED.get_or_init(|| Arc::new(Avatars::default())).clone()
}

/// A user object: a map with a snowflake `id` and a `username`.
fn user_id(v: &Val) -> Option<u64> {
    v.get("username")?;
    v.get("id")?.as_str()?.parse().ok()
}

/// Calls `f` on every user object in `v`, depth first.
fn each_user(v: &Val, f: &mut dyn FnMut(u64, &Val)) {
    match v {
        Val::Map(entries) => {
            for (_, child) in entries {
                each_user(child, f);
            }
            if let Some(id) = user_id(v) {
                f(id, v);
            }
        }
        Val::List(items) => {
            for child in items {
                each_user(child, f);
            }
        }
        _ => {}
    }
}

/// The routes whose answers carry users.
fn wanted_route(method: &str, route: &str) -> bool {
    if method != "GET" {
        return false;
    }
    let parts: Vec<&str> = route.trim_end_matches('/').split('/').collect();
    matches!(
        parts.as_slice(),
        ["", "users", _, "profile"]
            | ["", "users", "@me"]
            | ["", "users", "@me", "relationships"]
            | ["", "channels", _, "messages"]
            | ["", "channels", _, "pins"]
            | ["", "channels", _, "messages", "pins"]
            | ["", "guilds", _, "members"]
            | ["", "guilds", _, "members", "search"]
            | ["", "guilds", _, "messages", "search"]
            | ["", "channels", _, "messages", "search"]
    )
}

pub struct MentionAvatars {
    manifest: Manifest,
    avatars: Arc<Avatars>,
}

impl MentionAvatars {
    pub fn new() -> MentionAvatars {
        Self::with(shared_avatars())
    }

    pub fn with(avatars: Arc<Avatars>) -> MentionAvatars {
        let mut m = Manifest::new(
            PLUGIN_ID,
            "MentionAvatars",
            env!("CARGO_PKG_VERSION"),
            "A user's avatar beside their @mention in messages (Phoenix, needs a restart)",
        );
        m.authors = vec!["Cheterin Group".into()];
        m.vencord = Some("MentionAvatars".into());
        MentionAvatars {
            manifest: m,
            avatars,
        }
    }

    /// Notes the avatar of every user object in `v` that says what it is.
    fn learn(&self, v: &Val) {
        each_user(v, &mut |id, user| match user.get("avatar") {
            Some(Val::Str(hash)) => self.avatars.learn(id, Some(hash)),
            Some(Val::Null) => self.avatars.learn(id, None),
            _ => {}
        });
    }
}

impl Default for MentionAvatars {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for MentionAvatars {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn wants(&self, event: &EventKind) -> bool {
        match event {
            EventKind::Dispatch { name } => DISPATCHES.contains(name),
            EventKind::RestResponse { method, route } => wanted_route(method, route),
            _ => false,
        }
    }

    fn wants_gateway(&self) -> bool {
        true
    }

    fn on_event(&self, _: &mut dyn Host, event: Event<'_>) -> Verdict {
        if !self.avatars.hooked() {
            if let Event::RestResponse {
                method: "GET",
                route,
                status: 200..=299,
                body,
            } = event
                && route.trim_end_matches('/').ends_with("/messages")
                && phoecord_core::route::message_route_channel(route).is_some()
            {
                self.avatars.relay_mentions(body);
            }
            return Verdict::Pass;
        }
        match event {
            Event::Dispatch { name, payload, .. } if DISPATCHES.contains(&name) => {
                self.learn(dispatch_data(payload));
            }
            Event::RestResponse {
                method,
                route,
                status: 200..=299,
                body,
            } if wanted_route(method, route) => self.learn(&*body),
            _ => {}
        }
        Verdict::Pass
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Rec, j};

    const HASH: &str = "0123456789abcdef0123456789abcdef";

    fn setup() -> (MentionAvatars, Arc<Avatars>, Rec) {
        let avatars = Arc::new(Avatars::default());
        avatars.mark_hooked();
        (
            MentionAvatars::with(avatars.clone()),
            avatars,
            Rec::default(),
        )
    }

    fn dispatch(p: &MentionAvatars, h: &mut Rec, t: &str, d: &str) -> Verdict {
        let mut f = j(&format!(r#"{{"op":0,"t":"{t}","d":{d}}}"#));
        p.on_event(
            h,
            Event::Dispatch {
                name: t,
                payload: &mut f,
                extra: &mut Vec::new(),
            },
        )
    }

    #[test]
    fn a_message_notes_its_author_and_mentions_and_changes_nothing() {
        let (p, avatars, mut h) = setup();
        let msg = format!(
            r#"{{"id":"9","author":{{"id":"2","username":"bob","avatar":"a_{HASH}"}},
            "mentions":[{{"id":"3","username":"eve","avatar":null}},{{"id":"4","username":"x"}}]}}"#
        );
        assert_eq!(dispatch(&p, &mut h, "MESSAGE_CREATE", &msg), Verdict::Pass);
        assert_eq!(avatars.hash(2), Some(Some(format!("a_{HASH}"))));
        assert_eq!(avatars.hash(3), Some(None));
        assert_eq!(avatars.hash(4), None, "no avatar field, nothing known");
        assert_eq!(
            avatars.url(2),
            format!("https://cdn.discordapp.com/avatars/2/a_{HASH}.webp?size=32")
        );
    }

    #[test]
    fn a_user_without_an_avatar_gets_the_default_for_the_id() {
        let avatars = Avatars::default();
        let id = 81_384_788_765_712_384_u64;
        assert_eq!(
            avatars.url(id),
            format!(
                "https://cdn.discordapp.com/embed/avatars/{}.png",
                (id >> 22) % 6
            )
        );
        avatars.learn(id, None);
        assert_eq!(avatars.url(id), default_url(id));
    }

    #[test]
    fn only_a_shown_mention_gets_a_url_so_real_emoji_stay() {
        let avatars = Avatars::default();
        avatars.learn(5, Some(HASH));
        assert_eq!(avatars.shown_url(5), None, "an emoji id is never swapped");
        avatars.show(5);
        assert_eq!(
            avatars.shown_url(5).as_deref(),
            Some(format!("https://cdn.discordapp.com/avatars/5/{HASH}.webp?size=32").as_str())
        );
    }

    #[test]
    fn a_bad_hash_is_not_noted() {
        let avatars = Avatars::default();
        for bad in [
            "",
            "../x",
            "0123",
            &format!("{HASH}0"),
            &HASH.to_uppercase(),
        ] {
            avatars.learn(7, Some(bad));
            assert_eq!(avatars.hash(7), None, "{bad}");
        }
        avatars.learn(7, Some(HASH));
        avatars.learn(7, Some("nope"));
        assert_eq!(
            avatars.hash(7),
            Some(Some(HASH.into())),
            "a bad one keeps the old"
        );
    }

    #[test]
    fn rest_answers_with_users_are_read() {
        let (p, avatars, mut h) = setup();
        let mut body = j(&format!(
            r#"[{{"id":"1","author":{{"id":"6","username":"amy","avatar":"{HASH}"}}}}]"#
        ));
        let v = p.on_event(
            &mut h,
            Event::RestResponse {
                method: "GET",
                route: "/channels/1/messages",
                status: 200,
                body: &mut body,
            },
        );
        assert_eq!(v, Verdict::Pass);
        assert_eq!(avatars.hash(6), Some(Some(HASH.into())));
        assert!(p.wants(&EventKind::RestResponse {
            method: "GET",
            route: "/guilds/1/members"
        }));
        assert!(!p.wants(&EventKind::RestResponse {
            method: "POST",
            route: "/channels/1/messages"
        }));
    }

    #[test]
    fn proxy_relays_only_valid_mentions_from_successful_history() {
        let avatars = Arc::new(Avatars::default());
        let plugin = MentionAvatars::with(avatars.clone());
        let a = avatars.subscribe();
        let b = avatars.subscribe();
        let mut body = j(&format!(
            r#"[{{"author":{{"id":"1","username":"a","avatar":"{HASH}"}},
            "mentions":[{{"id":"2","username":"b","avatar":"a_{HASH}"}},
                         {{"id":"3","username":"c","avatar":null}},
                         {{"id":"4","username":"d","avatar":"bad"}}]}}]"#
        ));
        let original = body.clone();
        for (status, route) in [
            (403, "/channels/5/messages"),
            (200, "/guilds/5/members"),
            (200, "/channels/5/messages"),
        ] {
            assert_eq!(
                plugin.on_event(
                    &mut Rec::default(),
                    Event::RestResponse {
                        method: "GET",
                        route,
                        status,
                        body: &mut body,
                    }
                ),
                Verdict::Pass
            );
        }
        for feed in [a, b] {
            let mut got = feed.updates.try_recv().unwrap();
            got.sort();
            assert_eq!(got, [(2, Some(format!("a_{HASH}"))), (3, None)]);
            assert!(feed.updates.try_recv().is_err());
        }
        assert_eq!(body, original);
        assert_eq!(avatars.hash(2), None, "no second user cache in the proxy");
    }

    #[test]
    fn nothing_is_noted_when_the_loader_did_not_hook() {
        let avatars = Arc::new(Avatars::default());
        let p = MentionAvatars::with(avatars.clone());
        let mut h = Rec::default();
        let msg = format!(r#"{{"author":{{"id":"2","username":"bob","avatar":"{HASH}"}}}}"#);
        dispatch(&p, &mut h, "MESSAGE_CREATE", &msg);
        assert_eq!(avatars.hash(2), None);
    }

    #[test]
    fn the_manifest_and_no_settings() {
        let p = MentionAvatars::new();
        assert_eq!(p.manifest().id, PLUGIN_ID);
        assert_eq!(p.manifest().vencord.as_deref(), Some("MentionAvatars"));
        assert!(crate::settings::specs(PLUGIN_ID).is_empty());
    }
}
