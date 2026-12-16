//! What stands behind PhoeCord's settings page on the running Phoenix (task 2.3.3): where its
//! rows come from, what a click does, and installing a package.
//!
//! * **In-process launch:** the loader's own engine ([`engine_page`], [`engine_commit`],
//!   [`packages::engine_install`]).
//! * **Proxy transport:** the plugins come over the loader IPC (`plugins.get`, asked on a thread
//!   of its own, never the client's), a click is written to `config.toml` ([`file_commit`]) and an
//!   install only commits to the store; the proxy picks both up live.
//! * **PhoeCord's pages (2.3.24):** [`Host::section`] lays out the page the sidebar opened
//!   ([`crate::ui::section`], rebuilt at most once in [`FRESH`]); [`Host::section_press`] runs
//!   what a click on it asks for. [`Host::items`] and [`Host::click`] are the switches of the
//!   account panel and the toolbox.
//! * **Windows' dialogs** (a package, a theme, a backup; [`crate::ui::file_dialog`]) and the
//!   slow work after them run on a thread of PhoeCord's, one at a time, never the client's UI
//!   thread. **Install** asks with everything the package wants ([`packages::confirm`]) before
//!   committing. `comdlg32` and `user32` are loaded only then: the loader sideloads as a system
//!   DLL and must not add imports.
//!
//! The pages are rebuilt after every click and every thread. **Not run on Phoenix** (2.5.1).
//!
//! [`engine_page`]: crate::ui::settings::engine_page
//! [`engine_commit`]: crate::ui::settings::engine_commit
//! [`file_commit`]: crate::ui::settings::file_commit

use super::settings_sidebar::PhoeCordPage;
use crate::hooks::guard::LogFn;
use crate::hooks::section_draw::{Presses, SWITCH_KEYS};
use crate::hooks::settings_sidebar::Labels;
use crate::ipc::{Msg, PluginInfo};
use crate::ui::chat_buttons;
use crate::ui::plugin_marks::{self, Marks};
use crate::ui::plugin_pages;
use crate::ui::section::{self, Effect, FieldId, Node, Pending, SectionPage, State};
use crate::ui::settings::{self, EditError, Page};
use crate::ui::settings_view::{self, Action, Actions, Item};
use crate::ui::system::Desktop;
use crate::ui::{backup, file_dialog, packages, phoecord_page, plugins_page, themes, themes_page};
use phoecord_core::Manifest;
use phoecord_i18n::Localizer;
use phoecord_transport::Engine;
use phoecord_transport::config::{Config, Paths};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How long a built page is drawn before it is built again.
pub const FRESH: Duration = Duration::from_secs(1);
/// How often the proxy is asked for its plugins while the page is open.
const ASK: Duration = Duration::from_secs(5);

/// Who runs the plugins.
pub enum Plugins {
    Engine(Arc<Engine>),
    /// The proxy, by the name of its loader pipe.
    Proxy(String),
}

#[derive(Default)]
struct Cache {
    items: Option<(Instant, Arc<Vec<Item>>)>,
    labels: Option<(Instant, Labels)>,
    /// The page of PhoeCord's section last laid out.
    section: Option<(Instant, SectionPage, Arc<Vec<Node>>)>,
    /// The proxy's last answer.
    infos: Option<Arc<Vec<PluginInfo>>>,
    asked: Option<Instant>,
}

/// The settings page's host. One for the process.
pub struct Host {
    plugins: Plugins,
    paths: Paths,
    log: LogFn,
    cache: Mutex<Cache>,
    actions: Mutex<Actions>,
    /// The plugins' favourites and what was seen, read from their file once; the second part
    /// is what this run found new.
    marks: Mutex<Option<(Marks, BTreeSet<String>)>>,
    /// What PhoeCord's pages remember between draws.
    state: Mutex<State>,
    presses: Mutex<Presses>,
    /// A thread with a dialog or slow work is running.
    busy: AtomicBool,
    /// Threads whose answer the page waits for: the proxy's plugin list and background work.
    working: AtomicUsize,
    /// Whether the title bar's toolbox is open (2.3.23).
    toolbox: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Host {
    pub fn new(plugins: Plugins, paths: Paths, log: LogFn) -> Arc<Host> {
        Arc::new(Host {
            plugins,
            paths,
            log,
            cache: Mutex::default(),
            actions: Mutex::default(),
            marks: Mutex::default(),
            state: Mutex::default(),
            presses: Mutex::default(),
            busy: AtomicBool::new(false),
            working: AtomicUsize::new(0),
            toolbox: AtomicBool::new(false),
        })
    }

    /// The numbers the switches report.
    pub fn actions(&self) -> MutexGuard<'_, Actions> {
        lock(&self.actions)
    }

