//! Loader ↔ proxy IPC: the message types, the line codec and the retry schedule.
//!
//! The loader (inside the Discord client) is the *client* and `phoecord run` / `launch` is the
//! *server* of a per-user Windows named pipe ([`crate::pipe`]). This module has no OS code, so
//! both sides use it (the proxy depends on this crate with the `dll` feature off) and the tests run
//! on every OS. It is the one place that defines the protocol.
//!
//! Wire format: JSON lines, one message per line, UTF-8, `\n` terminated. Every message is an
//! object with a protocol version `v` and a `type`:
//!
//! | `type` | direction | fields |
//! |:---|:---|:---|
//! | `hello` | loader → proxy | `loader_version`, `client_version?`, `text_hash`, `pid`, `detect_ms` |
//! | `status` | loader → proxy | `ui` (bool), `reason?` (why it is off) |
//! | `settings.get` | loader → proxy | `id`, `key` |
//! | `settings.set` | loader → proxy | `id`, `key`, `value` (a JSON scalar) |
//! | `settings.value` | proxy → loader | `id`, `key`, `value?` (absent: unset), `error?` |
//! | `ui.event` | loader → proxy | `name`, `payload` (any JSON); `menu_action`: see [`menu_action`] |
//! | `menu.get` | loader → proxy | `id` |
//! | `menu.items` | proxy → loader | `id`, `items` ([`MenuItem`]: `plugin`, `entry`, `label`) |
//! | `plugins.get` | loader → proxy | `id` |
//! | `modal.poll` | loader → proxy | `id`; the proxy answers when it has something, or after a while |
//! | `avatars.sub` | loader → proxy | subscribe to the avatar hashes of users mentioned in channel history |
//! | `avatars.push` | proxy → loader | `users`: pairs of user id and nullable avatar hash; empty for keep-alive |
//! | `profile.get` | loader → proxy | `id`, `user` |
//! | `profile.data` | proxy → loader | `id`, `url?`, `body?` (JSON text) |
//! | `modal.op` | proxy → loader | `id`, `op?` ([`ModalOp`]: a plugin's window opened or closed) |
//! | `timeout.get` | loader → proxy | `id`, `message` |
//! | `timeout.value` | proxy → loader | `id`, `until_ms?`, `hover_only` |
//! | `menu.show.get` | loader → proxy | `id`, `code`, `target` (a message or channel id) |
//! | `menu.show.value` | proxy → loader | `id`, `shown` (whether that menu entry applies to the target) |
//! | `menu.gate.sub` | loader → proxy | `id`; the proxy keeps this connection and pushes `menu.gate.push` lines on it until it closes |
//! | `menu.gate.push` | proxy → loader | `kind`, `reset?`, `add`, `remove` (ids of one set of `phoecord_plugins::menu_gate::Kind`; `reset` replaces the set) |
//! | `account.get` | loader → proxy | `id` |
//! | `account.value` | proxy → loader | `id`, `user_id?` |
//! | `members.get` | loader → proxy | `id`, `guild` |
//! | `members.value` | proxy → loader | `id`, `guild`, `members?`, `online?` (MemberCount's counts of a server) |
//! | `plugins.list` | proxy → loader | `id`, `plugins` ([`PluginInfo`]), `more` (another `plugins.list` with this `id` follows) |
//!
//! A line longer than [`MAX_LINE`] bytes, invalid JSON, an unknown `type` or another `v` is an
//! error, and the receiver drops the connection.

use phoecord_core::{ButtonTone, CloseReason, Modal, ModalButton, ModalItem, UiEvent};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{self, BufRead, Read};

/// Version of the protocol, sent as `v` in every message.
pub const PROTOCOL_VERSION: u32 = 1;

/// The longest line (without the newline) either side accepts or sends.
pub const MAX_LINE: usize = 64 * 1024;

