//! The macOS loader's entry (P.89): a `__mod_init_func` constructor and the worker thread.
//!
//! dyld runs an inserted library's initializers before the program's own, with the process
//! single-threaded, as `.init_array` on Linux. The constructor ([`init`]) decides whether this is
//! the client ([`super::start`]) and starts the worker; it does not log. The worker reads where
//! dyld put the image, identifies the build from the file, has the structural locators run (or
//! reads their cached result), logs what they found and reports to the proxy over the socket.
//! Then the on-screen hooks whose arm64 entries are written go in: the settings section so far.
//!
//! Every step runs under `catch_unwind`; a failure is a log line and the client goes on as if the
//! loader were not there.

use super::{locate, mach, start};
use crate::{
    choice::Launched,
    ipc::{self, Msg},
    log::Logger,
    pipe, version,
};
use std::time::{Duration, Instant};

/// The constructor, in the library's `__mod_init_func`.
#[used]
#[unsafe(link_section = "__DATA,__mod_init_func")]
static INIT: extern "C" fn() = init;

/// When the constructor ran, for the worker's first line.
static STARTED: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

extern "C" fn init() {
    // A panic must never unwind into dyld.
    let _ = std::panic::catch_unwind(constructor);
}

fn constructor() {
    let exe = std::env::current_exe().ok();
    let args: Vec<String> = std::env::args().collect();
    let start::Start::Run {
        gate_only,
        launched,
    } = start::decide(exe.as_deref().and_then(|p| p.to_str()), &args, |k| {
        std::env::var(k).ok()
    })
    else {
        return;
    };
    let _ = STARTED.set(Instant::now());
    let _ = std::thread::Builder::new()
        .name("phoecord-loader".into())
        .spawn(move || {
            let _ = std::panic::catch_unwind(|| worker(gate_only, launched));
        });
}

/// The writes that must land before the client's `main` (it copies the static slots then):
/// HideNitroClutter's rows. Placed from the cached structural result of this build by the
/// bundle's version (hashing the code takes too long here); without a cache, or with the plugin
/// off, nothing is written. Runs in the constructor, so the process is single-threaded.
fn early(exe: Option<&std::path::Path>) -> Vec<String> {
    use phoecord_transport::config::{Config, Paths};
    let paths = Paths::resolve();
    let Some(config) = paths
        .config
        .is_file()
        .then(|| Config::load(&paths.config).ok())
        .flatten()
    else {
        return Vec::new();
    };
    let wanted = crate::hooks::hide_nitro_clutter::wanted(&config);
    if wanted.is_empty() {
        return Vec::new();
    }
    let Some(version) = exe.and_then(locate::bundle_version) else {
        return vec!["early writes off: the bundle's version is unknown".to_owned()];
    };
    let Some(cache) = crate::log::data_dir_from_env().map(|d| d.join(locate::CACHE_FILE)) else {
        return vec!["early writes off: no data folder".to_owned()];
    };
    let Some(targets) = crate::structural::Cache::load(&cache)
        .get_by_version(&version, phoecord_sigs::SOURCE)
        .cloned()
    else {
        return vec![format!(
            "early writes off: nothing located for build {version} yet (the first start locates; \
             the next one hides the rows)"
        )];
    };
    let Some(header) = main_header() else {
        return vec!["early writes off: the client's image is not in dyld's list".to_owned()];
    };
    let Ok(len) = image_len(header) else {
        return vec!["early writes off: the client's image is not readable".to_owned()];
    };
    crate::hooks::hide_nitro_clutter::install_rows_macos(
        header,
        header..header + len,
        &targets.tweaks,
        &wanted,
    )
}

/// What the worker tells the proxy.
struct Report {
    version: version::ClientVersion,
    detect_ms: u64,
    ui: bool,
    reason: Option<String>,
}

