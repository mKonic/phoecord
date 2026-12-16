//! The proxy's end of the loader ↔ proxy IPC (protocol: [`phoecord_loader::ipc`]).
//!
//! `phoecord run` / `launch` call [`spawn`], which owns the per-user named pipe on Windows and the
//! per-user Unix socket on Linux (`phoecord_loader::pipe`, task 3.4.3: the loader is preloaded into
//! Linux Phoenix). Every connection is served on its own thread:
//! the proxy logs one `loader connected` line, answers `settings.get` / `settings.set` from
//! `config.toml` (the `[loader]` section only) and logs `ui.event` messages. Garbage, an
//! oversized line or a wrong protocol version drops the connection.
//!
//! The serving logic works on any `BufRead` / `Write`, so the tests run on every OS; only the
//! pipe or socket itself is OS code, and its `unsafe` lives in `phoecord_loader::pipe`.

use crate::config::Config;
use phoecord_loader::ipc::{self, Msg, Read1};
use phoecord_plugins::menu_gate::{self, Kind};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Where loader settings live in `config.toml`: `[loader]`.
pub const SECTION: &str = "loader";

/// Longest setting key.
const MAX_KEY: usize = 64;

/// Most loader connections served at once; one per client process is expected.
#[cfg(any(windows, unix))]
const MAX_CONNECTIONS: usize = 8;

/// Where the proxy writes what the loader tells it (production: the `tracing` log).
pub type Sink = Arc<dyn Fn(String) + Send + Sync>;

/// What the loader's menu hook (2.3.5) needs from the plugin chain: the entries to show and a way
/// to run one. [`crate::Proxy`] is the real one; set it with [`set_ui`] before [`spawn`].
pub trait UiHost: Send + Sync {
    fn menu_items(&self) -> Vec<ipc::MenuItem>;
    /// The account the gateway's `READY` named.
    fn account_id(&self) -> Option<u64> {
        None
    }
    fn menu_action(&self, plugin: &str, entry: &str, click: &ipc::Click) -> Result<(), String>;
    /// Who owns server `guild`, from what the gateway and REST answers told, or by asking Discord.
    fn guild_owner(&self, _guild: u64) -> Option<u64> {
        None
    }
    /// What the proxy fetched of a server the gateway never carried: `id`, `owner_id` and `roles`
    /// (the part the loader's names model reads). Already asked for by [`UiHost::guild_owner`].
    fn guild_data(&self, _guild: u64) -> Option<phoecord_core::Val> {
        None
    }
    /// What the user did with a window of one of the proxy's plugins.
    fn modal_event(&self, _plugin: &str, _event: phoecord_core::UiEvent<'_>) -> Result<(), String> {
        Err("no plugin chain here".into())
    }
    /// Every plugin the settings tab lists (2.3.3), labels in the user's language.
    fn plugins(&self) -> Vec<ipc::PluginInfo> {
        Vec::new()
    }
}

static UI: std::sync::OnceLock<Arc<dyn UiHost>> = std::sync::OnceLock::new();

/// Loader connections served now, by every pipe server of this process.
static LOADERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// How many loaders (one per Discord Phoenix running through this proxy) are connected now. A
/// running `phoecord run` installs a downloaded update only at zero (task 2.4.5, 2026-12-11).
pub fn loader_connections() -> usize {
    LOADERS.load(std::sync::atomic::Ordering::SeqCst)
}

/// The chain behind `menu.get` and `menu_action` for every loader connection (set once).
pub fn set_ui(ui: Arc<dyn UiHost>) {
    let _ = UI.set(ui);
}

/// The loader's settings, stored in the `[loader]` table of `config.toml`.
pub struct ConfigSettings {
    path: PathBuf,
    write: Mutex<()>,
}

impl ConfigSettings {
    pub fn new(path: PathBuf) -> ConfigSettings {
        ConfigSettings {
            path,
            write: Mutex::new(()),
        }
    }

    fn check_key(key: &str) -> Result<(), String> {
        let ok = !key.is_empty()
            && key.len() <= MAX_KEY
            && key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        if ok {
            Ok(())
        } else {
            Err(format!(
                "invalid key {key:?}: 1-{MAX_KEY} characters of letters, digits, _ and -"
            ))
        }
    }

    /// The value of `[loader] <key>`; `None` when it is not set.
    pub fn get(&self, key: &str) -> Result<Option<Value>, String> {
        Self::check_key(key)?;
        if !self.path.exists() {
            return Ok(None);
        }
        let cfg = Config::load(&self.path).map_err(|e| format!("{e:#}"))?;
        let Some(toml::Value::Table(t)) = cfg.extra.get(SECTION) else {
            return Ok(None);
        };
        match t.get(key) {
            Some(v) => serde_json::to_value(v).map(Some).map_err(|e| e.to_string()),
            None => Ok(None),
        }
    }

    /// Sets `[loader] <key>`; only booleans, numbers and strings are stored.
    pub fn set(&self, key: &str, value: Value) -> Result<(), String> {
        Self::check_key(key)?;
        let v: toml::Value =
            serde_json::from_value(value).map_err(|_| "value must be a scalar".to_string())?;
        if matches!(
            v,
            toml::Value::Array(_) | toml::Value::Table(_) | toml::Value::Datetime(_)
        ) {
            return Err("value must be a boolean, a number or a string".into());
        }
        let _guard = self.write.lock().unwrap();
        let mut cfg = Config::load_or_init(&self.path).map_err(|e| format!("{e:#}"))?;
        let entry = cfg
            .extra
            .entry(SECTION)
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
        let toml::Value::Table(t) = entry else {
            return Err(format!("`{SECTION}` in the config is not a table"));
        };
        t.insert(key.to_string(), v);
        cfg.save(&self.path).map_err(|e| format!("{e:#}"))
    }
}