/// A message without its version; [`Envelope`] adds `v`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Msg {
    /// First message of a connection: who the loader is and which client build it sits in.
    #[serde(rename = "hello")]
    Hello {
        loader_version: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_version: Option<String>,
        /// SHA-256 of the client's `.text` section (lowercase hex).
        text_hash: String,
        pid: u32,
        /// How long build detection took.
        detect_ms: u64,
    },
    /// Whether the UI layer is on and, when it is off, why ("no signatures").
    #[serde(rename = "status")]
    Status {
        ui: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Ask for a setting of the loader's own section.
    #[serde(rename = "settings.get")]
    SettingsGet { id: u64, key: String },
    /// Store a setting of the loader's own section.
    #[serde(rename = "settings.set")]
    SettingsSet { id: u64, key: String, value: Value },
    /// The proxy's answer to `settings.get` and `settings.set`.
    #[serde(rename = "settings.value")]
    SettingsValue {
        id: u64,
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Something happened in the client UI. `menu_action` runs the plugin's menu entry (2.3.5);
    /// other names are logged.
    #[serde(rename = "ui.event")]
    UiEvent { name: String, payload: Value },
    /// Ask for the plugin entries of the message context menu (2.3.5).
    #[serde(rename = "menu.get")]
    MenuGet { id: u64 },
    /// The proxy's answer to `menu.get`: the entries of the plugins that run now.
    #[serde(rename = "menu.items")]
    MenuItems { id: u64, items: Vec<MenuItem> },
    /// Wait for the next window a plugin of the proxy opens or closes: on the proxy transport
    /// the plugins run in the proxy, and only the loader can draw.
    #[serde(rename = "modal.poll")]
    ModalPoll { id: u64 },
    /// The proxy's answer to `modal.poll`; no `op` when nothing happened in time.
    #[serde(rename = "modal.op")]
    ModalOp {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        op: Option<ModalOp>,
    },
    /// Ask about the timeout of a message's author (ShowTimeoutDuration).
    #[serde(rename = "timeout.get")]
    TimeoutGet { id: u64, message: u64 },
    /// The proxy's answer to `timeout.get`; no `until_ms` when the author has no running timeout.
    #[serde(rename = "timeout.value")]
    TimeoutValue {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until_ms: Option<i64>,
        #[serde(default)]
        hover_only: bool,
    },
    /// Ask whether a plugin's menu entry applies to a message or channel (`code` is
    /// `phoecord_plugins::menu_gate::code`).
    #[serde(rename = "menu.show.get")]
    MenuShowGet { id: u64, code: u8, target: u64 },
    /// The proxy's answer to `menu.show.get`.
    #[serde(rename = "menu.show.value")]
    MenuShowValue { id: u64, shown: bool },
    /// Subscribe to the menu gate's data: this connection stays open and the proxy pushes the
    /// sets of `phoecord_plugins::menu_gate::Kind` on it, so the loader decides which menu entries
    /// fit a target at once, with no `menu.show.get` per target. An older proxy drops the
    /// connection (an unknown `type`), and the loader keeps asking.
    #[serde(rename = "menu.gate.sub")]
    MenuGateSub { id: u64 },
    /// A change to one set the menu gate decides from (pushed on a `menu.gate.sub` connection).
    /// `reset` first empties the set (the whole set follows, in as many lines as it needs); `add`
    /// and `remove` are ids. A line with nothing in it is a keep-alive.
    #[serde(rename = "menu.gate.push")]
    MenuGatePush {
        kind: u8,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        reset: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        add: Vec<u64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        remove: Vec<u64>,
    },
    /// Ask whose account this is: the observer can miss the `READY` that says so.
    #[serde(rename = "account.get")]
    AccountGet { id: u64 },
    /// The proxy's answer to `account.get`; no `user_id` before it has seen the `READY`.
    #[serde(rename = "account.value")]
    AccountValue {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user_id: Option<u64>,
    },
    /// Ask who owns a server: the loader's names model reads the gateway only, and a server it
    /// never read an owner for has no crown. The proxy reads the REST answers too.
    #[serde(rename = "owner.get")]
    OwnerGet { id: u64, guild: u64 },
    /// The proxy's answer to `owner.get`; no `owner` when it does not know either.
    #[serde(rename = "owner.value")]
    OwnerValue {
        id: u64,
        guild: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owner: Option<u64>,
        /// What the proxy fetched of a server the gateway never carried (`id`, `owner_id`,
        /// `roles`), for the names model; an older proxy sends none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<Value>,
    },
    /// Ask for MemberCount's counts of a server (the server list's tooltip, P.81): on the proxy
    /// transport the plugin runs in the proxy, which also asks Discord for the exact counts.
    #[serde(rename = "members.get")]
    MembersGet { id: u64, guild: u64 },
    /// The proxy's answer to `members.get`; a number is absent while it is not known.
    #[serde(rename = "members.value")]
    MembersValue {
        id: u64,
        guild: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        members: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        online: Option<u64>,
    },
    /// The loader is drawing MentionAvatars but sees only gateway dispatches.
    #[serde(rename = "avatars.sub")]
    AvatarsSub,
    /// No message text or user records, just ids and validated hashes from history.
    #[serde(rename = "avatars.push")]
    AvatarsPush { users: Vec<(u64, Option<String>)> },
    /// Ask for the profile answer of a user the client got: on the proxy transport only the
    /// proxy sees it, and the loader's profile sections are made from it.
    #[serde(rename = "profile.get")]
    ProfileGet { id: u64, user: u64 },
    /// The proxy's answer to `profile.get`: the request's URL and the parts of the answer the
    /// sections use (as the plugins left them); absent when no answer is kept for that user.
    #[serde(rename = "profile.data")]
    ProfileData {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        body: Option<String>,
    },
    /// A click on a message row for MessageClickActions on the proxy transport, where the plugin
    /// runs (it knows the messages from the wire and calls REST to delete). The proxy runs it
    /// and answers with `message.commands`.
    #[serde(rename = "message.click")]
    MessageClick {
        id: u64,
        message: u64,
        count: u32,
        #[serde(default)]
        ctrl: bool,
        #[serde(default)]
        shift: bool,
        #[serde(default)]
        backspace: bool,
    },
    /// The proxy's answer to `message.click`: the client's own commands the plugin asked for
    /// (`reply` or `edit`, each with its message), which only the loader can run, in the click's
    /// listener; `error` when the plugin did not run.
    #[serde(rename = "message.commands")]
    MessageCommands {
        id: u64,
        #[serde(default)]
        commands: Vec<WireCommand>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Ask for every plugin the settings tab lists (2.3.3, on the proxy transport, where the
    /// loader has no engine of its own).
    #[serde(rename = "plugins.get")]
    PluginsGet { id: u64 },
    /// The proxy's answer to `plugins.get`, in as many lines as [`MAX_LINE`] needs: every line
    /// but the last has `more: true`.
    #[serde(rename = "plugins.list")]
    PluginsList {
        id: u64,
        plugins: Vec<PluginInfo>,
        #[serde(default)]
        more: bool,
    },
    /// Where Phoenix keeps its data (the folder holding `store/<account>/cache.sqlite`), as the
    /// loader inside it found it: the proxy's MessageLogger reads a message deleted before
    /// PhoeCord saw it from there, read-only. No answer. An older proxy drops the connection.
    #[serde(rename = "phoenix.store")]
    PhoenixStore { dir: String },
    /// Subscribe to MessageLogger's marks: this connection stays open and the proxy pushes every
    /// mark (`logger.push`), so the loader's message rows draw deleted and edited messages as an
    /// in-process launch does. While a loader is subscribed the proxy's MessageLogger leaves the
    /// messages' text alone and drops the deletions it keeps, as Sunbird does. An older proxy
    /// drops the connection (an unknown `type`), and the text stays marked.
    /// `keeps_own`: this client keeps your own deleted messages on screen itself (its
    /// pending-delete hook is in), so the plugin keeps their deletions in place instead of bringing
    /// them back as new messages. An older proxy ignores it.
    #[serde(rename = "logger.sub")]
    LoggerSub {
        id: u64,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        keeps_own: bool,
        /// The loader says each of your deletions it kept on screen (`logger.kept_own`), so one
        /// the client took off all the same (Shift+click on the trash button) is brought back.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        reports_kept: bool,
    },
    /// The client kept your message on screen when you deleted it (the loader's pending-delete
    /// hook gave up its pending delete). One line, no answer; an older proxy drops it.
    #[serde(rename = "logger.kept_own")]
    LoggerKeptOwn { message: u64 },
    /// A change to MessageLogger's marks (pushed on a `logger.sub` connection): `reset` first
    /// empties the loader's copy; `marks` are put (a new one or a changed one, whole), `remove`
    /// are ids that no longer have one. A line with nothing in it is a keep-alive.
    #[serde(rename = "logger.push")]
    LoggerPush {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        reset: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        marks: Vec<WireMark>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        remove: Vec<u64>,
    },
}

/// One of the client's own message commands on the pipe (`message.commands`): `command` is
/// `reply` or `edit`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireCommand {
    pub command: String,
    pub message: u64,
}

impl WireCommand {
    pub fn of(command: phoecord_core::MessageCommand, message: u64) -> Option<WireCommand> {
        let command = match command {
            phoecord_core::MessageCommand::Reply => "reply",
            phoecord_core::MessageCommand::Edit => "edit",
            _ => return None,
        };
        Some(WireCommand {
            command: command.into(),
            message,
        })
    }

    pub fn command(&self) -> Option<phoecord_core::MessageCommand> {
        match self.command.as_str() {
            "reply" => Some(phoecord_core::MessageCommand::Reply),
            "edit" => Some(phoecord_core::MessageCommand::Edit),
            _ => None,
        }
    }
}

/// One MessageLogger mark on the pipe (`phoecord_plugins::message_logger::Mark`, what the row
/// draws): times in Unix milliseconds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireMark {
    pub id: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<u64>,
    #[serde(default)]
    pub channel: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posted_at: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<WireChange>,
    /// The message's text now, sent with its history only: the row puts the earlier versions
    /// above that text. An older proxy leaves it out (they then go under the message).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    /// The names the author's header may show, sent with a history only: the row puts the
    /// earlier versions under that header. An older proxy leaves them out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
}

/// One line of a mark's history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireChange {
    pub text: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
    pub at: u64,
}