/// The main image's Mach header in memory: where `__TEXT` was loaded. The image whose header says
/// `MH_EXECUTE`: with `DYLD_INSERT_LIBRARIES` set, image 0 is not always the program.
fn main_header() -> Option<usize> {
    const MH_EXECUTE: usize = 2;
    let mem = crate::macos::memory::ProcessMemory;
    // SAFETY: dyld's own bookkeeping, read while it holds the images.
    let count = unsafe { mach::_dyld_image_count() };
    (0..count).find_map(|i| {
        // SAFETY: `i` is below the count dyld gave.
        let header = unsafe { mach::_dyld_get_image_header(i) } as usize;
        let filetype = mem.word(header + 12)? & 0xFFFF_FFFF;
        (header != 0 && filetype == MH_EXECUTE).then_some(header)
    })
}

/// Whether `[phoenix] access_gate` is on (the default when there is no readable config).
fn access_gate_enabled() -> bool {
    use phoecord_transport::config::{Config, Paths};
    let paths = Paths::resolve();
    if !paths.config.is_file() {
        return true;
    }
    Config::load(&paths.config).map_or(true, |c| c.phoenix.access_gate)
}

/// Carries macOS Phoenix's sign-in path past the access screen (P.89). Unlike Windows, where a
/// gated account's read is hooked from `DllMain` before the client starts, macOS Phoenix shows the
/// same screen (found live by P.93, with and without PhoeCord) yet the worker assumed there was
/// none. Both reads are patched here, once the structural scan has their RVAs:
///
/// - `ClientAccessGate`'s read to [`NO_GATE`] (`mov w0, #2; ret`), so the path always sees "no
///   gate";
/// - `client_access::enforced` to [`RETURN_FALSE`] (`mov w0, #0; ret`), so a gated account past
///   the screen still gets its message alerts, which that function drops while it is true.
///
/// Both are whole-function overwrites, not detours: each reads no argument and its result is all
/// its caller sees, so a self-contained constant is a complete stand-in. The sign-in path re-reads
/// the gate on every render, so a patch landing after the first render still flips the screen.
/// `[phoenix] access_gate = false` leaves both as they are.
fn patch_access(log: &Logger, base: usize, targets: &phoecord_sigs::targets::Targets) {
    use phoecord_sigs::locate::{NO_GATE, RETURN_FALSE};
    if !access_gate_enabled() {
        return log.log("access_gate: left as it is ([phoenix] access_gate = false)");
    }
    patch_const(
        log,
        "access_gate",
        "no gate",
        base,
        &targets.access_gate,
        &NO_GATE,
    );
    patch_const(
        log,
        "access_enforced",
        "not enforced",
        base,
        &targets.access_enforced,
        &RETURN_FALSE,
    );
}

/// Overwrites the function at `base + rva` with `bytes` (a self-contained `mov w0, #k; ret`) and
/// reads it back so the log shows the patch landed, not only that the write returned `Ok` — a
/// mismatch (the page not writable after all, the icache stale) is the one silent failure.
fn patch_const(
    log: &Logger,
    name: &str,
    answer: &str,
    base: usize,
    rva: &Result<usize, String>,
    bytes: &[u8],
) {
    let rva = match rva {
        Ok(rva) => *rva,
        Err(e) => return log.log(&format!("{name}: off (not found: {e})")),
    };
    let at = base + rva;
    // SAFETY: `at` is the entry of the function the structural locator found in this image; `bytes`
    // is a self-contained `mov w0, #k; ret` that reads no argument and returns the value the
    // function's callers already expect, so overwriting the entry with it is a complete
    // replacement of the function.
    if let Err(e) = unsafe { crate::macos::detour::write_code(at, bytes) } {
        return log.log(&format!("{name}: off (cannot patch rva {rva:#x}: {e:?})"));
    }
    let mut buf = [0u8; 8];
    let back = &mut buf[..bytes.len().min(8)];
    let verified = crate::macos::memory::ProcessMemory.read(at, back) && back == bytes;
    log.log(&format!(
        "{name}: read patched to \"{answer}\" (rva {rva:#x}{})",
        if verified {
            ""
        } else {
            ", but the entry does not read back as the patch"
        }
    ));
}