/// Serves one connection until the loader closes it or sends something invalid. Returns why it
/// ended, for the log.
pub fn serve_connection<R: BufRead, W: Write>(
    mut reader: R,
    mut writer: W,
    settings: &ConfigSettings,
    sink: &Sink,
) -> String {
    let mut hello: Option<Msg> = None;
    let mut status: Option<Msg> = None;
    let mut announced = false;
    let announce = |hello: &Option<Msg>, status: &Option<Msg>, announced: &mut bool| {
        if !*announced
            && let Some(h) = hello
            && let Some(line) = ipc::describe_connection(h, status.as_ref())
        {
            *announced = true;
            sink(line);
        }
    };
    let end = loop {
        let line = match ipc::read_line(&mut reader) {
            Err(e) => break format!("read failed: {e}"),
            Ok(Err(e)) => break format!("dropped: {e}"),
            Ok(Ok(Read1::Eof)) => break "closed".to_string(),
            Ok(Ok(Read1::Line(l))) => l,
        };
        let msg = match ipc::decode_line(&line) {
            Ok(m) => m,
            Err(e) => break format!("dropped: {e}"),
        };
        match msg {
            Msg::Hello { pid, .. } => {
                // QuickMention's paste (P.42) goes to the client's window, not the proxy's.
                phoecord_loader::ui::clipboard::set_client_pid(pid);
                hello = Some(msg);
            }
            Msg::Status { .. } => {
                status = Some(msg);
                announce(&hello, &status, &mut announced);
            }
            Msg::SettingsGet { id, key } => {
                let reply = match settings.get(&key) {
                    Ok(value) => Msg::SettingsValue {
                        id,
                        key,
                        value,
                        error: None,
                    },
                    Err(error) => Msg::SettingsValue {
                        id,
                        key,
                        value: None,
                        error: Some(error),
                    },
                };
                if let Err(e) = reply_to(&mut writer, &reply) {
                    break format!("write failed: {e}");
                }
            }
            Msg::SettingsSet { id, key, value } => {
                let reply = match settings.set(&key, value.clone()) {
                    Ok(()) => Msg::SettingsValue {
                        id,
                        key,
                        value: Some(value),
                        error: None,
                    },
                    Err(error) => Msg::SettingsValue {
                        id,
                        key,
                        value: None,
                        error: Some(error),
                    },
                };
                if let Err(e) = reply_to(&mut writer, &reply) {
                    break format!("write failed: {e}");
                }
            }
            Msg::SettingsValue { .. } => break "dropped: a reply sent to the proxy".to_string(),
            Msg::UiEvent { name, payload } if name == "menu_action" => {
                match (ipc::parse_menu_action(&payload), UI.get()) {
                    (Some((plugin, entry, click)), Some(ui)) => {
                        // A click that reached no plugin is said at info: with the click not
                        // logged, a menu entry that does nothing could not be told from one
                        // that was never clicked.
                        match ui.menu_action(&plugin, &entry, &click) {
                            // Said for the live checks: which plugin heard which entry (no ids).
                            Ok(()) => tracing::info!(
                                "loader {} menu click {plugin}/{entry} given to {plugin}",
                                click.menu
                            ),
                            Err(e) => tracing::info!(
                                "loader {} menu click {plugin}/{entry} ran nothing: {e}",
                                click.menu
                            ),
                        }
                    }
                    (None, _) => {
                        tracing::debug!("loader menu_action without its fields: {payload}")
                    }
                    (_, None) => tracing::debug!("loader menu_action, but no plugin chain here"),
                }
            }
            Msg::UiEvent { name, payload } if name == "modal_event" => {
                match (ipc::parse_modal_event(&payload), UI.get()) {
                    (Some((plugin, event)), Some(ui)) => {
                        if let Err(e) = ui.modal_event(plugin, event) {
                            tracing::debug!("loader modal_event {plugin}: {e}");
                        }
                    }
                    _ => tracing::debug!("loader modal_event not run: {payload}"),
                }
            }
            Msg::UiEvent { name, payload } => {
                let payload = payload.to_string();
                let shown: String = payload.chars().take(200).collect();
                tracing::debug!("loader ui.event {name}: {shown}");
            }
            Msg::AccountGet { id } => {
                let user_id = UI.get().and_then(|ui| ui.account_id());
                if let Err(e) = reply_to(&mut writer, &Msg::AccountValue { id, user_id }) {
                    break format!("write failed: {e}");
                }
            }
            Msg::OwnerGet { id, guild } => {
                let owner = UI.get().and_then(|ui| ui.guild_owner(guild));
                let data = UI
                    .get()
                    .and_then(|ui| ui.guild_data(guild))
                    .map(|v| v.to_json())
                    .filter(|v| v.to_string().len() < phoecord_loader::ipc::MAX_LINE / 2);
                let reply = Msg::OwnerValue {
                    id,
                    guild,
                    owner,
                    data,
                };
                if let Err(e) = reply_to(&mut writer, &reply) {
                    break format!("write failed: {e}");
                }
            }
            Msg::MembersGet { id, guild } => {
                let counts = phoecord_plugins::member_count::shared_counts().of(guild);
                let reply = Msg::MembersValue {
                    id,
                    guild,
                    members: counts.and_then(|c| c.members),
                    online: counts.and_then(|c| c.online),
                };
                if let Err(e) = reply_to(&mut writer, &reply) {
                    break format!("write failed: {e}");
                }
            }
            Msg::MenuGet { id } => {
                let items = UI.get().map(|ui| ui.menu_items()).unwrap_or_default();
                if let Err(e) = reply_to(&mut writer, &Msg::MenuItems { id, items }) {
                    break format!("write failed: {e}");
                }
            }
            Msg::TimeoutGet { id, message } => {
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as i64);
                let timeout = phoecord_plugins::show_timeout_duration::shared_timeouts()
                    .of_message(message, now_ms);
                let reply = Msg::TimeoutValue {
                    id,
                    until_ms: timeout.map(|t| t.until_ms),
                    hover_only: timeout.is_some_and(|t| t.hover_only),
                };
                if let Err(e) = reply_to(&mut writer, &reply) {
                    break format!("write failed: {e}");
                }
            }
            Msg::MessageClick {
                id,
                message,
                count,
                ctrl,
                shift,
                backspace,
            } => {
                let reply = message_click_reply(id, message, count, ctrl, shift, backspace);
                if let Err(e) = reply_to(&mut writer, &reply) {
                    break format!("write failed: {e}");
                }
            }
            Msg::ModalPoll { id } => {
                let op = crate::modal_relay::shared().next(crate::modal_relay::WAIT);
                if let Err(e) = reply_to(&mut writer, &Msg::ModalOp { id, op }) {
                    break format!("write failed: {e}");
                }
            }
            Msg::MenuShowGet { id, code, target } => {
                let shown = phoecord_plugins::menu_gate::answer(code, target);
                if let Err(e) = reply_to(&mut writer, &Msg::MenuShowValue { id, shown }) {
                    break format!("write failed: {e}");
                }
            }
            Msg::MenuGateSub { .. } => {
                // This connection now only carries pushes, until the loader goes.
                let end = serve_gate(
                    &mut writer,
                    &phoecord_plugins::menu_gate::snapshot,
                    GATE_TICK,
                );
                break end;
            }
            Msg::PhoenixStore { dir } => {
                // An absolute folder only: what the loader inside Phoenix found.
                let dir = PathBuf::from(dir);
                if dir.is_absolute() {
                    phoecord_transport::phoenix_store::set_data_dir(dir);
                }
            }
            Msg::LoggerKeptOwn { message } => {
                phoecord_plugins::message_logger::shared_marks().note_client_kept(message);
            }
            Msg::LoggerSub {
                id,
                keeps_own,
                reports_kept,
            } => {
                // This connection now only carries MessageLogger's marks, until the loader goes;
                // meanwhile its rows draw them, so the plugin leaves the text alone.
                let marks = phoecord_plugins::message_logger::shared_marks();
                marks.show_in_rows();
                if keeps_own {
                    marks.client_keeps_own();
                }
                let reports_kept = keeps_own && reports_kept;
                if reports_kept {
                    marks.kept_reports_on();
                }
                tracing::info!(
                    "message logger: loader subscribed (subscription {id}; {} now draw the rows, kept deletions are dropped for the client; the client keeps your own deleted messages: {keeps_own})",
                    marks.rows()
                );
                let end = serve_logger(&mut writer, &|| marks.all(), GATE_TICK);
                marks.rows_gone();
                if keeps_own {
                    marks.own_keeper_gone();
                }
                if reports_kept {
                    marks.kept_reports_gone();
                }
                tracing::info!(
                    "message logger: loader unsubscribed (subscription {id}: {end}; {} left{})",
                    marks.rows(),
                    if marks.rows() == 0 {
                        ", kept deletions go to the client as updates with their lines"
                    } else {
                        ""
                    }
                );
                break end;
            }
            Msg::AvatarsSub => break serve_avatars(&mut writer, GATE_TICK),
            Msg::ProfileGet { id, user } => {
                let (url, body) = crate::profile_cache::get(user).unzip();
                if let Err(e) = reply_to(&mut writer, &Msg::ProfileData { id, url, body }) {
                    break format!("write failed: {e}");
                }
            }
            Msg::MenuItems { .. }
            | Msg::PluginsList { .. }
            | Msg::AccountValue { .. }
            | Msg::OwnerValue { .. }
            | Msg::MembersValue { .. }
            | Msg::ModalOp { .. }
            | Msg::TimeoutValue { .. }
            | Msg::MenuShowValue { .. }
            | Msg::MenuGatePush { .. }
            | Msg::LoggerPush { .. }
            | Msg::AvatarsPush { .. }
            | Msg::ProfileData { .. }
            | Msg::MessageCommands { .. } => {
                break "dropped: a reply sent to the proxy".to_string();
            }
            Msg::PluginsGet { id } => {
                let plugins = UI.get().map(|ui| ui.plugins()).unwrap_or_default();
                let (lines, dropped) = ipc::plugins_lines(id, plugins);
                if !dropped.is_empty() {
                    tracing::warn!(
                        "settings tab: too large for one IPC line, left out: {dropped:?}"
                    );
                }
                if let Err(e) = lines.iter().try_for_each(|m| reply_to(&mut writer, m)) {
                    break format!("write failed: {e}");
                }
            }
        }
    };
    announce(&hello, &status, &mut announced);
    end
}