/// What one `logger.push` line may hold of marks, leaving room for the rest of the line.
const LOGGER_BUDGET: usize = MAX_LINE - 1024;

/// The `logger.push` lines that put `marks` and remove `remove`, `reset` on the first. A mark too
/// long for one line loses its oldest history lines until it fits. Always at least one line.
pub fn logger_lines(reset: bool, marks: Vec<WireMark>, remove: &[u64]) -> Vec<Msg> {
    let size = |m: &WireMark| serde_json::to_vec(m).map_or(usize::MAX, |v| v.len() + 1);
    let mut out = Vec::new();
    let mut batch: Vec<WireMark> = Vec::new();
    let mut used = 0;
    for mut mark in marks {
        while size(&mark) > LOGGER_BUDGET && !mark.changes.is_empty() {
            mark.changes.remove(0);
        }
        if size(&mark) > LOGGER_BUDGET || mark.changes.is_empty() {
            mark.current = None;
        }
        let len = size(&mark);
        if len > LOGGER_BUDGET {
            continue;
        }
        if used + len > LOGGER_BUDGET {
            out.push(std::mem::take(&mut batch));
            used = 0;
        }
        used += len;
        batch.push(mark);
    }
    if !batch.is_empty() {
        out.push(batch);
    }
    let mut lines: Vec<Msg> = out
        .into_iter()
        .map(|marks| Msg::LoggerPush {
            reset: false,
            marks,
            remove: Vec::new(),
        })
        .collect();
    for chunk in remove.chunks(GATE_CHUNK) {
        lines.push(Msg::LoggerPush {
            reset: false,
            marks: Vec::new(),
            remove: chunk.to_vec(),
        });
    }
    if lines.is_empty() && reset {
        lines.push(Msg::LoggerPush {
            reset: true,
            marks: Vec::new(),
            remove: Vec::new(),
        });
    } else if let Some(Msg::LoggerPush { reset: r, .. }) = lines.first_mut() {
        *r = reset;
    }
    lines
}

/// The most ids one `menu.gate.push` line carries (20 digits and a comma each fit [`MAX_LINE`]
/// with room to spare).
pub const GATE_CHUNK: usize = 2_500;

/// The `menu.gate.push` lines that make `kind` go from one set to the other: `reset` starts with
/// the whole set in `add`, else `add` and `remove` are the difference. Always at least one line.
pub fn gate_lines(kind: u8, reset: bool, add: &[u64], remove: &[u64]) -> Vec<Msg> {
    let mut out = Vec::new();
    for (i, chunk) in add.chunks(GATE_CHUNK).enumerate() {
        out.push(Msg::MenuGatePush {
            kind,
            reset: reset && i == 0,
            add: chunk.to_vec(),
            remove: Vec::new(),
        });
    }
    for chunk in remove.chunks(GATE_CHUNK) {
        out.push(Msg::MenuGatePush {
            kind,
            reset: false,
            add: Vec::new(),
            remove: chunk.to_vec(),
        });
    }
    if reset && add.is_empty() {
        out.push(Msg::MenuGatePush {
            kind,
            reset: true,
            add: Vec::new(),
            remove: Vec::new(),
        });
    }
    out
}

/// One plugin for the settings tab, its setting labels already in the user's language.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    /// A WASM package (else built in).
    #[serde(default)]
    pub package: bool,
    /// Turned off for this run by a panic.
    #[serde(default)]
    pub crashed: bool,
    /// The rights a package's `plugin.toml` asks for, as written there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rights: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<SettingInfo>,
}

/// One setting as `SettingSpec` describes it; `kind` is `SettingKind::name`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SettingInfo {
    pub key: String,
    pub kind: String,
    pub default: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<Value>,
    /// The label, translated.
    pub label: String,
    /// A choice's options as they read, translated, one for each of `options`; empty from an
    /// older proxy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub option_labels: Vec<String>,
    /// A number's lowest and highest value; absent when unlimited or from an older proxy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
}

/// The string key naming option `value` of the setting labelled `label`: `<label>-option-<value>`,
/// with a link cut to its file's name and what a Fluent identifier cannot hold turned into `-`.
pub fn option_key(label: &str, value: &str) -> String {
    let value: String = short_value(value)
        .chars()
        .map(|c| match c {
            c if c.is_ascii_alphanumeric() || c == '_' => c,
            _ => '-',
        })
        .collect();
    format!("{label}-option-{value}")
}

/// An option as it reads without a label: a link's file name without `.json`, else the value.
fn short_value(value: &str) -> &str {
    match value.rsplit_once('/') {
        Some((_, name)) if value.starts_with("https://") => name.trim_end_matches(".json"),
        _ => value,
    }
}

/// The text of one option of the setting labelled `label`: the plugin's own string
/// ([`option_key`]) as `t` gives it (the key itself when it has none), else the value.
pub fn option_text(t: &dyn Fn(&str) -> String, label: &str, value: &str) -> String {
    let key = option_key(label, value);
    let text = t(&key);
    if text == key {
        short_value(value).to_string()
    } else {
        text
    }
}

/// `plugins` as `plugins.list` replies to request `id`, each line at most [`MAX_LINE`] bytes. A
/// plugin that alone does not fit is left out (and named in the `Err` list, for the log).
pub fn plugins_lines(id: u64, plugins: Vec<PluginInfo>) -> (Vec<Msg>, Vec<String>) {
    let fits = |plugins: &[PluginInfo]| {
        encode_line(&Msg::PluginsList {
            id,
            plugins: plugins.to_vec(),
            more: true,
        })
        .is_ok()
    };
    let mut out: Vec<Vec<PluginInfo>> = vec![Vec::new()];
    let mut dropped = Vec::new();
    for p in plugins {
        if !fits(std::slice::from_ref(&p)) {
            dropped.push(p.id);
            continue;
        }
        let last = out.last_mut().expect("never empty");
        last.push(p);
        if !fits(last) {
            let p = last.pop().expect("just pushed");
            out.push(vec![p]);
        }
    }
    let n = out.len();
    let msgs = out
        .into_iter()
        .enumerate()
        .map(|(i, plugins)| Msg::PluginsList {
            id,
            plugins,
            more: i + 1 < n,
        })
        .collect();
    (msgs, dropped)
}