/// The 2.4.23 plugins' client patches on macOS arm64 (P.89), the same the Windows and Linux
/// `install_tweaks` apply: for each switch the user turned on in `config.toml` whose locators found
/// their sites on this build, the function's entry is overwritten with a self-contained stand-in
/// (as `patch_access` does the gate), checked against the shipped bytes first and read back after.
///
/// AlwaysAnimate's three getters, NoAnimations' two message-fade call sites (a `bl` that becomes
/// `mov w0, #1`) and ShowAllRoles' read and `csel` are located on arm64 so far; any other
/// switch's patches are `Err` on this build and it is logged off and skipped, so porting a
/// locator later turns its switch on here with no change. Every site of a switch is checked for
/// its shipped bytes before any is written, so a switch whose sites have moved is left whole.
fn patch_tweaks(log: &Logger, base: usize, targets: &phoecord_sigs::targets::Targets) {
    use crate::hooks::tweaks;
    use phoecord_transport::config::{Config, Paths};
    let paths = Paths::resolve();
    if !paths.config.is_file() {
        return;
    }
    let wanted = match Config::load(&paths.config) {
        Ok(cfg) => tweaks::wanted(&cfg),
        Err(e) => {
            return log.log(&format!(
                "tweaks: off ({} not readable: {e:#})",
                paths.config.display()
            ));
        }
    };
    for switch in wanted {
        let patches = match switch.patches(&targets.tweaks) {
            Ok(patches) => patches,
            Err(e) => {
                log.log(&format!(
                    "{}: {} off ({e})",
                    switch.plugin(),
                    switch.label()
                ));
                continue;
            }
        };
        if let Some(e) = patches
            .iter()
            .find_map(|patch| shipped_at(base, patch).err())
        {
            log.log(&format!(
                "{}: {} off ({e})",
                switch.plugin(),
                switch.label()
            ));
            continue;
        }
        let mut sites = Vec::new();
        let mut failed = None;
        // FakeNitro's stream gates are rows of a data table, not instructions: no thread runs
        // them, and the Go Live check reads them long after start, so a row on a cache line's
        // edge (the Mach-O table's rows are not line-aligned as the PE's are) is written anyway.
        let data = switch == crate::hooks::tweaks::Switch::StreamQuality;
        for patch in &patches {
            if let Err(e) = apply_tweak(base, patch, data) {
                failed = Some(e);
                break;
            }
            sites.push(format!("{:#x}", patch.site));
        }
        match failed {
            None => log.log(&format!(
                "{}: {} on (rva {})",
                switch.plugin(),
                switch.label(),
                sites.join(", ")
            )),
            Some(e) => log.log(&format!(
                "{}: {} off ({e})",
                switch.plugin(),
                switch.label()
            )),
        }
    }
}

/// Whether `base + site` still holds the shipped bytes the locator saw.
fn shipped_at(base: usize, patch: &phoecord_sigs::targets::Patch) -> Result<(), String> {
    let len = patch.shipped().len();
    let mut live = [0u8; 8];
    if len > live.len()
        || !crate::macos::memory::ProcessMemory.read(base + patch.site, &mut live[..len])
    {
        return Err(format!("rva {:#x} unreadable", patch.site));
    }
    if &live[..len] != patch.shipped() {
        return Err(format!("rva {:#x} is not the shipped bytes", patch.site));
    }
    Ok(())
}

/// Writes one tweak patch at `base + site` (`data`: a row of a data table, which may cross a cache
/// line), after checking the entry still holds the shipped bytes
/// the locator saw, and reads it back.
fn apply_tweak(
    base: usize,
    patch: &phoecord_sigs::targets::Patch,
    data: bool,
) -> Result<(), String> {
    let at = base + patch.site;
    let (want, len) = (patch.patched(), patch.patched().len());
    // Only a write inside one 64-byte cache line is seen whole by another thread; a patch that
    // crosses one is refused rather than written torn (as the x86/Linux `apply_all` does).
    if !data && at / 64 != (at + len - 1) / 64 {
        return Err(format!("rva {:#x} crosses a cache line", patch.site));
    }
    let mut live = [0u8; 8];
    if !crate::macos::memory::ProcessMemory.read(at, &mut live[..len]) {
        return Err(format!("rva {:#x} unreadable", patch.site));
    }
    if &live[..len] != patch.shipped() {
        return Err(format!("rva {:#x} is not the shipped bytes", patch.site));
    }
    // SAFETY: `at` is the entry of the getter the structural locator found in this image, holding
    // the shipped bytes just checked; `want` is a self-contained `mov w0, #k; ret` of the same
    // length that reads no argument and returns a value the getter's callers already expect, so it
    // is a complete stand-in for the function. At a call site (the message fades) it is a `mov
    // w0, #1` over the `bl`, the answer its caller branches on, with the call's clobbers skipped.
    unsafe { crate::macos::detour::write_code(at, want) }
        .map_err(|e| format!("rva {:#x}: {e:?}", patch.site))?;
    let mut back = [0u8; 8];
    if !crate::macos::memory::ProcessMemory.read(at, &mut back[..len]) || back[..len] != *want {
        return Err(format!(
            "rva {:#x} did not read back as the patch",
            patch.site
        ));
    }
    Ok(())
}