/// How long the push of the menu gate's sets waits for a change before it sends a keep-alive (a
/// dead loader is found by the failed write) and looks again whatever was said.
const GATE_TICK: Duration = Duration::from_secs(10);
/// After a change, how long to wait for more of them: a burst of messages is one push.
const GATE_DEBOUNCE: Duration = Duration::from_millis(50);

/// What this connection's loader holds of each set of the menu gate.
#[derive(Default)]
struct GatePusher {
    sent: HashMap<Kind, HashSet<u64>>,
}

impl GatePusher {
    /// The lines that bring the loader's copy to what `snapshot` says now: each set whole the
    /// first time, then only the difference. Empty when nothing changed.
    fn next(&mut self, snapshot: &dyn Fn(Kind) -> Vec<u64>) -> Vec<Msg> {
        let mut out = Vec::new();
        for kind in Kind::ALL {
            let mut now = snapshot(kind);
            if now.len() > kind.cap() {
                now.drain(..now.len() - kind.cap());
            }
            let now_set: HashSet<u64> = now.iter().copied().collect();
            match self.sent.get(&kind) {
                None => out.extend(ipc::gate_lines(kind as u8, true, &now, &[])),
                Some(sent) => {
                    let add: Vec<u64> = now.iter().copied().filter(|i| !sent.contains(i)).collect();
                    let mut remove: Vec<u64> = sent
                        .iter()
                        .copied()
                        .filter(|i| !now_set.contains(i))
                        .collect();
                    remove.sort_unstable();
                    out.extend(ipc::gate_lines(kind as u8, false, &add, &remove));
                }
            }
            self.sent.insert(kind, now_set);
        }
        out
    }
}