    /// Where the picker looks for themes (`*.toml`).
    fn themes_dir(&self) -> PathBuf {
        themes_page::folder(&self.paths)
    }

    /// The file the theme hook loads and `watch_theme` polls: `theme.toml` next to `config.toml`,
    /// through the same helper, so the picker and the hook cannot drift apart.
    fn theme_file(&self) -> PathBuf {
        themes_page::active_file(&self.paths)
    }

    /// The config as the plugins have it now.
    fn config(&self) -> Config {
        match &self.plugins {
            Plugins::Engine(engine) => (*engine.cfg()).clone(),
            Plugins::Proxy(_) => Config::load(&self.paths.config).unwrap_or_default(),
        }
    }

    fn strings(&self) -> Localizer {
        Localizer::new(&settings::language(&self.config()))
    }

    /// The names of PhoeCord's section in the settings sidebar (2.3.24), in the language set
    /// now; `None` when a string cannot be kept. They are asked for on every draw, so they are
    /// built as seldom as the page.
    pub fn sidebar_labels(&self) -> Option<Labels> {
        if let Some((at, labels)) = lock(&self.cache).labels
            && at.elapsed() < FRESH
        {
            return Some(labels);
        }
        let tr = self.strings();
        let labels = Labels::new(&|key| tr.t(key))?;
        lock(&self.cache).labels = Some((Instant::now(), labels));
        Some(labels)
    }

    /// What the account panel's and the toolbox's switches are taken from.
    pub fn items(self: &Arc<Host>) -> Arc<Vec<Item>> {
        self.ask_the_proxy();
        let mut cache = lock(&self.cache);
        if let Some((at, items)) = &cache.items
            && at.elapsed() < FRESH
        {
            return items.clone();
        }
        let config = self.config();
        let lang = settings::language(&config);
        let page = match &self.plugins {
            Plugins::Engine(engine) => {
                settings::engine_page(engine, &self.paths.data.join("plugins"), "")
            }
            Plugins::Proxy(_) => {
                let infos = cache.infos.clone();
                let answered = infos.is_some();
                let mut page: Page =
                    settings::ipc_page(infos.as_deref().map_or(&[], |i| i), &config, &lang, "");
                if !answered {
                    // Nothing to say yet: "no plugin matches" would be wrong.
                    page.empty = None;
                }
                page
            }
        };
        let tr = Localizer::new(&lang);
        let themes = themes::page(&self.themes_dir(), &self.theme_file());
        let items = Arc::new(settings_view::items(&page, &themes, &|key| tr.t(key)));
        cache.items = Some((Instant::now(), items.clone()));
        items
    }

    /// On the proxy transport, asks for the plugins on a thread of its own when due.
    fn ask_the_proxy(self: &Arc<Host>) {
        let Plugins::Proxy(pipe) = &self.plugins else {
            return;
        };
        {
            let mut cache = lock(&self.cache);
            if cache.asked.is_some_and(|at| at.elapsed() < ASK) {
                return;
            }
            cache.asked = Some(Instant::now());
        }
        let (host, pipe) = (self.clone(), pipe.clone());
        self.working.fetch_add(1, Ordering::AcqRel);
        std::thread::spawn(move || {
            let last = |m: &Msg| !matches!(m, Msg::PluginsList { more: true, .. });
            match crate::pipe::request_until(&pipe, &Msg::PluginsGet { id: 1 }, last) {
                Ok(lines) => {
                    let infos = lines
                        .into_iter()
                        .filter_map(|m| match m {
                            Msg::PluginsList { plugins, .. } => Some(plugins),
                            _ => None,
                        })
                        .flatten()
                        .collect();
                    let mut cache = lock(&host.cache);
                    cache.infos = Some(Arc::new(infos));
                    cache.items = None;
                    cache.section = None;
                }
                Err(e) => (host.log)(&format!(
                    "settings page: no plugin list from the proxy ({e})"
                )),
            }
            host.working.fetch_sub(1, Ordering::AcqRel);
        });
    }