fn worker(gate_only: bool, launched: Option<Launched>) {
    let log = Logger::from_env();
    let exe = std::env::current_exe().unwrap_or_default();
    log.log(&format!(
        "phoecord-loader {} started in {} (macOS, DYLD_INSERT_LIBRARIES; constructor {} ms ago)",
        env!("CARGO_PKG_VERSION"),
        exe.display(),
        STARTED.get().map_or(0, |t| t.elapsed().as_millis())
    ));
    // The constructor cannot do this: its lookups wait on a lock dyld holds while it runs
    // initializers. From the worker the rows land as soon as the image is readable; if the
    // client already copied its static slots, they show at the next start of the list.
    for line in early(Some(&exe)) {
        log.log(&line);
    }
    match &launched {
        Some(l) => log.log(&format!("launched with transport {}", l.mode.name())),
        None => log.log("no transport from phoecord launch: DYLD_INSERT_LIBRARIES was set by hand"),
    }
    if gate_only {
        log.log("gate-only asked, ignored: macOS Phoenix has no access screen; a full start");
    }
    let Some(header) = main_header() else {
        return log.log("cannot find the client's image in dyld's list");
    };
    log.log(&format!("image: {} loaded at {header:#x}", exe.display()));
    let started = Instant::now();
    let data = crate::log::data_dir_from_env();
    let cache = data.as_deref().map(|d| d.join(locate::CACHE_FILE));
    let (v, targets, cached) = match locate::cached_or_located(cache.as_deref(), &exe) {
        Ok(found) => found,
        Err(e) => {
            log.log(&format!("cannot identify the client build: {e}"));
            return;
        }
    };
    let detect_ms = started.elapsed().as_millis() as u64;
    let build = v.file_version.clone().unwrap_or_else(|| "unknown".into());
    log.log(&format!(
        "client build: version {build} code sha256 {} (structural locators {} in {detect_ms} ms, \
         source {})",
        v.text_hash,
        if cached { "read from the cache" } else { "ran" },
        phoecord_sigs::SOURCE
    ));
    if let Some(line) =
        crate::supported::mismatch_line(Some(&build), &crate::supported::Manifest::builtin())
    {
        log.log(&line);
    }
    let s = crate::structural::Structural { targets };
    for line in s.report() {
        log.log(&line);
    }
    let access = s.targets.clone();
    crate::structural::set_current(s);
    patch_access(&log, header, &access);
    patch_tweaks(&log, header, &access);
    let image_len = match image_len(header) {
        Ok(len) => len,
        Err(e) => {
            log.log(&format!(
                "cannot read the client's load commands ({e}); no hook goes in"
            ));
            return report_to_proxy(
                &log,
                &Report {
                    version: v,
                    detect_ms,
                    ui: false,
                    reason: Some("macOS: the client's image is not readable".into()),
                },
            );
        }
    };
    crate::hooks::set_image(header..header + image_len);
    // The element ID recorder waits for `phoecord theme elements record on`.
    crate::hooks::element_ids::start(&log, header, image_len, v.file_version.clone());
    crate::hooks::element_rules::start(&log, header, image_len);
    // SAFETY: the client's code, mapped read-execute by dyld for the life of the process.
    let text = unsafe {
        std::slice::from_raw_parts(
            (header + v.text_rva as usize) as *const u8,
            v.text_len as usize,
        )
    };
    let scan = crate::found::Scan {
        sigs: &[],
        text,
        text_rva: v.text_rva,
        image_len: u32::try_from(image_len).unwrap_or(u32::MAX),
        structural: crate::structural::current(),
        build: &build,
    };
    let ui = install_ui(&log, &scan, header, header + image_len);
    report_to_proxy(
        &log,
        &Report {
            version: v,
            detect_ms,
            ui,
            reason: (!ui).then(|| "macOS: no on-screen hook went in".into()),
        },
    );
}