/// Pushes the sets of the menu gate to the loader on `writer`: all of them at once, then the
/// difference after each change, until a write fails. Returns why it ended, for the log.
fn serve_gate<W: Write>(
    writer: &mut W,
    snapshot: &dyn Fn(Kind) -> Vec<u64>,
    tick: Duration,
) -> String {
    let mut pusher = GatePusher::default();
    loop {
        // Read the counter first: a change while this round runs makes the wait return at once.
        let seen = menu_gate::generation();
        let mut lines = pusher.next(snapshot);
        if lines.is_empty() {
            lines.push(Msg::MenuGatePush {
                kind: Kind::VoiceMessages as u8,
                reset: false,
                add: Vec::new(),
                remove: Vec::new(),
            });
        }
        if let Err(e) = lines.iter().try_for_each(|m| reply_to(writer, m)) {
            return format!("gate push: write failed: {e}");
        }
        if menu_gate::wait_changed(seen, tick) != seen {
            std::thread::sleep(GATE_DEBOUNCE);
        }
    }
}

/// An empty push is a keep-alive: a dead loader drops its subscription on the next write.
fn serve_avatars(writer: &mut impl Write, tick: Duration) -> String {
    let feed = phoecord_plugins::mention_avatars::shared_avatars().subscribe();
    loop {
        let users = feed.updates.recv_timeout(tick).unwrap_or_default();
        if let Err(e) = reply_to(writer, &Msg::AvatarsPush { users }) {
            return format!("avatars push: write failed: {e}");
        }
    }
}

/// A MessageLogger mark as the pipe carries it.
fn wire_mark(id: u64, mark: &phoecord_plugins::message_logger::Mark) -> ipc::WireMark {
    ipc::WireMark {
        id,
        deleted: mark.deleted,
        deleted_at: mark.deleted_at,
        channel: mark.channel_id,
        posted_at: mark.posted_at.clone(),
        changes: mark
            .changes
            .iter()
            .map(|c| ipc::WireChange {
                text: c.text.clone(),
                removed: c.removed,
                at: c.at,
            })
            .collect(),
        current: (!mark.changes.is_empty()).then(|| mark.current.content.clone()),
        names: if mark.changes.is_empty() {
            Vec::new()
        } else {
            mark.names.clone()
        },
    }
}

type MarkList = Vec<(u64, phoecord_plugins::message_logger::Mark)>;

/// What this connection's loader holds of MessageLogger's marks.
#[derive(Default)]
struct LoggerPusher {
    sent: Option<HashMap<u64, ipc::WireMark>>,
}

impl LoggerPusher {
    /// The lines that bring the loader's copy to `now`: everything the first time, then the
    /// marks that changed and the ids that lost theirs. Empty when nothing changed.
    fn next(&mut self, now: &MarkList) -> Vec<Msg> {
        let now: HashMap<u64, ipc::WireMark> = now
            .iter()
            .map(|(id, mark)| (*id, wire_mark(*id, mark)))
            .collect();
        let lines = match &self.sent {
            None => {
                let mut all: Vec<ipc::WireMark> = now.values().cloned().collect();
                all.sort_by_key(|m| m.id);
                ipc::logger_lines(true, all, &[])
            }
            Some(sent) => {
                let mut put: Vec<ipc::WireMark> = now
                    .values()
                    .filter(|m| sent.get(&m.id) != Some(*m))
                    .cloned()
                    .collect();
                put.sort_by_key(|m| m.id);
                let mut gone: Vec<u64> = sent
                    .keys()
                    .copied()
                    .filter(|id| !now.contains_key(id))
                    .collect();
                gone.sort_unstable();
                if put.is_empty() && gone.is_empty() {
                    Vec::new()
                } else {
                    ipc::logger_lines(false, put, &gone)
                }
            }
        };
        self.sent = Some(now);
        lines
    }
}