    /// Whether the page drawn last may be out of date: an answer is still to come, or one came
    /// since. The client does not render the view again by itself, so the draw asks for the next
    /// frame while this holds.
    pub fn stale(&self) -> bool {
        // In this order: a thread drops the page before it counts itself out.
        self.working.load(Ordering::Acquire) != 0
            || plugin_pages::loading()
            || lock(&self.cache).section.is_none()
    }

    /// The next [`Host::items`] and [`Host::section`] build their pages again, and the proxy is
    /// asked again.
    fn forget(&self) {
        let mut cache = lock(&self.cache);
        cache.items = None;
        cache.section = None;
        cache.asked = None;
    }

    /// The keys PhoeCord's pages report their clicks with.
    pub fn presses(&self) -> MutexGuard<'_, Presses> {
        lock(&self.presses)
    }

    /// The page `which` of PhoeCord's section as it is now.
    pub fn section(self: &Arc<Host>, which: SectionPage) -> Arc<Vec<Node>> {
        self.ask_the_proxy();
        // A plugin's window arrives from its own thread: its page is never taken from the cache.
        let window = matches!(
            which,
            SectionPage::Experiments
                | SectionPage::Sessions
                | SectionPage::Implicit
                | SectionPage::Quests
        );
        if !window
            && let Some((at, page, nodes)) = &lock(&self.cache).section
            && *page == which
            && at.elapsed() < FRESH
        {
            return nodes.clone();
        }
        let infos = lock(&self.cache).infos.clone();
        let nodes = Arc::new(self.lay_out(which));
        let mut cache = lock(&self.cache);
        // A list that arrived meanwhile is not in these nodes: they are not kept.
        if cache.infos.as_ref().map(Arc::as_ptr) == infos.as_ref().map(Arc::as_ptr) {
            cache.section = Some((Instant::now(), which, nodes.clone()));
        }
        drop(cache);
        nodes
    }

    /// The marks, with the visit counted the first time the plugins are known.
    fn marks(&self) -> (Marks, BTreeSet<String>) {
        let mut marks = lock(&self.marks);
        if let Some(marks) = marks.as_ref() {
            return marks.clone();
        }
        let ids: Vec<String> =
            self.with_source(|src| src.manifests.iter().map(|m| m.id.clone()).collect());
        let path = plugin_marks::path(&self.paths.data);
        let mut read = Marks::load(&path);
        if ids.is_empty() {
            // The proxy has not answered: counted when it has.
            return (read, BTreeSet::new());
        }
        let new = read.visit(ids.iter().map(String::as_str));
        if let Err(e) = read.save(&path) {
            (self.log)(&format!(
                "settings page: {} not written ({e})",
                path.display()
            ));
        }
        marks.insert((read, new)).clone()
    }

    fn lay_out(&self, which: SectionPage) -> Vec<Node> {
        let marks = (which == SectionPage::Plugins).then(|| self.marks());
        let config = self.config();
        let lang = settings::language(&config);
        let tr = Localizer::new(&lang);
        let ui = packages::localized(&tr);
        let infos = lock(&self.cache).infos.clone();
        let mut state = lock(&self.state);
        state.enter(which);
        if let Some((marks, new)) = marks {
            state.view.favorites = marks.favorites;
            state.view.new = new;
            state.buttons = chat_buttons::offered()
                .into_iter()
                .map(|b| {
                    let shown = !marks.hidden_buttons.contains(&b.id);
                    (b, shown)
                })
                .collect();
        }
        match which {
            SectionPage::PhoeCord => section::phoecord(&state, &config, &ui),
            SectionPage::Plugins => match &self.plugins {
                Plugins::Engine(engine) => {
                    settings::with_engine_source(engine, &self.paths.data.join("plugins"), |src| {
                        section::plugins(&state, src, true, &ui)
                    })
                }
                Plugins::Proxy(_) => settings::with_ipc_source(
                    infos.as_deref().map_or(&[], |i| i),
                    &config,
                    &lang,
                    |src| section::plugins(&state, src, infos.is_some(), &ui),
                ),
            },
            SectionPage::Themes => {
                let model = themes_page::page(
                    &self.paths,
                    &|key| tr.t(key),
                    crate::ui::theme_hint::conflict(),
                );
                section::themes(&state, model, &ui)
            }
            SectionPage::Backup => section::backup(&state, &ui),
            SectionPage::Experiments => window_page(&state, PhoeCordPage::Experiments, &ui),
            SectionPage::Sessions => window_page(&state, PhoeCordPage::Sessions, &ui),
            SectionPage::Implicit => window_page(&state, PhoeCordPage::Implicit, &ui),
            SectionPage::Quests => window_page(&state, PhoeCordPage::Quests, &ui),
        }
    }

    /// The pages the sidebar lists: PhoeCord's own, and a plugin's while it is on.
    pub fn sidebar_pages(&self) -> Vec<PhoeCordPage> {
        let config = self.config();
        PhoeCordPage::ALL
            .into_iter()
            .filter(|page| page.plugin().is_none_or(|id| config.is_enabled(id)))
            .collect()
    }

    /// The element of a page with the key `key` was clicked; a switch now shows `on`. Called on
    /// the client's UI thread.
    pub fn section_press(self: &Arc<Host>, key: usize, on: bool) {
        let Some(press) = self.presses().clicked(key) else {
            return;
        };
        let effect = lock(&self.state).press(&press, on);
        if let Some(effect) = effect {
            self.run(effect);
        }
        lock(&self.cache).section = None;
        lock(&self.cache).items = None;
    }

    /// Whether a modal is open on the page: a plugin's or a confirm step.
    pub fn modal_open(&self) -> bool {
        lock(&self.state).modal_open()
    }

    /// Closes the page's modal (Escape, or the page gone from the screen while one was open);
    /// whether one was.
    pub fn close_modal(&self) -> bool {
        let closed = lock(&self.state).escape();
        if closed {
            lock(&self.cache).section = None;
        }
        closed
    }

    /// Text was typed into the field `id` of a page. Called on the client's UI thread, after the
    /// page was drawn.
    pub fn section_typed(self: &Arc<Host>, id: &FieldId, text: &str) {
        let effect = lock(&self.state).typed(id, text);
        if let Some(effect) = effect {
            self.run(effect);
        }
        lock(&self.cache).section = None;
        lock(&self.cache).items = None;
    }

    fn run(self: &Arc<Host>, effect: Effect) {
        match effect {
            Effect::Window {
                plugin,
                action,
                fields,
            } => {
                if plugin_pages::press(&plugin, &action, fields) {
                    // SAFETY: a click runs on the client's UI thread, outside a draw.
                    unsafe { crate::hooks::modal::watch_page(0) };
                }
            }
            Effect::Quick(action) => {
                if let Err(e) = phoecord_page::run(action, &self.paths, &Desktop) {
                    let tr = self.strings();
                    self.tell(true, vec![e.text(&|key| tr.t(key))]);
                }
            }
            Effect::Link(url) => {
                use crate::ui::system::System as _;
                if let Err(e) = Desktop.open(std::ffi::OsStr::new(&url)) {
                    let tr = self.strings();
                    self.tell(true, vec![format!("{} ({e})", tr.t("phoenix-pc-err-open"))]);
                }
            }
            Effect::Own(edit) => {
                let saved = match &self.plugins {
                    Plugins::Engine(engine) => phoecord_page::engine_commit(engine, &edit),
                    Plugins::Proxy(_) => {
                        phoecord_page::file_commit(&self.paths.config, &edit).map(drop)
                    }
                };
                if let Err(e) = saved {
                    let tr = self.strings();
                    self.tell(true, vec![e.text(&|key| tr.t(key))]);
                }
            }
            Effect::Plugin(edit) => self.save(Ok(Some(edit))),
            Effect::Choose { plugin, key, index } => {
                let edit = self.with_source(|src| section::choose(src, &plugin, &key, index));
                self.save(edit);
            }
            Effect::Typed { plugin, key, text } => {
                let edit =
                    self.with_source(|src| section::typed_setting(src, &plugin, &key, &text));
                self.save(edit);
            }
            Effect::Install => self.background(|host| host.install()),
            Effect::Favorite(id) => {
                self.marks();
                let path = plugin_marks::path(&self.paths.data);
                let mut marks = lock(&self.marks);
                let Some((marks, _)) = marks.as_mut() else {
                    return;
                };
                marks.toggle(&id);
                if let Err(e) = marks.save(&path) {
                    (self.log)(&format!("settings page: favourite not kept ({e})"));
                }
            }
            Effect::ShowButton { id, shown } => {
                self.marks();
                let path = plugin_marks::path(&self.paths.data);
                let mut marks = lock(&self.marks);
                let Some((marks, _)) = marks.as_mut() else {
                    return;
                };
                if shown {
                    marks.hidden_buttons.remove(&id);
                } else {
                    marks.hidden_buttons.insert(id);
                }
                chat_buttons::hide(marks.hidden_buttons.clone());
                if let Err(e) = marks.save(&path) {
                    (self.log)(&format!("settings page: hidden button not kept ({e})"));
                }
            }
            Effect::Remove { id, name } => self.background(move |host| host.remove(&id, &name)),
            Effect::SelectTheme(id) => {
                match themes::select(&self.themes_dir(), &id, &self.theme_file()) {
                    // Before the frame this click draws, not at the watcher's next poll.
                    Ok(()) => crate::theme::RELOAD.now(),
                    Err(e) => self.tell(true, vec![e.to_string()]),
                }
            }
            Effect::ThemeAction(action) => self.theme_action(action),
            Effect::Export => self.background(|host| host.export()),
            Effect::PickBackup => self.background(|host| host.pick_backup()),
            Effect::Restore(plan) => self.restore(&plan),
        }
    }

    /// Says on the page how something went.
    fn tell(&self, failed: bool, lines: Vec<String>) {
        if failed {
            (self.log)(&format!("settings page: {}", lines.join(" ")));
        }
        lock(&self.state).tell(failed, lines);
    }

    /// `f` of the plugins as the Plugins page has them.
    fn with_source<R>(&self, f: impl FnOnce(&settings::Source<'_>) -> R) -> R {
        match &self.plugins {
            Plugins::Engine(engine) => {
                settings::with_engine_source(engine, &self.paths.data.join("plugins"), f)
            }
            Plugins::Proxy(_) => {
                let config = self.config();
                let lang = settings::language(&config);
                let infos = lock(&self.cache).infos.clone().unwrap_or_default();
                settings::with_ipc_source(&infos, &config, &lang, f)
            }
        }
    }

    /// Writes a plugin's edit, if there is one.
    fn save(&self, edit: Result<Option<settings::Edit>, EditError>) {
        let saved = edit.and_then(|edit| {
            let Some(edit) = edit else {
                return Ok(());
            };
            self.commit(&edit)
        });
        if let Err(e) = saved {
            let tr = self.strings();
            let text = e.text(&|key| tr.t(key));
            let title = tr.t("phoenix-settings-save-failed");
            self.tell(true, vec![title, text]);
        }
    }

    fn commit(&self, edit: &settings::Edit) -> Result<(), EditError> {
        match &self.plugins {
            Plugins::Engine(engine) => settings::engine_commit(engine, edit),
            Plugins::Proxy(_) => {
                let infos = lock(&self.cache).infos.clone().unwrap_or_default();
                settings::file_commit(&self.paths.config, &infos, edit).map(drop)
            }
        }
    }

    /// Runs `work` on a thread of PhoeCord's, unless one is running; the pages are built again
    /// after it.
    fn background(self: &Arc<Host>, work: impl FnOnce(&Host) + Send + 'static) {
        if self.busy.swap(true, Ordering::AcqRel) {
            return;
        }
        let host = self.clone();
        self.working.fetch_add(1, Ordering::AcqRel);
        std::thread::spawn(move || {
            work(&host);
            host.busy.store(false, Ordering::Release);
            host.forget();
            host.working.fetch_sub(1, Ordering::AcqRel);
        });
    }

    fn remove(&self, id: &str, name: &str) {
        let tr = self.strings();
        let ui = packages::localized(&tr);
        let store = packages::store(&self.paths.data, &self.paths.config);
        let confirmed = packages::remove_confirm(id, name, &ui);
        let engine = match &self.plugins {
            Plugins::Engine(engine) => Some(engine.as_ref()),
            Plugins::Proxy(_) => None,
        };
        match plugins_page::remove(engine, &store, confirmed) {
            Ok(id) => {
                (self.log)(&format!("settings page: package {id} removed"));
                self.tell(
                    false,
                    vec![ui("phoenix-section-removed", &[("name", name)])],
                );
            }
            Err(e) => self.tell(true, vec![packages::error_text(&e, &ui)]),
        }
    }

    fn theme_action(self: &Arc<Host>, action: themes_page::Action) {
        let tr = self.strings();
        let ui = packages::localized(&tr);
        match action {
            themes_page::Action::OpenFolder => {
                if let Err(why) = themes_page::open_folder(&self.paths, &Desktop) {
                    self.tell(true, vec![tr.t("phoenix-pc-err-open"), why]);
                }
            }
            themes_page::Action::LoadMissing => match themes::load_missing(&self.themes_dir()) {
                Ok(added) if added.is_empty() => {
                    self.tell(false, vec![tr.t("phoenix-section-themes-complete")]);
                }
                Ok(added) => {
                    let names = added.join(", ");
                    let line = ui("phoenix-section-themes-added", &[("names", &names)]);
                    self.tell(false, vec![line]);
                }
                Err(e) => self.tell(true, vec![e.to_string()]),
            },
            themes_page::Action::ImportCss => self.background(|host| host.import_theme()),
        }
    }

    fn import_theme(&self) {
        let tr = self.strings();
        let ui = packages::localized(&tr);
        let title = tr.t("phoenix-themes-import-pick");
        let Some(path) = file_dialog::open(&title, ("CSS", "*.css")) else {
            return;
        };
        match themes_page::import_file(&self.paths, &path) {
            Ok(done) => {
                let mut lines = vec![ui("phoenix-section-theme-imported", &[("id", &done.id)])];
                let skipped = done.unsupported.len() + done.bad.len();
                if skipped > 0 {
                    let count = skipped.to_string();
                    lines.push(ui("phoenix-section-theme-skipped", &[("count", &count)]));
                }
                self.tell(false, lines);
            }
            Err(e) => self.tell(true, vec![e.text(&|key| tr.t(key))]),
        }
    }

    /// The plugins' manifests, for a backup; none while the proxy has not answered.
    fn manifests(&self) -> Vec<Manifest> {
        match &self.plugins {
            Plugins::Engine(engine) => engine.chain.manifests(),
            Plugins::Proxy(_) => {
                let infos = lock(&self.cache).infos.clone().unwrap_or_default();
                settings::from_ipc(&infos).manifests
            }
        }
    }

    fn export(&self) {
        let tr = self.strings();
        let ui = packages::localized(&tr);
        let title = tr.t("phoenix-backup-export-pick");
        let kind = ("PhoeCord backup", "*.toml");
        let Some(path) = file_dialog::save(&title, kind, backup::FILE_NAME, "toml") else {
            return;
        };
        let written =
            backup::export_file(&path, &self.config(), &self.manifests(), &self.theme_file());
        match written {
            Ok(done) => {
                let mut lines = vec![tr.t("phoenix-backup-exported")];
                if done.theme_left_out {
                    lines.push(tr.t("phoenix-backup-theme-left-out"));
                }
                self.tell(false, lines);
            }
            Err(e) => self.tell(true, vec![e.text(&ui)]),
        }
    }

    /// Reads and checks a backup; the page then shows what it would overwrite.
    fn pick_backup(&self) {
        let tr = self.strings();
        let title = tr.t("phoenix-backup-import-pick");
        let Some(path) = file_dialog::open(&title, ("PhoeCord backup", "*.toml")) else {
            return;
        };
        let plan = backup::plan_file(&path, &self.config(), &self.manifests(), &self.theme_file());
        match plan {
            Ok(plan) => {
                let mut state = lock(&self.state);
                // Only while the user still looks at the page that asked.
                if state.page() == Some(SectionPage::Backup) {
                    state.pending = Some(Pending::Restore(Box::new(plan)));
                }
            }
            Err(e) => self.tell(true, vec![e.text(&packages::localized(&tr))]),
        }
    }

    fn restore(&self, plan: &backup::Plan) {
        let restored = match &self.plugins {
            Plugins::Engine(engine) => backup::engine_restore(engine, &self.paths, plan),
            Plugins::Proxy(_) => backup::file_restore(&self.paths, plan),
        };
        // In the language the restore may just have set.
        let tr = self.strings();
        match restored {
            Ok(()) => {
                // A restored theme shows at once too; an unchanged file is left alone.
                crate::theme::RELOAD.now();
                let mut lines = vec![tr.t("phoenix-backup-restored")];
                if plan.needs_restart {
                    lines.push(tr.t("phoenix-backup-needs-restart"));
                }
                self.tell(false, lines);
            }
            Err(e) => self.tell(true, vec![e.text(&packages::localized(&tr))]),
        }
    }

    /// The switch with `key` was clicked and now shows `on`. Called on the client's UI thread.
    pub fn click(self: &Arc<Host>, key: usize, on: bool) {
        // A switch row of PhoeCord's pages shares the client's switch handler.
        if key >= SWITCH_KEYS {
            self.section_press(key - SWITCH_KEYS, on);
            return;
        }
        let Some(action) = self.actions().get(key).cloned() else {
            return;
        };
        if action == Action::Toolbox {
            self.toolbox.store(on, Ordering::Release);
            return;
        }
        if action == Action::Install {
            if on {
                self.background(|host| host.install());
            }
            return;
        }
        if let Action::Theme { id } = &action {
            // Turning the active theme off leaves it active: the page is drawn again as it is.
            if on {
                match themes::select(&self.themes_dir(), id, &self.theme_file()) {
                    // Before the frame this click draws, not at the watcher's next poll.
                    Ok(()) => crate::theme::RELOAD.now(),
                    Err(e) => self.report_theme_failure(&e),
                }
            }
            lock(&self.cache).items = None;
            return;
        }
        let Some(edit) = settings_view::edit(&action, on) else {
            return;
        };
        if let Err(e) = self.commit(&edit) {
            self.report_refusal(&e);
        }
        lock(&self.cache).items = None;
    }

    fn report_refusal(&self, e: &EditError) {
        let tr = self.strings();
        let title = tr.t("phoenix-settings-save-failed");
        let body = e.text(&|key| tr.t(key));
        (self.log)(&format!("settings page: {title} ({body})"));
        std::thread::spawn(move || dialogs::tell(&title, &body));
    }

    fn report_theme_failure(&self, e: &themes::ThemeError) {
        let tr = self.strings();
        let title = tr.t("phoenix-settings-theme-failed");
        let body = e.to_string();
        (self.log)(&format!("settings page: {title} ({body})"));
        std::thread::spawn(move || dialogs::tell(&title, &body));
    }

    /// The whole install, on PhoeCord's own thread.
    fn install(&self) {
        let tr = self.strings();
        let title = tr.t("phoenix-settings-install-pick");
        let kind = ("PhoeCord package", "*.zip;plugin.toml;plugin.wasm");
        let Some(path) = file_dialog::open(&title, kind) else {
            return;
        };
        let ui = packages::localized(&tr);
        let store = packages::store(&self.paths.data, &self.paths.config);
        let failed = |e: &phoecord_catalog::store::Error| {
            let why = packages::error_text(e, &ui);
            (self.log)(&format!("settings page: package not installed ({why})"));
            dialogs::tell(&tr.t("phoenix-settings-install-failed"), &why);
        };
        let candidate = match packages::stage(&store, &path) {
            Ok(c) => c,
            Err(e) => return failed(&e),
        };
        let confirm = packages::confirm(&candidate, &ui);
        if !dialogs::ask(&confirm.title, &settings_view::dialog_body(&confirm)) {
            return store.discard(&candidate);
        }
        let installed = match &self.plugins {
            Plugins::Engine(engine) => packages::engine_install(engine, &store, &candidate),
            Plugins::Proxy(_) => store.commit(&candidate),
        };
        match installed {
            Ok(id) => {
                (self.log)(&format!("settings page: package {id} installed"));
                let name = candidate.manifest.manifest.name.clone();
                let done = ui("phoenix-settings-install-done", &[("name", &name)]);
                dialogs::tell(&confirm.title, &done);
            }
            Err(e) => failed(&e),
        }
    }
}