/// The span of the image whose Mach header is at `header`, from `__TEXT` to the end of its last
/// segment, read from its load commands in memory.
fn image_len(header: usize) -> Result<usize, String> {
    use crate::macos::memory::ProcessMemory;
    const MH_MAGIC_64: usize = 0xFEED_FACF;
    const LC_SEGMENT_64: usize = 0x19;
    let mem = ProcessMemory;
    let word = |at: usize| {
        mem.word(at)
            .ok_or_else(|| format!("{at:#x} is not readable"))
    };
    let word32 = |at: usize| word(at).map(|w| w & 0xFFFF_FFFF);
    let magic = word32(header)?;
    if magic != MH_MAGIC_64 {
        return Err(format!("magic {magic:#x} at {header:#x}"));
    }
    let commands = word32(header + 16)?;
    let mut at = header + 32;
    let (mut text, mut end) = (None, 0usize);
    for _ in 0..commands {
        let (cmd, size) = (word32(at)?, word32(at + 4)?);
        if cmd == LC_SEGMENT_64 {
            let (addr, len) = (word(at + 24)?, word(at + 32)?);
            let file = word(at + 40)?;
            let name = word(at + 8)?;
            // `__TEXT` holds the header: its file offset is 0 and it has a size.
            if text.is_none() && file == 0 && len != 0 && name != 0 && addr != 0 {
                text = Some(addr);
            }
            if addr != 0 {
                end = end.max(addr + len);
            }
        }
        if size < 8 {
            return Err(format!("a load command of {size} bytes"));
        }
        at += size;
    }
    let text = text.ok_or("no __TEXT segment")?;
    end.checked_sub(text)
        .ok_or_else(|| "segments end before __TEXT".to_owned())
}

/// The on-screen hooks of macOS: prepared first, then installed in one window with the other
/// threads held. So far the overlay's view wrap, the theme, the settings section and the context
/// menus (P.89). Whether any went in.
fn install_ui(log: &Logger, scan: &crate::found::Scan<'_>, base: usize, image_end: usize) -> bool {
    let Ok(mut set) = crate::hook::global().lock() else {
        log.log("UI hooks: off (hook set poisoned)");
        return false;
    };
    let before = set.len();
    let views = crate::worker::prepare_macos_views(log, &mut set, scan, base);
    let theme = prepare_theme(log, &mut set, scan, base);
    let settings = if crate::hooks::skip::skipped("settings") {
        None
    } else {
        crate::worker::prepare_macos_settings(log, &mut set, scan, base, image_end)
    };
    let menus = if crate::hooks::skip::skipped("menus") {
        None
    } else {
        crate::worker::prepare_unix_menus(log, &mut set, scan, base)
    };
    if views.is_empty() && settings.is_none() && theme.is_none() && menus.is_none() {
        log.log("UI hooks: none went in; the client runs untouched");
        return false;
    }
    let started = Instant::now();
    match set.install_all() {
        Ok(()) => {
            log.log(&format!(
                "hooks: installed in {} ms with the other threads held",
                started.elapsed().as_millis()
            ));
            if !views.is_empty() {
                log.log(&format!("view wrap: on ({})", views.join(", ")));
            }
            if let Some((line, path, config, theme)) = theme {
                log.log(&line);
                crate::worker::apply_background(&theme, log);
                crate::worker::watch_theme(path, config, theme);
            }
            if let Some(settings) = settings {
                log.log("settings page: hooked (render, title; the sidebar's list call next)");
                crate::worker::start_macos_settings(log, settings);
            }
            if let Some(names) = menus {
                log.log(&format!(
                    "context menu: hooked ({names}); plugin entries show there"
                ));
            }
            true
        }
        Err(e) => {
            let _ = set.roll_back(before);
            log.log(&format!(
                "UI hooks: not installed ({e}); the client runs untouched"
            ));
            false
        }
    }
}