/// Pushes MessageLogger's marks to the loader on `writer`: all of them at once, then what changed
/// after each change (the marks wake the menu gate's counter), until a write fails. Returns why
/// it ended, for the log.
fn serve_logger<W: Write>(writer: &mut W, marks: &dyn Fn() -> MarkList, tick: Duration) -> String {
    let mut pusher = LoggerPusher::default();
    loop {
        let seen = menu_gate::generation();
        let mut lines = pusher.next(&marks());
        if lines.is_empty() {
            lines.push(Msg::LoggerPush {
                reset: false,
                marks: Vec::new(),
                remove: Vec::new(),
            });
        }
        if let Err(e) = lines.iter().try_for_each(|m| reply_to(writer, m)) {
            return format!("logger push: write failed: {e}");
        }
        if menu_gate::wait_changed(seen, tick) != seen {
            std::thread::sleep(GATE_DEBOUNCE);
        }
    }
}

/// Runs MessageClickActions for a click the loader saw and answers with the client's commands
/// the plugin asked for. A click that ran nothing is said once at info, the rest at debug.
fn message_click_reply(
    id: u64,
    message: u64,
    count: u32,
    ctrl: bool,
    shift: bool,
    backspace: bool,
) -> Msg {
    static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let event = phoecord_core::UiEvent::MessageClick {
        message_id: message,
        count,
        ctrl,
        shift,
        backspace,
    };
    let ran = match UI.get() {
        Some(ui) => crate::message_relay::shared()
            .collect(|| ui.modal_event("message_click_actions", event)),
        None => Err("no plugin chain here".to_string()),
    };
    match ran {
        Ok(asked) => {
            let commands: Vec<ipc::WireCommand> = asked
                .into_iter()
                .filter_map(|(c, m)| ipc::WireCommand::of(c, m))
                .collect();
            if !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
                tracing::info!(
                    "loader message row click given to message_click_actions (first of this run; {} command(s) back)",
                    commands.len()
                );
            }
            Msg::MessageCommands {
                id,
                commands,
                error: None,
            }
        }
        Err(e) => {
            tracing::info!("loader message row click ran nothing: {e}");
            Msg::MessageCommands {
                id,
                commands: Vec::new(),
                error: Some(e),
            }
        }
    }
}

fn reply_to<W: Write>(w: &mut W, m: &Msg) -> std::io::Result<()> {
    let line = ipc::encode_line(m).map_err(std::io::Error::other)?;
    w.write_all(&line)?;
    w.flush()
}

/// Starts the pipe (Windows) or socket (Unix) server for the current user on a background thread.
/// A failure to create it (another `phoecord run` owns it) is logged and the proxy goes on without
/// IPC.
pub fn spawn(config: PathBuf) {
    #[cfg(any(windows, unix))]
    {
        let sink: Sink = Arc::new(|line| tracing::info!("{line}"));
        match phoecord_loader::pipe::current_pipe_name() {
            Ok(name) => spawn_on(&name, config, sink),
            Err(e) => tracing::warn!("loader IPC is off: cannot name the pipe or socket: {e}"),
        }
    }
    #[cfg(not(any(windows, unix)))]
    let _ = config;
}