impl crate::hooks::account::Source for Arc<Host> {
    fn items(&self) -> Arc<Vec<Item>> {
        Host::items(self)
    }

    fn actions(&self) -> MutexGuard<'_, Actions> {
        Host::actions(self)
    }
}

impl crate::hooks::toolbox::ToolboxSource for Arc<Host> {
    fn toolbox_open(&self) -> bool {
        self.toolbox.load(Ordering::Acquire)
    }

    fn set_toolbox_open(&self, open: bool) {
        self.toolbox.store(open, Ordering::Release);
    }
}

impl crate::hooks::gif_provider::ProviderSource for Arc<Host> {
    fn provider(&self) -> Option<&'static str> {
        self.ask_the_proxy();
        let config = self.config();
        if !config.is_enabled(GIF_PROVIDER) {
            return None;
        }
        let setting = config
            .plugins
            .get(GIF_PROVIDER)
            .and_then(|t| t.get("provider"))
            .and_then(|v| v.as_str());
        Some(crate::hooks::gif_provider::shown(setting))
    }

    fn pick(&self, value: &str) {
        self.save(Ok(Some(settings::Edit::Set {
            plugin: GIF_PROVIDER.to_owned(),
            key: "provider".to_owned(),
            value: phoecord_core::Val::Str(value.to_owned()),
        })));
        lock(&self.cache).section = None;
        lock(&self.cache).items = None;
    }
}