/// One plugin entry for a context menu, its label in the user's language.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuItem {
    pub plugin: String,
    pub entry: String,
    pub label: String,
    /// The menu it goes in: `message` (absent from older proxies), `user`, `channel`, `server`,
    /// `chat_bar` (a chat bar button, no ids).
    #[serde(default = "message_menu")]
    pub menu: String,
    /// A switch's button: whether it is on (absent for other entries).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<bool>,
    /// The client icon a context menu shows beside it, by name (absent: none, and from older
    /// proxies).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// The condition it is drawn under ([`phoecord_core::MenuWhen::name`]); absent: always, and
    /// from older proxies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
}

fn message_menu() -> String {
    "message".into()
}

/// The ids of the menu a click was in; which ones are set depends on `menu`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Click {
    pub menu: String,
    pub user_id: Option<u64>,
    pub guild_id: Option<u64>,
    pub channel_id: Option<u64>,
    pub message_id: Option<u64>,
}

/// A click on a plugin's menu entry as a `ui.event`: name `menu_action`, payload
/// `{"plugin", "entry", "menu", "user_id"?, "guild_id"?, "channel_id"?, "message_id"?}` (ids as
/// strings, as in Discord's JSON).
pub fn menu_action(plugin: &str, entry: &str, click: &Click) -> Msg {
    let mut p = serde_json::Map::new();
    p.insert("plugin".into(), plugin.into());
    p.insert("entry".into(), entry.into());
    p.insert("menu".into(), click.menu.clone().into());
    for (k, v) in [
        ("user_id", click.user_id),
        ("guild_id", click.guild_id),
        ("channel_id", click.channel_id),
        ("message_id", click.message_id),
    ] {
        if let Some(v) = v {
            p.insert(k.into(), v.to_string().into());
        }
    }
    Msg::UiEvent {
        name: "menu_action".into(),
        payload: Value::Object(p),
    }
}

/// The fields of a `menu_action` payload: (plugin, entry, click). A payload without `menu` is a
/// message-menu click.
pub fn parse_menu_action(payload: &Value) -> Option<(String, String, Click)> {
    let s = |k: &str| payload.get(k)?.as_str().map(str::to_string);
    let id = |k: &str| payload.get(k)?.as_str()?.parse::<u64>().ok();
    let click = Click {
        menu: s("menu").unwrap_or_else(message_menu),
        user_id: id("user_id"),
        guild_id: id("guild_id"),
        channel_id: id("channel_id"),
        message_id: id("message_id"),
    };
    Some((s("plugin")?, s("entry")?, click))
}

/// A plugin's window opening or closing, as the proxy tells the loader.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum ModalOp {
    Open { plugin: String, modal: WireModal },
    Close { plugin: String, modal: String },
}