/// [`spawn`] on a named pipe (Windows) or socket path (Unix) of your choosing, with your own sink
/// (the tests).
#[cfg(any(windows, unix))]
pub fn spawn_on(pipe_name: &str, config: PathBuf, sink: Sink) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let mut server = match phoecord_loader::pipe::PipeServer::bind(pipe_name) {
        Ok(s) => s,
        Err(e) => {
            return tracing::warn!(
                "loader IPC is off: cannot create {pipe_name}: {e} (is another phoecord running?)"
            );
        }
    };
    tracing::debug!("loader IPC listens on {pipe_name}");
    let settings = Arc::new(ConfigSettings::new(config));
    let live = Arc::new(AtomicUsize::new(0));
    let spawned = std::thread::Builder::new()
        .name("phoecord-ipc".into())
        .spawn(move || {
            loop {
                let conn = match server.accept() {
                    Ok(c) => c,
                    Err(e) => {
                        tracing::debug!("loader IPC accept: {e}");
                        std::thread::sleep(std::time::Duration::from_millis(200));
                        continue;
                    }
                };
                if live.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                    live.fetch_sub(1, Ordering::SeqCst);
                    tracing::warn!("loader IPC: too many connections, one refused");
                    continue;
                }
                let (settings, sink, mine) = (settings.clone(), sink.clone(), live.clone());
                let spawned = std::thread::Builder::new()
                    .name("phoecord-ipc-conn".into())
                    .spawn(move || {
                        LOADERS.fetch_add(1, Ordering::SeqCst);
                        let reader = std::io::BufReader::new(&conn);
                        let end = serve_connection(reader, &conn, &settings, &sink);
                        tracing::debug!("loader connection {end}");
                        LOADERS.fetch_sub(1, Ordering::SeqCst);
                        mine.fetch_sub(1, Ordering::SeqCst);
                    });
                if spawned.is_err() {
                    // The closure (and the connection) was dropped with the failed spawn.
                    live.fetch_sub(1, Ordering::SeqCst);
                }
            }
        });
    if let Err(e) = spawned {
        tracing::warn!("loader IPC is off: cannot start its thread: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Cursor;

    fn temp(name: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("phoecord-test-ipc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.join("config.toml")
    }

    fn script(msgs: &[Msg]) -> Vec<u8> {
        msgs.iter()
            .flat_map(|m| ipc::encode_line(m).unwrap())
            .collect()
    }

    fn run(input: Vec<u8>, settings: &ConfigSettings) -> (String, Vec<String>, Vec<Msg>) {
        let logged = Arc::new(Mutex::new(Vec::new()));
        let l2 = logged.clone();
        let sink: Sink = Arc::new(move |s| l2.lock().unwrap().push(s));
        let mut out = Vec::new();
        let end = serve_connection(Cursor::new(input), &mut out, settings, &sink);
        let replies = out
            .split(|b| *b == b'\n')
            .filter(|l| !l.is_empty())
            .map(|l| ipc::decode_line(l).unwrap())
            .collect();
        let logged = logged.lock().unwrap().clone();
        (end, logged, replies)
    }

    fn sets(
        voice: &'static [u64],
        logged: &'static [u64],
        text: &'static [u64],
    ) -> impl Fn(Kind) -> Vec<u64> {
        move |k| {
            match k {
                Kind::VoiceMessages => voice,
                Kind::LoggedMessages => logged,
                Kind::NonVoiceChannels => text,
                _ => &[],
            }
            .to_vec()
        }
    }

    fn pushes(msgs: &[Msg], kind: Kind) -> Vec<(bool, Vec<u64>, Vec<u64>)> {
        msgs.iter()
            .filter_map(|m| match m {
                Msg::MenuGatePush {
                    kind: k,
                    reset,
                    add,
                    remove,
                } if *k == kind as u8 => Some((*reset, add.clone(), remove.clone())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_logger_push_sends_every_mark_first_then_what_changed() {
        use phoecord_plugins::message_logger::{Change, Mark};
        let mark = |deleted: bool, text: &str| Mark {
            deleted,
            deleted_at: deleted.then_some(5_000),
            channel_id: 9,
            changes: vec![Change {
                text: text.into(),
                removed: false,
                at: 1_000,
            }],
            ..Mark::default()
        };
        let mut p = LoggerPusher::default();
        let first = p.next(&vec![(1, mark(false, "a")), (2, mark(true, "b"))]);
        assert_eq!(first.len(), 1);
        let Msg::LoggerPush {
            reset,
            marks,
            remove,
        } = &first[0]
        else {
            panic!("{first:?}")
        };
        assert!(*reset && remove.is_empty());
        assert_eq!(marks.iter().map(|m| m.id).collect::<Vec<_>>(), [1, 2]);
        assert!(marks[1].deleted && marks[1].deleted_at == Some(5_000));
        assert_eq!(marks[0].changes[0].text, "a");
        // Nothing changed: nothing to say.
        assert!(
            p.next(&vec![(1, mark(false, "a")), (2, mark(true, "b"))])
                .is_empty()
        );
        // 1 deleted now, 2 cleared.
        let next = p.next(&vec![(1, mark(true, "a"))]);
        let Msg::LoggerPush {
            reset,
            marks,
            remove,
        } = &next[0]
        else {
            panic!("{next:?}")
        };
        assert!(!*reset);
        assert_eq!(marks.len(), 1);
        assert!(marks[0].id == 1 && marks[0].deleted);
        assert!(remove.is_empty());
        let Msg::LoggerPush { remove, .. } = &next[1] else {
            panic!("{next:?}")
        };
        assert_eq!(remove, &[2]);
        // The first push of nothing still says the copy is empty.
        let empty = LoggerPusher::default().next(&Vec::new());
        assert!(matches!(&empty[..], [Msg::LoggerPush { reset: true, .. }]));
    }

    #[test]
    fn the_gate_push_sends_every_set_whole_first_then_only_the_difference() {
        let mut p = GatePusher::default();
        let first = p.next(&sets(&[1, 2], &[], &[9]));
        assert_eq!(
            pushes(&first, Kind::VoiceMessages),
            vec![(true, vec![1, 2], vec![])]
        );
        // An empty set is still said, so the loader knows it is known.
        assert_eq!(
            pushes(&first, Kind::LoggedMessages),
            vec![(true, vec![], vec![])]
        );
        assert_eq!(
            pushes(&first, Kind::NonVoiceChannels),
            vec![(true, vec![9], vec![])]
        );
        assert!(p.next(&sets(&[1, 2], &[], &[9])).is_empty());
        let next = p.next(&sets(&[2, 3], &[], &[9]));
        assert_eq!(
            pushes(&next, Kind::VoiceMessages),
            vec![(false, vec![3], vec![]), (false, vec![], vec![1])]
        );
        assert_eq!(next.len(), 2);
    }

    #[test]
    fn the_message_flag_sets_are_pushed_like_the_others() {
        let mut p = GatePusher::default();
        let own = |ids: &'static [u64]| {
            move |k: Kind| match k {
                Kind::OwnMessages => ids.to_vec(),
                _ => Vec::new(),
            }
        };
        let first = p.next(&own(&[5, 6]));
        assert_eq!(
            pushes(&first, Kind::OwnMessages),
            vec![(true, vec![5, 6], vec![])]
        );
        // Every other flag is said whole and empty: the loader knows it is known.
        assert_eq!(
            pushes(&first, Kind::WithImages),
            vec![(true, vec![], vec![])]
        );
        let next = p.next(&own(&[6, 7]));
        assert_eq!(
            pushes(&next, Kind::OwnMessages),
            vec![(false, vec![7], vec![]), (false, vec![], vec![5])]
        );
    }

    /// A writer that takes `left` lines and then fails, as a closed pipe does.
    struct Limited {
        left: usize,
        lines: Vec<u8>,
    }

    impl Write for Limited {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            if self.left == 0 {
                return Err(std::io::ErrorKind::BrokenPipe.into());
            }
            self.left -= 1;
            self.lines.extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn mention_avatars_subscription_ends_when_the_loader_leaves() {
        let sub = ipc::encode_line(&Msg::AvatarsSub).unwrap();
        assert_eq!(ipc::decode_line(&sub).unwrap(), Msg::AvatarsSub);
        let mut writer = Limited {
            left: 1,
            lines: Vec::new(),
        };
        let end = serve_avatars(&mut writer, Duration::ZERO);
        assert!(end.contains("write failed"));
        assert_eq!(
            ipc::decode_line(&writer.lines).unwrap(),
            Msg::AvatarsPush { users: Vec::new() }
        );
    }

    #[test]
    fn a_subscribed_loader_gets_the_sets_at_once_and_keep_alives_until_the_pipe_breaks() {
        let sets_sent = Kind::ALL.len();
        let mut w = Limited {
            left: sets_sent + 2,
            lines: Vec::new(),
        };
        let end = serve_gate(&mut w, &sets(&[7], &[8], &[]), Duration::from_millis(5));
        assert!(end.contains("write failed"), "{end}");
        let msgs: Vec<Msg> = w
            .lines
            .split(|b| *b == b'\n')
            .filter(|l| !l.is_empty())
            .map(|l| ipc::decode_line(l).unwrap())
            .collect();
        // Every set whole, then keep-alives with nothing in them.
        assert_eq!(msgs.len(), sets_sent + 2);
        assert_eq!(
            pushes(&msgs, Kind::VoiceMessages)[0],
            (true, vec![7], vec![])
        );
        assert!(matches!(
            &msgs[sets_sent + 1],
            Msg::MenuGatePush { reset: false, add, remove, .. } if add.is_empty() && remove.is_empty()
        ));
    }

    #[test]
    fn a_subscription_turns_the_connection_into_a_push_that_ends_with_the_pipe() {
        // The script ends after the subscription: the loop is the gate push, not a reader.
        let input = script(&[Msg::MenuGateSub { id: 1 }]);
        let logged: Sink = Arc::new(|_| {});
        let mut w = Limited {
            left: 1,
            lines: Vec::new(),
        };
        let settings = ConfigSettings::new(temp("gate-sub"));
        let end = serve_connection(Cursor::new(input), &mut w, &settings, &logged);
        assert!(end.contains("write failed"), "{end}");
        assert!(!w.lines.is_empty());
    }

    fn hello() -> Msg {
        Msg::Hello {
            loader_version: "0.5.0".into(),
            client_version: Some("1.0.1355".into()),
            text_hash: "ab12".into(),
            pid: 7,
            detect_ms: 12,
        }
    }

    /// Lists one entry and records the clicks it is asked to run.
    struct FakeUi(Mutex<Vec<String>>);

    impl UiHost for FakeUi {
        fn menu_items(&self) -> Vec<ipc::MenuItem> {
            vec![ipc::MenuItem {
                plugin: "view_raw".into(),
                entry: "view_raw".into(),
                label: "View Raw".into(),
                menu: "message".into(),
                on: None,
                icon: None,
                when: None,
            }]
        }
        fn menu_action(&self, plugin: &str, entry: &str, c: &ipc::Click) -> Result<(), String> {
            let (ch, m) = (c.channel_id.unwrap_or(0), c.message_id.unwrap_or(0));
            self.0
                .lock()
                .unwrap()
                .push(format!("{plugin}/{entry} {} {ch} {m}", c.menu));
            Ok(())
        }
        fn plugins(&self) -> Vec<ipc::PluginInfo> {
            vec![ipc::PluginInfo {
                id: "view_raw".into(),
                name: "ViewRaw".into(),
                version: "1.0.0".into(),
                description: "Shows raw JSON".into(),
                authors: vec![],
                package: false,
                crashed: false,
                rights: vec![],
                settings: vec![],
            }]
        }
    }

    #[test]
    fn the_menu_is_listed_and_a_click_runs_through_the_chain() {
        // The only test that sets the process-wide UI host.
        static FAKE: std::sync::OnceLock<Arc<FakeUi>> = std::sync::OnceLock::new();
        let fake = FAKE
            .get_or_init(|| Arc::new(FakeUi(Mutex::new(Vec::new()))))
            .clone();
        set_ui(fake.clone());
        let s = ConfigSettings::new(temp("menu"));
        let (end, _, replies) = run(
            script(&[
                Msg::MenuGet { id: 3 },
                Msg::PluginsGet { id: 4 },
                ipc::menu_action(
                    "view_raw",
                    "view_raw",
                    &ipc::Click {
                        menu: "message".into(),
                        channel_id: Some(11),
                        message_id: Some(50),
                        ..ipc::Click::default()
                    },
                ),
            ]),
            &s,
        );
        assert_eq!(end, "closed");
        assert_eq!(
            replies,
            [
                Msg::MenuItems {
                    id: 3,
                    items: fake.menu_items()
                },
                Msg::PluginsList {
                    id: 4,
                    plugins: fake.plugins(),
                    more: false
                }
            ]
        );
        assert_eq!(*fake.0.lock().unwrap(), ["view_raw/view_raw message 11 50"]);
    }

    #[test]
    fn hello_and_status_make_one_log_line() {
        let s = ConfigSettings::new(temp("log"));
        let (end, logged, _) = run(
            script(&[
                hello(),
                Msg::Status {
                    ui: false,
                    reason: Some("no signatures".into()),
                },
            ]),
            &s,
        );
        assert_eq!(end, "closed");
        assert_eq!(logged.len(), 1);
        assert!(
            logged[0].starts_with(
                "loader connected: build 1.0.1355, hash ab12, UI layer off (no signatures)"
            ),
            "{logged:?}"
        );
    }

    #[test]
    fn a_hello_without_status_is_still_logged_once_at_the_end() {
        let s = ConfigSettings::new(temp("nostatus"));
        let (_, logged, _) = run(script(&[hello()]), &s);
        assert_eq!(logged.len(), 1);
        assert!(logged[0].contains("UI layer status not reported"));
        // Nothing but status: nothing to say.
        let (_, logged, _) = run(
            script(&[Msg::Status {
                ui: true,
                reason: None,
            }]),
            &s,
        );
        assert!(logged.is_empty());
    }

    #[test]
    fn settings_are_answered_from_config_toml_and_only_in_the_loader_section() {
        let path = temp("settings");
        std::fs::write(&path, "language = \"ru\"\n[loader]\nui = false\n").unwrap();
        let s = ConfigSettings::new(path.clone());
        let (_, _, replies) = run(
            script(&[
                Msg::SettingsGet {
                    id: 1,
                    key: "ui".into(),
                },
                Msg::SettingsGet {
                    id: 2,
                    key: "missing".into(),
                },
                Msg::SettingsSet {
                    id: 3,
                    key: "theme".into(),
                    value: json!("dark"),
                },
                Msg::SettingsGet {
                    id: 4,
                    key: "theme".into(),
                },
                Msg::SettingsGet {
                    id: 5,
                    key: "plugins.no_track".into(),
                },
                Msg::SettingsSet {
                    id: 6,
                    key: "x".into(),
                    value: json!({"a": 1}),
                },
                Msg::SettingsSet {
                    id: 7,
                    key: "x".into(),
                    value: json!(null),
                },
            ]),
            &s,
        );
        let val = |m: &Msg| match m {
            Msg::SettingsValue {
                id, value, error, ..
            } => (*id, value.clone(), error.is_some()),
            _ => panic!("not a reply: {m:?}"),
        };
        assert_eq!(val(&replies[0]), (1, Some(json!(false)), false));
        assert_eq!(val(&replies[1]), (2, None, false));
        assert_eq!(val(&replies[2]), (3, Some(json!("dark")), false));
        assert_eq!(val(&replies[3]), (4, Some(json!("dark")), false));
        assert_eq!(val(&replies[4]), (5, None, true), "a dotted key is refused");
        assert_eq!(val(&replies[5]), (6, None, true), "objects are refused");
        assert_eq!(val(&replies[6]), (7, None, true), "null is refused");
        // The write kept everything else in the file.
        let cfg = Config::load(&path).unwrap();
        assert_eq!(cfg.language.as_deref(), Some("ru"));
        assert!(cfg.is_enabled("no_track"));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("[loader]") && text.contains("theme = \"dark\""),
            "{text}"
        );
    }

    #[test]
    fn garbage_oversize_and_wrong_version_drop_the_connection() {
        let s = ConfigSettings::new(temp("garbage"));
        let (end, logged, _) = run(b"not json\n".to_vec(), &s);
        assert!(end.starts_with("dropped:"), "{end}");
        assert!(logged.is_empty());
        let mut big = vec![b'x'; ipc::MAX_LINE * 2];
        big.push(b'\n');
        let (end, ..) = run(big, &s);
        assert!(end.contains("longer than"), "{end}");
        let (end, ..) = run(br#"{"v":9,"type":"status","ui":true}"#.to_vec(), &s);
        assert!(end.contains("protocol version 9"), "{end}");
        // Messages after the garbage are never read.
        let mut input = b"junk\n".to_vec();
        input.extend(script(&[hello()]));
        let (_, logged, _) = run(input, &s);
        assert!(logged.is_empty());
        // A reply sent to the proxy is a protocol error.
        let (end, ..) = run(
            script(&[Msg::SettingsValue {
                id: 1,
                key: "k".into(),
                value: None,
                error: None,
            }]),
            &s,
        );
        assert!(end.starts_with("dropped:"));
    }
}