/// The theme hook (the client's `set_global::<ManaTheme>` and the overlay render), as
/// `install_theme` does it on Windows: `theme.toml` next to `config.toml` themes the client from
/// its start, and `watch_theme` applies a pick or an edit live. `None` (logged) when a locator
/// missed or a target refused; the line to log, the theme's path, `config.toml`'s path and the
/// theme when it is prepared.
type PreparedTheme = (
    String,
    std::path::PathBuf,
    std::path::PathBuf,
    crate::theme::Theme,
);

fn prepare_theme(
    log: &Logger,
    set: &mut crate::hook::HookSet,
    scan: &crate::found::Scan<'_>,
    base: usize,
) -> Option<PreparedTheme> {
    use crate::hooks::mana_theme::ID;
    use phoecord_transport::config::Paths;
    if crate::hooks::skip::skipped("theme") {
        return None;
    }
    let targets = &scan.structural?.targets;
    let found = match &targets.mana_theme {
        Ok(found) => found,
        Err(e) => {
            log.log(&format!("{ID}: structural locator missed ({e})"));
            return None;
        }
    };
    let paths = Paths::resolve();
    if let Err(e) = crate::ui::themes::seed(&paths.data.join("themes")) {
        log.log(&format!("{ID}: shipped themes not written ({e})"));
    }
    let path = crate::theme::user_theme_path(&paths.config);
    crate::ui::themes::refresh_logged(&paths.data.join("themes"), &path, &mut |m| {
        log.log(&format!("{ID}: {m}"))
    });
    let mut theme = match crate::theme::Theme::at_start(&path) {
        Ok((theme, problems)) => {
            for p in problems {
                log.log(&format!(
                    "{ID}: {}: {}: {}",
                    path.display(),
                    p.key,
                    p.reason
                ));
            }
            theme
        }
        Err(e) => {
            log.log(&format!("{ID}: off ({}: {e})", path.display()));
            return None;
        }
    };
    theme.tint = crate::worker::client_tint(&paths.config, log);
    let line =
        crate::worker::prepare_mana_theme(log, set, base, found, &targets.overlay_render, &theme)?;
    Some((line, path, paths.config.clone(), theme))
}

/// As on Linux: retries in the background a few times, then gives up quietly.
fn report_to_proxy(log: &Logger, r: &Report) {
    let name = match pipe::current_pipe_name() {
        Ok(n) => n,
        Err(e) => return log.log(&format!("ipc: cannot name the socket: {e}")),
    };
    let msgs = [
        Msg::Hello {
            loader_version: env!("CARGO_PKG_VERSION").to_string(),
            client_version: r.version.file_version.clone(),
            text_hash: r.version.text_hash.clone(),
            pid: std::process::id(),
            detect_ms: r.detect_ms,
        },
        Msg::Status {
            ui: r.ui,
            reason: r.reason.clone(),
        },
    ];
    let mut last = None;
    for (i, delay) in ipc::CONNECT_DELAYS_MS.iter().enumerate() {
        std::thread::sleep(Duration::from_millis(*delay));
        match pipe::send_all(&name, &msgs) {
            Ok(()) => return log.log(&format!("ipc: reported to the proxy (attempt {})", i + 1)),
            Err(e) => last = Some(e),
        }
    }
    if let Some(e) = last {
        log.log(&format!(
            "ipc: no proxy reachable on {name} ({e}); giving up, the client runs without it"
        ));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_running_image_has_a_span() {
        let header = super::main_header().unwrap();
        let len = super::image_len(header);
        assert!(
            len.as_ref().is_ok_and(|l| *l > 0x1000),
            "{header:#x} {len:?}"
        );
    }
}