/// A [`Modal`] on the wire.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireModal {
    pub id: String,
    pub title: String,
    /// The left pane of a two-pane window ([`Modal::side`]); absent from an older proxy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub side: Vec<WireItem>,
    #[serde(default)]
    pub body: Vec<WireItem>,
    #[serde(default)]
    pub buttons: Vec<WireButton>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireItem {
    Text {
        text: String,
    },
    Muted {
        text: String,
    },
    Alert {
        text: String,
    },
    Field {
        id: String,
        label: String,
    },
    Image {
        url: String,
        width: u32,
        height: u32,
    },
    Row {
        action: String,
        title: String,
        detail: String,
        tag: String,
    },
    Choice {
        action: String,
        label: String,
        open: bool,
        options: Vec<String>,
        picked: Option<usize>,
    },
    Entry {
        action: String,
        label: String,
        #[serde(default)]
        color: Option<u32>,
        #[serde(default)]
        icon: Option<String>,
        #[serde(default)]
        selected: bool,
    },
    Flag {
        label: String,
        #[serde(default)]
        state: Option<bool>,
        #[serde(default)]
        info: Option<String>,
        #[serde(default)]
        note: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireButton {
    pub id: String,
    pub label: String,
    /// `primary`, `danger`, `corner`, else plain.
    #[serde(default)]
    pub tone: String,
    #[serde(default)]
    pub keep_open: bool,
}

impl WireItem {
    /// An item on the wire; `None` for a kind this protocol does not carry.
    fn from_item(item: &ModalItem) -> Option<WireItem> {
        Some(match item {
            ModalItem::Text(t) => WireItem::Text { text: t.clone() },
            ModalItem::Muted(t) => WireItem::Muted { text: t.clone() },
            ModalItem::Alert(t) => WireItem::Alert { text: t.clone() },
            ModalItem::Field { id, label } => WireItem::Field {
                id: id.clone(),
                label: label.clone(),
            },
            ModalItem::Image { url, width, height } => WireItem::Image {
                url: url.clone(),
                width: *width,
                height: *height,
            },
            ModalItem::Row {
                action,
                title,
                detail,
                tag,
            } => WireItem::Row {
                action: action.clone(),
                title: title.clone(),
                detail: detail.clone(),
                tag: tag.clone(),
            },
            ModalItem::Choice {
                action,
                label,
                open,
                options,
                picked,
            } => WireItem::Choice {
                action: action.clone(),
                label: label.clone(),
                open: *open,
                options: options.clone(),
                picked: *picked,
            },
            ModalItem::Entry {
                action,
                label,
                color,
                icon,
                selected,
            } => WireItem::Entry {
                action: action.clone(),
                label: label.clone(),
                color: *color,
                icon: icon.clone(),
                selected: *selected,
            },
            ModalItem::Flag {
                label,
                state,
                info,
                note,
            } => WireItem::Flag {
                label: label.clone(),
                state: *state,
                info: info.clone(),
                note: note.clone(),
            },
            _ => return None,
        })
    }

    fn into_item(self) -> ModalItem {
        match self {
            WireItem::Text { text } => ModalItem::Text(text),
            WireItem::Muted { text } => ModalItem::Muted(text),
            WireItem::Alert { text } => ModalItem::Alert(text),
            WireItem::Field { id, label } => ModalItem::Field { id, label },
            WireItem::Image { url, width, height } => ModalItem::Image { url, width, height },
            WireItem::Row {
                action,
                title,
                detail,
                tag,
            } => ModalItem::Row {
                action,
                title,
                detail,
                tag,
            },
            WireItem::Choice {
                action,
                label,
                open,
                options,
                picked,
            } => ModalItem::Choice {
                action,
                label,
                open,
                options,
                picked,
            },
            WireItem::Entry {
                action,
                label,
                color,
                icon,
                selected,
            } => ModalItem::Entry {
                action,
                label,
                color,
                icon,
                selected,
            },
            WireItem::Flag {
                label,
                state,
                info,
                note,
            } => ModalItem::Flag {
                label,
                state,
                info,
                note,
            },
        }
    }
}

impl From<&Modal> for WireModal {
    fn from(m: &Modal) -> WireModal {
        WireModal {
            id: m.id.clone(),
            title: m.title.clone(),
            side: m.side.iter().filter_map(WireItem::from_item).collect(),
            body: m.body.iter().filter_map(WireItem::from_item).collect(),
            buttons: m
                .buttons
                .iter()
                .map(|b| WireButton {
                    id: b.id.clone(),
                    label: b.label.clone(),
                    tone: match b.tone {
                        ButtonTone::Primary => "primary",
                        ButtonTone::Danger => "danger",
                        ButtonTone::Corner => "corner",
                        _ => "plain",
                    }
                    .into(),
                    keep_open: b.keep_open,
                })
                .collect(),
        }
    }
}

impl From<WireModal> for Modal {
    fn from(w: WireModal) -> Modal {
        let mut m = Modal::new(w.id, w.title);
        for item in w.side {
            m = m.with_side(item.into_item());
        }
        for item in w.body {
            m = m.with(item.into_item());
        }
        for b in w.buttons {
            let tone = match b.tone.as_str() {
                "primary" => ButtonTone::Primary,
                "danger" => ButtonTone::Danger,
                "corner" => ButtonTone::Corner,
                _ => ButtonTone::Plain,
            };
            let mut button = ModalButton::new(b.id, b.label).tone(tone);
            if b.keep_open {
                button = button.keep_open();
            }
            m = m.button(button);
        }
        m
    }
}

/// What the user did with a window of a proxy plugin, or with the Spotify player card's buttons
/// (`PlayerAction`, #544: on a proxy launch the plugin that calls Spotify runs in the proxy), as a
/// `ui.event`: name `modal_event`.
pub fn modal_event(plugin: &str, event: &UiEvent<'_>) -> Option<Msg> {
    let mut p = serde_json::Map::new();
    p.insert("plugin".into(), plugin.into());
    p.insert("kind".into(), event.name().into());
    match event {
        UiEvent::ModalField {
            modal,
            field,
            value,
        } => {
            p.insert("modal".into(), (*modal).into());
            p.insert("field".into(), (*field).into());
            p.insert("value".into(), (*value).into());
        }
        UiEvent::ModalAction { modal, action } => {
            p.insert("modal".into(), (*modal).into());
            p.insert("action".into(), (*action).into());
        }
        UiEvent::ModalClosed { modal, reason } => {
            p.insert("modal".into(), (*modal).into());
            p.insert("reason".into(), reason.name().into());
        }
        UiEvent::PlayerAction { action } => {
            p.insert("action".into(), (*action).into());
        }
        _ => return None,
    }
    Some(Msg::UiEvent {
        name: "modal_event".into(),
        payload: Value::Object(p),
    })
}

/// The fields of a `modal_event` payload: the plugin and the event it gets.
pub fn parse_modal_event(payload: &Value) -> Option<(&str, UiEvent<'_>)> {
    let s = |k: &str| payload.get(k)?.as_str();
    let plugin = s("plugin")?;
    if s("kind") == Some("player_action") {
        return Some((
            plugin,
            UiEvent::PlayerAction {
                action: s("action")?,
            },
        ));
    }
    let modal = s("modal")?;
    let event = match (s("field"), s("action"), s("reason")) {
        (Some(field), _, _) => UiEvent::ModalField {
            modal,
            field,
            value: s("value")?,
        },
        (None, Some(action), _) => UiEvent::ModalAction { modal, action },
        (None, None, Some(reason)) => UiEvent::ModalClosed {
            modal,
            reason: CloseReason::ALL.into_iter().find(|r| r.name() == reason)?,
        },
        _ => return None,
    };
    Some((plugin, event))
}

/// A message on the wire.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Envelope {
    pub v: u32,
    #[serde(flatten)]
    pub msg: Msg,
}

/// Why a line was refused.
#[derive(Debug, PartialEq, Eq)]
pub enum LineError {
    TooLong,
    NotUtf8OrJson(String),
    Version(u32),
}

impl std::fmt::Display for LineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LineError::TooLong => write!(f, "line longer than {MAX_LINE} bytes"),
            LineError::NotUtf8OrJson(e) => write!(f, "not a valid message: {e}"),
            LineError::Version(v) => write!(f, "protocol version {v}, expected {PROTOCOL_VERSION}"),
        }
    }
}

impl std::error::Error for LineError {}

/// `msg` as one line including the `\n`. Fails when the line would exceed [`MAX_LINE`].
pub fn encode_line(msg: &Msg) -> Result<Vec<u8>, LineError> {
    let env = Envelope {
        v: PROTOCOL_VERSION,
        msg: msg.clone(),
    };
    let mut out = serde_json::to_vec(&env).map_err(|e| LineError::NotUtf8OrJson(e.to_string()))?;
    if out.len() > MAX_LINE {
        return Err(LineError::TooLong);
    }
    out.push(b'\n');
    Ok(out)
}

/// One received line (with or without its `\r\n`) as a message.
pub fn decode_line(line: &[u8]) -> Result<Msg, LineError> {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    if line.len() > MAX_LINE {
        return Err(LineError::TooLong);
    }
    let env: Envelope =
        serde_json::from_slice(line).map_err(|e| LineError::NotUtf8OrJson(e.to_string()))?;
    if env.v != PROTOCOL_VERSION {
        return Err(LineError::Version(env.v));
    }
    Ok(env.msg)
}

/// What [`read_line`] found.
#[derive(Debug, PartialEq, Eq)]
pub enum Read1 {
    /// The peer closed the connection before any byte of a new line.
    Eof,
    /// A line (newline included when it was there).
    Line(Vec<u8>),
}

/// Reads one line, never buffering more than [`MAX_LINE`] bytes plus the newline: a peer that
/// sends endless data without a newline gets [`LineError::TooLong`] after 64 KiB, not memory.
pub fn read_line<R: BufRead>(r: &mut R) -> io::Result<Result<Read1, LineError>> {
    let mut buf = Vec::new();
    let n = r
        .by_ref()
        .take(MAX_LINE as u64 + 2)
        .read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(Ok(Read1::Eof));
    }
    let body = buf.strip_suffix(b"\n").unwrap_or(&buf);
    let body = body.strip_suffix(b"\r").unwrap_or(body);
    if body.len() > MAX_LINE {
        return Ok(Err(LineError::TooLong));
    }
    Ok(Ok(Read1::Line(buf)))
}

/// `\\.\pipe\phoecord-<user SID>`: one pipe per user, so two users on one machine never meet.
pub fn pipe_name(user_sid: &str) -> String {
    format!(r"\\.\pipe\phoecord-{user_sid}")
}