const GIF_PROVIDER: &str = "gif_provider_switcher";

/// Linux's message boxes: the desktop's, through `zenity` or `kdialog` (3.4.4).
#[cfg(not(windows))]
mod dialogs {
    pub use crate::ui::file_dialog::{ask, tell};
}

/// Windows' message boxes. `user32` comes from `System32` and is loaded at the first use.
#[cfg(windows)]
mod dialogs {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO,
        MESSAGEBOX_STYLE,
    };

    type MessageBoxFn = unsafe extern "system" fn(HWND, *const u16, *const u16, u32) -> i32;
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    /// The address of `name` in the system's `library`.
    fn function(library: &str, name: &'static str) -> Option<unsafe extern "system" fn() -> isize> {
        debug_assert!(name.ends_with('\0'));
        let library = wide(library);
        // SAFETY: both strings are NUL-terminated; the library is taken from `System32` only and
        // stays loaded.
        unsafe {
            let module = LoadLibraryExW(
                library.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            );
            if module.is_null() {
                return None;
            }
            GetProcAddress(module, name.as_ptr())
        }
    }

    fn message_box(title: &str, body: &str, style: MESSAGEBOX_STYLE) -> i32 {
        let Some(address) = function("user32.dll", "MessageBoxW\0") else {
            return 0;
        };
        // SAFETY: `MessageBoxW` has this signature.
        let show: MessageBoxFn = unsafe { std::mem::transmute(address) };
        let (title, body) = (wide(title), wide(body));
        // SAFETY: no owner window; both strings are NUL-terminated and outlive the call.
        unsafe {
            show(
                std::ptr::null_mut(),
                body.as_ptr(),
                title.as_ptr(),
                style | MB_SETFOREGROUND | MB_TOPMOST,
            )
        }
    }

    pub fn tell(title: &str, body: &str) {
        message_box(title, body, MB_OK);
    }

    /// Yes or no, with "No" as the default; `false` when the box cannot be shown.
    pub fn ask(title: &str, body: &str) -> bool {
        message_box(title, body, MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES
    }
}

/// The page `page` that shows its plugin's window.
fn window_page(state: &State, page: PhoeCordPage, ui: crate::ui::packages::Ui<'_>) -> Vec<Node> {
    let Some(plugin) = page.plugin() else {
        return Vec::new();
    };
    section::plugin_window(
        state,
        plugin,
        page.title_key(),
        plugin_pages::window(plugin).as_ref(),
        plugin_pages::gave_up(plugin),
        ui,
    )
}