/// The pipe of a portable run (PhoeCord Portable): `\\.\pipe\phoecord-<SID>-p<12 hex of the root>`,
/// so a portable PhoeCord and an installed one (or two portable folders) run side by side. The
/// root is compared case-insensitively with `/` as `\\` and without a `\\?\` prefix, so the proxy
/// (its executable's folder) and the loader (`PHOECORD_PORTABLE_ROOT`) name the same pipe.
pub fn portable_pipe_name(user_sid: &str, root: &std::path::Path) -> String {
    use sha2::{Digest, Sha256};
    let canon = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let text = canon
        .display()
        .to_string()
        .replace('/', "\\")
        .to_lowercase();
    let text = text
        .strip_prefix(r"\\?\")
        .unwrap_or(&text)
        .trim_end_matches('\\');
    let digest = Sha256::digest(text.as_bytes());
    let short: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    format!(r"\\.\pipe\phoecord-{user_sid}-p{short}")
}

/// Waits (ms) before each connection attempt of the loader; after the last one it gives up. The
/// proxy usually runs already (the client is started by `phoecord launch`), and when it starts a
/// moment later the later attempts catch it.
pub const CONNECT_DELAYS_MS: [u64; 5] = [0, 500, 2_000, 5_000, 15_000];

/// What the proxy logs for a connected loader.
pub fn describe_connection(hello: &Msg, status: Option<&Msg>) -> Option<String> {
    let Msg::Hello {
        loader_version,
        client_version,
        text_hash,
        pid,
        detect_ms,
    } = hello
    else {
        return None;
    };
    let ui = match status {
        Some(Msg::Status { ui: true, .. }) => "UI layer on".to_string(),
        Some(Msg::Status {
            ui: false,
            reason: Some(r),
        }) => format!("UI layer off ({r})"),
        Some(Msg::Status {
            ui: false,
            reason: None,
        }) => "UI layer off".to_string(),
        _ => "UI layer status not reported".to_string(),
    };
    Some(format!(
        "loader connected: build {}, hash {text_hash}, {ui} (loader {loader_version}, pid {pid}, detected in {detect_ms} ms)",
        client_version.as_deref().unwrap_or("unknown"),
    ))
}

#[cfg(test)]
mod tests {
    use phoecord_core::{ButtonTone, CloseReason, Modal, ModalButton, UiEvent};

    #[test]
    fn a_whole_gate_set_fits_in_lines_and_a_reset_comes_first_once() {
        let ids: Vec<u64> = (0..7_000).map(|i| u64::MAX - i).collect();
        let lines = super::gate_lines(3, true, &ids, &[]);
        assert_eq!(lines.len(), 3);
        let mut got = Vec::new();
        for (i, m) in lines.iter().enumerate() {
            // Every line is a legal line of the pipe, the longest ids included.
            let wire = super::encode_line(m).unwrap();
            let super::Msg::MenuGatePush {
                kind,
                reset,
                add,
                remove,
            } = super::decode_line(&wire).unwrap()
            else {
                panic!("{m:?}");
            };
            assert_eq!((kind, reset, remove.is_empty()), (3, i == 0, true));
            got.extend(add);
        }
        assert_eq!(got, ids);
    }

    #[test]
    fn member_counts_cross_the_pipe_and_an_unknown_one_is_left_out() {
        let ask = super::Msg::MembersGet { id: 1, guild: 42 };
        let wire = super::encode_line(&ask).unwrap();
        assert_eq!(super::decode_line(&wire).unwrap(), ask);
        let reply = super::Msg::MembersValue {
            id: 1,
            guild: 42,
            members: Some(1500),
            online: None,
        };
        let wire = super::encode_line(&reply).unwrap();
        assert!(!String::from_utf8_lossy(&wire).contains("online"));
        assert_eq!(super::decode_line(&wire).unwrap(), reply);
    }

    #[test]
    fn a_message_click_and_its_commands_cross_the_pipe() {
        use phoecord_core::MessageCommand;
        let ask = super::Msg::MessageClick {
            id: 1,
            message: 1_581_803_382_526_578_721,
            count: 2,
            ctrl: false,
            shift: true,
            backspace: false,
        };
        let wire = super::encode_line(&ask).unwrap();
        assert!(String::from_utf8_lossy(&wire).contains("\"message.click\""));
        assert_eq!(super::decode_line(&wire).unwrap(), ask);
        let commands: Vec<super::WireCommand> =
            [(MessageCommand::Reply, 9), (MessageCommand::Edit, 7)]
                .into_iter()
                .filter_map(|(c, m)| super::WireCommand::of(c, m))
                .collect();
        let reply = super::Msg::MessageCommands {
            id: 1,
            commands,
            error: None,
        };
        let wire = super::encode_line(&reply).unwrap();
        assert!(!String::from_utf8_lossy(&wire).contains("error"));
        let super::Msg::MessageCommands { commands, .. } = super::decode_line(&wire).unwrap()
        else {
            panic!("not message.commands")
        };
        let back: Vec<_> = commands.iter().map(|c| (c.command(), c.message)).collect();
        assert_eq!(
            back,
            [
                (Some(MessageCommand::Reply), 9),
                (Some(MessageCommand::Edit), 7)
            ]
        );
        let unknown = super::WireCommand {
            command: "pin".into(),
            message: 1,
        };
        assert_eq!(unknown.command(), None);
    }

    #[test]
    fn an_empty_reset_is_one_line_and_a_delta_with_nothing_is_none() {
        assert_eq!(super::gate_lines(1, true, &[], &[]).len(), 1);
        assert!(super::gate_lines(1, false, &[], &[]).is_empty());
        let lines = super::gate_lines(2, false, &[5], &[6, 7]);
        assert_eq!(lines.len(), 2);
        assert!(matches!(&lines[1], super::Msg::MenuGatePush { remove, .. } if remove == &[6, 7]));
    }

    #[test]
    fn rows_and_dropdowns_cross_the_pipe() {
        let modal = phoecord_core::Modal::new("w", "t")
            .with(phoecord_core::ModalItem::Row {
                action: "row:1".into(),
                title: "a".into(),
                detail: "b".into(),
                tag: "c".into(),
            })
            .with(phoecord_core::ModalItem::Choice {
                action: "var:1".into(),
                label: "l".into(),
                open: true,
                options: vec!["x".into()],
                picked: Some(0),
            });
        let wire = super::WireModal::from(&modal);
        let text = serde_json::to_string(&wire).unwrap();
        let back: super::WireModal = serde_json::from_str(&text).unwrap();
        assert_eq!(phoecord_core::Modal::from(back), modal);
    }

    /// The proxy's plugins run the windows; every part of one must reach the loader that draws it
    /// (PermissionsViewer's two panes arrived empty when the wire knew neither a side pane nor
    /// entries and flags).
    #[test]
    fn two_panes_with_entries_flags_and_a_corner_close_survive_the_wire() {
        let mut modal = Modal::new("w", "Roles")
            .button(ModalButton::new("close", "Close").tone(ButtonTone::Corner));
        for n in 0..phoecord_core::MAX_ROWS {
            modal = modal.with_side(phoecord_core::ModalItem::Entry {
                action: format!("pick:{n}"),
                label: format!("A role with a longish name {n}"),
                color: Some(0x99AAB5),
                icon: (n % 2 == 0)
                    .then(|| "https://cdn.discordapp.com/role-icons/1/abcdef.png".into()),
                selected: n == 3,
            });
        }
        for bit in 0..50u8 {
            modal = modal.with(phoecord_core::ModalItem::Flag {
                label: format!("Permission {bit}"),
                state: [Some(true), Some(false), None][usize::from(bit) % 3],
                info: Some(format!("info:{bit}")),
                note: (bit == 2).then(|| "What it is for.".into()),
            });
        }
        let msg = super::Msg::ModalOp {
            id: 1,
            op: Some(super::ModalOp::Open {
                plugin: "permissions_viewer".into(),
                modal: (&modal).into(),
            }),
        };
        let line = super::encode_line(&msg).expect("a full window fits one line");
        let Ok(super::Msg::ModalOp {
            op: Some(super::ModalOp::Open { modal: wire, .. }),
            ..
        }) = super::decode_line(&line)
        else {
            panic!("not a modal.op");
        };
        assert_eq!(Modal::from(wire), modal);
    }

    #[test]
    fn a_window_and_what_is_done_with_it_survive_the_wire() {
        let modal = Modal::new("m", "Title")
            .text("body")
            .field("note", "Note")
            .image("https://example.org/a.png", 10, 20)
            .button(ModalButton::new("ok", "OK").tone(ButtonTone::Primary))
            .button(ModalButton::new("copy", "Copy").keep_open());
        let msg = super::Msg::ModalOp {
            id: 1,
            op: Some(super::ModalOp::Open {
                plugin: "p".into(),
                modal: (&modal).into(),
            }),
        };
        let line = super::encode_line(&msg).unwrap();
        let back = super::decode_line(line.strip_suffix(b"\n").unwrap()).unwrap();
        let super::Msg::ModalOp {
            op: Some(super::ModalOp::Open { modal: wire, .. }),
            ..
        } = back
        else {
            panic!("{back:?}");
        };
        assert_eq!(Modal::from(wire), modal);

        for event in [
            UiEvent::ModalField {
                modal: "m",
                field: "note",
                value: "hi",
            },
            UiEvent::ModalAction {
                modal: "m",
                action: "ok",
            },
            UiEvent::ModalClosed {
                modal: "m",
                reason: CloseReason::Escape,
            },
            UiEvent::PlayerAction { action: "next" },
        ] {
            let Some(super::Msg::UiEvent { name, payload }) = super::modal_event("p", &event)
            else {
                panic!("{event:?}");
            };
            assert_eq!(name, "modal_event");
            let (plugin, parsed) = super::parse_modal_event(&payload).unwrap();
            assert_eq!(plugin, "p");
            assert_eq!(format!("{parsed:?}"), format!("{event:?}"));
        }
    }

    use super::*;

    fn info(id: &str, description_len: usize) -> PluginInfo {
        PluginInfo {
            id: id.into(),
            name: id.into(),
            version: "1.0.0".into(),
            description: "d".repeat(description_len),
            authors: vec![],
            package: false,
            crashed: false,
            rights: vec![],
            settings: vec![SettingInfo {
                option_labels: Vec::new(),
                key: "on".into(),
                kind: "bool".into(),
                default: Value::Bool(true),
                options: vec![],
                label: "On".into(),
                min: None,
                max: None,
            }],
        }
    }

    #[test]
    fn an_option_without_a_label_reads_as_its_value_and_a_link_as_its_file() {
        let none = |key: &str| key.to_string();
        let link = "https://cdn.example/themes/dark-plus.json";
        assert_eq!(option_text(&none, "setting-shiki-theme", link), "dark-plus");
        assert_eq!(option_text(&none, "s", "fxtwitter.com"), "fxtwitter.com");
        assert_eq!(option_key("s", "fxtwitter.com"), "s-option-fxtwitter-com");
    }

    #[test]
    fn the_plugin_list_is_split_into_lines_that_fit() {
        let plugins: Vec<_> = (0..40).map(|i| info(&format!("p{i}"), 4000)).collect();
        let (lines, dropped) = plugins_lines(9, plugins.clone());
        assert!(dropped.is_empty());
        assert!(lines.len() > 1, "160 KB do not fit one line");
        let mut back = Vec::new();
        for (i, m) in lines.iter().enumerate() {
            let encoded = encode_line(m).unwrap();
            assert!(encoded.len() <= MAX_LINE + 1);
            match decode_line(&encoded).unwrap() {
                Msg::PluginsList { id, plugins, more } => {
                    assert_eq!(id, 9);
                    assert_eq!(more, i + 1 < lines.len());
                    back.extend(plugins);
                }
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(back, plugins, "all, in order");

        let (lines, dropped) = plugins_lines(1, vec![info("huge", MAX_LINE), info("ok", 10)]);
        assert_eq!(dropped, ["huge"]);
        assert_eq!(
            lines,
            [Msg::PluginsList {
                id: 1,
                plugins: vec![info("ok", 10)],
                more: false
            }]
        );
        assert_eq!(
            plugins_lines(2, vec![]).0,
            [Msg::PluginsList {
                id: 2,
                plugins: vec![],
                more: false
            }],
            "an empty list is still an answer"
        );
    }
    use serde_json::json;
    use std::io::Cursor;

    fn samples() -> Vec<Msg> {
        vec![
            Msg::Hello {
                loader_version: "0.5.0".into(),
                client_version: Some("1.0.1355".into()),
                text_hash: "ab12".into(),
                pid: 4242,
                detect_ms: 9,
            },
            Msg::Hello {
                loader_version: "0.5.0".into(),
                client_version: None,
                text_hash: "ab12".into(),
                pid: 1,
                detect_ms: 0,
            },
            Msg::Status {
                ui: false,
                reason: Some("no signatures".into()),
            },
            Msg::Status {
                ui: true,
                reason: None,
            },
            Msg::SettingsGet {
                id: 1,
                key: "ui".into(),
            },
            Msg::SettingsSet {
                id: 2,
                key: "ui".into(),
                value: json!(true),
            },
            Msg::SettingsValue {
                id: 2,
                key: "ui".into(),
                value: Some(json!("x")),
                error: None,
            },
            Msg::UiEvent {
                name: "settings.opened".into(),
                payload: json!({"tab": 3, "list": [1, 2]}),
            },
            menu_action("view_raw", "view_raw", &message_click(11, 50)),
            Msg::MenuGet { id: 7 },
            Msg::MenuItems {
                id: 7,
                items: vec![MenuItem {
                    plugin: "view_raw".into(),
                    entry: "view_raw".into(),
                    label: "Исходник".into(),
                    menu: "message".into(),
                    on: None,
                    icon: Some("Code".into()),
                    when: Some("own_message".into()),
                }],
            },
        ]
    }

    fn message_click(channel: u64, message: u64) -> Click {
        Click {
            menu: "message".into(),
            channel_id: Some(channel),
            message_id: Some(message),
            ..Click::default()
        }
    }

    #[test]
    fn a_menu_action_reads_back() {
        let click = message_click(1219803441186996275, 7);
        let Msg::UiEvent { name, payload } = menu_action("p", "e", &click) else {
            panic!("not a ui.event");
        };
        assert_eq!(name, "menu_action");
        assert_eq!(payload["channel_id"], "1219803441186996275");
        assert!(payload.get("user_id").is_none(), "unset ids are left out");
        assert_eq!(
            parse_menu_action(&payload),
            Some(("p".into(), "e".into(), click))
        );
        // From before `menu` existed: a message-menu click.
        let old = json!({"plugin": "p", "entry": "e", "channel_id": "1", "message_id": "2"});
        assert_eq!(parse_menu_action(&old).unwrap().2, message_click(1, 2));
        assert_eq!(parse_menu_action(&json!({"plugin": "p"})), None);
        let user = Click {
            menu: "user".into(),
            user_id: Some(5),
            guild_id: Some(6),
            ..Click::default()
        };
        let Msg::UiEvent { payload, .. } = menu_action("p", "e", &user) else {
            panic!()
        };
        assert_eq!(parse_menu_action(&payload).unwrap().2, user);
        let item: MenuItem =
            serde_json::from_value(json!({"plugin": "p", "entry": "e", "label": "l"})).unwrap();
        assert_eq!(item.menu, "message");
        assert_eq!(item.when, None, "an older proxy names no condition");
    }

    #[test]
    fn every_message_round_trips_as_one_line() {
        for m in samples() {
            let line = encode_line(&m).unwrap();
            assert_eq!(line.iter().filter(|b| **b == b'\n').count(), 1);
            assert!(line.ends_with(b"\n"));
            assert_eq!(decode_line(&line).unwrap(), m);
        }
    }

    #[test]
    fn the_wire_format_is_the_documented_one() {
        let line = encode_line(&Msg::Status {
            ui: false,
            reason: Some("no signatures".into()),
        })
        .unwrap();
        let v: Value = serde_json::from_slice(&line).unwrap();
        assert_eq!(
            v,
            json!({"v": 1, "type": "status", "ui": false, "reason": "no signatures"})
        );
        let get = decode_line(br#"{"v":1,"type":"settings.get","id":7,"key":"k"}"#).unwrap();
        assert_eq!(
            get,
            Msg::SettingsGet {
                id: 7,
                key: "k".into()
            }
        );
        // CRLF is accepted.
        assert!(decode_line(b"{\"v\":1,\"type\":\"status\",\"ui\":true}\r\n").is_ok());
    }

    #[test]
    fn garbage_is_refused() {
        assert!(decode_line(b"hello").is_err());
        assert!(decode_line(b"").is_err());
        assert!(decode_line(&[0xff, 0xfe, b'\n']).is_err());
        assert!(decode_line(br#"{"v":1,"type":"nope"}"#).is_err());
        assert!(decode_line(br#"{"type":"status","ui":true}"#).is_err());
        assert_eq!(
            decode_line(br#"{"v":2,"type":"status","ui":true}"#),
            Err(LineError::Version(2))
        );
    }

    #[test]
    fn a_line_over_the_cap_is_refused_on_both_sides() {
        let big = Msg::UiEvent {
            name: "x".into(),
            payload: json!("a".repeat(MAX_LINE)),
        };
        assert_eq!(encode_line(&big), Err(LineError::TooLong));
        let mut long = vec![b'a'; MAX_LINE + 1];
        assert_eq!(decode_line(&long), Err(LineError::TooLong));
        // A line of exactly the cap passes the length check (and fails as JSON).
        long.truncate(MAX_LINE);
        assert!(matches!(
            decode_line(&long),
            Err(LineError::NotUtf8OrJson(_))
        ));
    }

    #[test]
    fn the_reader_stops_at_the_cap_without_buffering_the_rest() {
        let mut endless = Cursor::new(vec![b'x'; MAX_LINE * 4]);
        assert_eq!(read_line(&mut endless).unwrap(), Err(LineError::TooLong));
        assert!(
            endless.position() <= MAX_LINE as u64 + 2,
            "read {} bytes",
            endless.position()
        );

        let ok = format!("{}\n", "a".repeat(MAX_LINE));
        let mut c = Cursor::new(ok.into_bytes());
        assert!(
            matches!(read_line(&mut c).unwrap(), Ok(Read1::Line(l)) if l.len() == MAX_LINE + 1)
        );

        let mut two = Cursor::new(b"one\ntwo".to_vec());
        assert_eq!(
            read_line(&mut two).unwrap(),
            Ok(Read1::Line(b"one\n".to_vec()))
        );
        assert_eq!(
            read_line(&mut two).unwrap(),
            Ok(Read1::Line(b"two".to_vec()))
        );
        assert_eq!(read_line(&mut two).unwrap(), Ok(Read1::Eof));
    }

    #[test]
    fn portable_pipe_names_differ_from_the_installed_one_and_follow_the_root() {
        use std::path::Path;
        let installed = pipe_name("S-1-5-21-1");
        let a = portable_pipe_name("S-1-5-21-1", Path::new(r"C:\Nope\PhoeCord"));
        assert!(a.starts_with(r"\\.\pipe\phoecord-S-1-5-21-1-p"));
        assert_ne!(a, installed);
        assert_eq!(a.len(), installed.len() + 2 + 12);
        // Same root spelled differently: same pipe.
        assert_eq!(
            a,
            portable_pipe_name("S-1-5-21-1", Path::new(r"c:\nope\phoecord\\"))
        );
        assert_eq!(
            a,
            portable_pipe_name("S-1-5-21-1", Path::new("C:/Nope/PhoeCord"))
        );
        // Another folder: another pipe.
        assert_ne!(a, portable_pipe_name("S-1-5-21-1", Path::new(r"D:\Other")));
    }

    #[test]
    fn the_pipe_name_has_the_sid_and_the_log_line_says_what_the_task_asks() {
        assert_eq!(pipe_name("S-1-5-21-1"), r"\\.\pipe\phoecord-S-1-5-21-1");
        let all = samples();
        let (hello, status) = (&all[0], &all[2]);
        assert_eq!(
            describe_connection(hello, Some(status)).unwrap(),
            "loader connected: build 1.0.1355, hash ab12, UI layer off (no signatures) (loader 0.5.0, pid 4242, detected in 9 ms)"
        );
        assert!(
            describe_connection(hello, None)
                .unwrap()
                .contains("UI layer status not reported")
        );
        assert_eq!(describe_connection(status, None), None);
    }
}
