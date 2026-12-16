//! `DllMain` and the worker thread.
//!
//! `DllMain` runs under the loader lock, so it does the bare minimum: disable thread
//! notifications and, in the main client process only, start the worker with a raw
//! `CreateThread`. Electron child processes (`--type=` on the command line) load the DLL too, for
//! export forwarding, and then do nothing else. Everything else (log file, client
//! version, signatures, hooks) happens on the worker once the lock is released.

use crate::{
    ipc::{self, Msg},
    log::Logger,
    pipe, signatures, version,
};
// The profile surfaces and the plugin menus' sinks live in the worker shared with Linux.
#[cfg(target_arch = "x86_64")]
use crate::worker::{
    InProcessMenu, IpcMenu, LazyMenu, avatar_surface, profile_surface, role_button_surface,
};
use std::{
    ffi::c_void,
    panic,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::{CloseHandle, HMODULE, TRUE},
        System::{
            Environment::GetCommandLineW,
            LibraryLoader::{DisableThreadLibraryCalls, GetModuleHandleW},
            SystemServices::{DLL_PROCESS_ATTACH, DLL_PROCESS_DETACH},
            Threading::CreateThread,
        },
    },
    core::BOOL,
};

/// `DllMain`. Exported by name so the loader finds it; not part of the forwarded API.
///
/// # Safety
/// Called by the Windows loader only.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllMain(module: HMODULE, reason: u32, reserved: *mut c_void) -> BOOL {
    match reason {
        DLL_PROCESS_ATTACH => {
            // SAFETY: `module` is this DLL's handle; `worker` has the thread-start signature and
            // needs no argument. The thread handle is closed straight away (we never join).
            unsafe {
                DisableThreadLibraryCalls(module);
                if is_child() {
                    return TRUE;
                }
                // Gate-only (2.4.30): the access gate's hook and nothing else, for a build
                // PhoeCord was not checked on (`choice::ENV_GATE_ONLY`).
                let gate_only = crate::choice::gate_only_from_env();
                // `full_ready` (2.2.7): `IDENTIFY` leaves before the worker could hook it, so this
                // one hook goes in now, before the client's code runs (no logging here).
                #[cfg(target_arch = "x86_64")]
                if !gate_only {
                    crate::hooks::client_state::early_install();
                }
                // `access_gate` (2.4.26): searches live (no signature table entry involved,
                // `hooks::access_gate`'s module doc); installed early so it is in before the
                // client's own sign-in path runs, the same reasoning as `client_state` above.
                #[cfg(target_arch = "x86_64")]
                crate::hooks::access_gate::early_install();
                // PhoeCord Portable (M8): Phoenix's token goes to the portable folder, not to the
                // PC's Credential Manager; only with `PHOECORD_PORTABLE_ROOT` set, first of all
                // so no read of the real store can come before it.
                #[cfg(target_arch = "x86_64")]
                crate::hooks::portable::early_install();
                // 2.2.4: every outgoing frame, `IDENTIFY` too, in an in-process launch.
                #[cfg(target_arch = "x86_64")]
                if !gate_only {
                    crate::hooks::gateway_send_text::early_install();
                }
                // 2.3.19: the DM list's detour passes through until the worker turns it on.
                #[cfg(target_arch = "x86_64")]
                if !gate_only {
                    crate::hooks::lists::early_install();
                }
                let h = CreateThread(
                    std::ptr::null(),
                    0,
                    Some(worker),
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                );
                if !h.is_null() {
                    CloseHandle(h);
                }
            }
        }
        // FreeLibrary (reserved == null), not process exit: hooks point into this image, so they
        // must be removed before it is unmapped. On process exit nothing needs undoing.
        DLL_PROCESS_DETACH if reserved.is_null() => {
            #[cfg(target_arch = "x86_64")]
            crate::hooks::detour::uninstall_poll();
            if let Ok(set) = crate::hook::global().try_lock() {
                let _ = set.uninstall_all();
            }
        }
        _ => {}
    }
    TRUE
}

/// Whether this process is an Electron child (command line has `--type=`).
fn is_child() -> bool {
    // SAFETY: `GetCommandLineW` returns a pointer to the process's own NUL-terminated command
    // line, valid for the life of the process; it takes no locks, so it is fine under the loader
    // lock. The length is found by scanning to the terminator.
    let cmd = unsafe {
        let p = GetCommandLineW();
        if p.is_null() {
            return false;
        }
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    };
    version::is_child_process(&cmd)
}

/// Detects the build from the exe mapped in this process. `.text`'s hash is then taken from the
/// exe file on disk ([`version::file_text_hash`]) when it can be read, because another DLL loaded
/// before this worker runs (a mod such as Sunbird) may have patched code in memory already.
///
/// Returns the build and the mapped image when its code differs from the file's, which is when
/// [`analyze`] finds functions in the file's bytes instead (see [`version::file_text`]).
fn detect(
    log: &Logger,
    exe: &std::path::Path,
) -> Result<(version::ClientVersion, Option<&'static [u8]>), String> {
    let (mut v, image) = detect_in_memory()?;
    let mut patched = None;
    match version::file_text_hash(image, exe) {
        Ok(h) if h == v.text_hash => {}
        Ok(h) => {
            patched = Some(image);
            log.log(&format!(
                "in-memory .text differs from {} (sha256 {}): another DLL changed code before the \
                 loader; the build is identified by the file",
                exe.display(),
                v.text_hash
            ));
            v.text_hash = h;
        }
        Err(e) => log.log(&format!(
            "cannot hash .text of {}: {e}; using the in-memory hash",
            exe.display()
        )),
    }
    Ok((v, patched))
}

/// Detects the build from the exe already mapped in this process: no file read.
fn detect_in_memory() -> Result<(version::ClientVersion, &'static [u8]), String> {
    // SAFETY: a null module name returns the host exe's base, mapped for the life of the process.
    // The first page holds the PE headers (the loader maps whole pages); `SizeOfImage` bytes from
    // the base are the mapped image, and we read only the headers, `.text` and the version
    // resource, all of which are mapped.
    let image = unsafe {
        let base = GetModuleHandleW(std::ptr::null()) as *const u8;
        if base.is_null() {
            return Err("cannot get host module handle".into());
        }
        let size = crate::pe::Pe::image_size(std::slice::from_raw_parts(base, 0x1000))
            .map_err(|e| e.to_string())?;
        std::slice::from_raw_parts(base, size)
    };
    let v = version::detect_mapped(image).map_err(|e| e.to_string())?;
    Ok((v, image))
}

unsafe extern "system" fn worker(_: *mut c_void) -> u32 {
    // A panic must never unwind into the client's process.
    let _ = panic::catch_unwind(run);
    // 2.3.19: the lists' early order runs only once the worker confirmed it on this build; any
    // way out of `run` that did not (an unknown build, an early return, a panic) turns it off.
    #[cfg(all(windows, target_arch = "x86_64"))]
    let _ = panic::catch_unwind(|| {
        if crate::hooks::lists::settle() {
            Logger::from_env()
                .log("lists: early order off (the worker did not confirm it on this build)");
        }
    });
    0
}

/// What the worker tells the proxy about the UI layer.
struct Report {
    version: version::ClientVersion,
    detect_ms: u64,
    ui: bool,
    reason: Option<String>,
}

fn run() {
    let log = Logger::from_env();
    // Portable mode (`phoecord_core::portable`): `phoecord launch` gave this client its folders.
    if let Some(root) = std::env::var_os(phoecord_core::portable::ENV_ROOT) {
        log.log(&format!(
            "portable: root {}",
            std::path::Path::new(&root).display()
        ));
    }
    #[cfg(target_arch = "x86_64")]
    crate::hooks::portable::report(&log);
    #[cfg(target_arch = "x86_64")]
    configure_restart(&log);
    #[cfg(target_arch = "x86_64")]
    configure_taskbar(&log);
    #[cfg(target_arch = "x86_64")]
    start_oneko(&log);
    #[cfg(target_arch = "x86_64")]
    configure_full_ready(&log);
    #[cfg(target_arch = "x86_64")]
    configure_access_gate(&log);
    // Logged here, not from inside `analyze`: `access_gate`'s search needs no signature table
    // entry, so its result must not depend on whether `analyze` can identify the build from one
    // (an unknown build is exactly the case worth seeing this hook's result on — and the one it
    // was live-verified on, module doc).
    #[cfg(target_arch = "x86_64")]
    report_access_gate(&log);
    if crate::choice::gate_only_from_env() {
        // Gate-only (2.4.30): the access gate and Phoenix's own restart through `phoecord
        // launch` (so the next start is gate-only too); no other hook, no plugins, no transport.
        return log.log(&format!(
            "phoecord-loader {} gate-only: the access gate is the only hook",
            env!("CARGO_PKG_VERSION")
        ));
    }
    if let Some(r) = analyze(&log) {
        report_to_proxy(&log, r);
    }
}

/// One log line when the running Phoenix is not the build `signatures/discord.json` supports
/// (2.4.22); the compiled-in manifest only, so the loader never reaches the network for it.
fn warn_unsupported(log: &Logger, installed: Option<&str>) {
    let manifest = crate::supported::Manifest::builtin();
    if let Some(line) = crate::supported::mismatch_line(installed, &manifest) {
        log.log(&line);
    }
}

/// Retries in the background (this is our own thread, never the client's), a few times, then
/// gives up quietly: no proxy means a client started without `phoecord run`, which is fine.
fn report_to_proxy(log: &Logger, r: Report) {
    let name = match pipe::current_pipe_name() {
        Ok(n) => n,
        Err(e) => return log.log(&format!("ipc: cannot name the pipe: {e}")),
    };
    // MessageLogger reads a message deleted before PhoeCord saw it from Phoenix's own cache:
    // in this process (in-process launch) and, over the pipe, in the proxy.
    let store_dir =
        phoecord_transport::phoenix_store::data_dir_here().map(|d| d.display().to_string());
    if let Some(dir) = &store_dir {
        phoecord_transport::phoenix_store::set_data_dir(std::path::PathBuf::from(dir));
    }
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
            reason: r.reason,
        },
        // Last: an older proxy drops the connection at a type it does not know.
        Msg::PhoenixStore {
            dir: store_dir.clone().unwrap_or_default(),
        },
    ];
    let mut last = None;
    for (i, delay) in ipc::CONNECT_DELAYS_MS.iter().enumerate() {
        std::thread::sleep(Duration::from_millis(*delay));
        match pipe::send_all(&name, &msgs) {
            Ok(()) => {
                return log.log(&format!("ipc: reported to the proxy (attempt {})", i + 1));
            }
            Err(e) => last = Some(e),
        }
    }
    if let Some(e) = last {
        log.log(&format!(
            "ipc: no proxy reachable on {name} ({e}); giving up, the client runs without it"
        ));
    }
}

/// Identifies the build and resolves signatures; `None` when the build is unknown.
fn analyze(log: &Logger) -> Option<Report> {
    let exe = std::env::current_exe().unwrap_or_default();
    log.log(&format!(
        "phoecord-loader {} started in {}",
        env!("CARGO_PKG_VERSION"),
        exe.display()
    ));
    // Set by `phoecord launch --channel phoenix` (2.2.8): in `in-process` the loader starts the
    // transport itself (2.2.7, after the build is known).
    let launched = crate::choice::Launched::from_env();
    match &launched {
        Some(l) => log.log(&format!("launched with transport {}", l.mode.name())),
        None => log.log("no transport from phoecord launch: proxy-era behaviour"),
    }

    let started = Instant::now();
    let (v, patched_image) = match detect(log, &exe) {
        Ok(found) => found,
        Err(e) => {
            log.log(&format!("cannot identify client build: {e}"));
            return None;
        }
    };
    let detect_ms = started.elapsed().as_millis() as u64;
    log.log(&format!(
        "client build: version {} .text sha256 {} (detected in {detect_ms} ms)",
        v.file_version.as_deref().unwrap_or("unknown"),
        v.text_hash,
    ));
    if version::ClientKind::of(&exe.to_string_lossy(), v.file_version.as_deref())
        == version::ClientKind::Phoenix
    {
        warn_unsupported(log, v.file_version.as_deref());
    }
    let off = |v: version::ClientVersion, reason: &str| {
        Some(Report {
            version: v,
            detect_ms,
            ui: false,
            reason: Some(reason.to_string()),
        })
    };

    // The compiled-in public tables, with a hot-fix folder on top when there is one (2.2.10).
    let dir = signatures::default_dir(phoecord_core::portable::local_app_data());
    let (set, errors) = signatures::SignatureSet::load_with_builtin(dir.as_deref());
    for (file, e) in errors {
        log.log(&format!("signature file {file} skipped: {e}"));
    }
    if let Some(dir) = dir.as_deref() {
        for line in signatures::SignatureSet::shrinking_hot_fixes(dir) {
            log.log(&line);
        }
    }
    // A build without a table still gets what the structural locators find (2.4.22): the
    // in-process transport's targets; the UI hooks, which have no structural locator, stay off.
    let (key, sigs): (&str, &[signatures::Signature]) = match set.select(&v) {
        Some(found) => found,
        None => {
            log.log(
                "unknown client build: no signature table; structural locators only, the hooks that need a table stay off (theme and tweaks, which need none, still run, so the proxy may report the UI layer on)",
            );
            ("none (structural locators only)", &[])
        }
    };

    // SAFETY: a null module name returns the handle of the host exe, which is mapped for the
    // life of the process; `.text` is readable memory of `text_len` bytes at `base + text_rva`
    // (the section's virtual size from the exe's own headers).
    let text = unsafe {
        let base = GetModuleHandleW(std::ptr::null()) as *const u8;
        if base.is_null() {
            log.log("cannot get host module handle");
            return off(v, "cannot get host module handle");
        }
        std::slice::from_raw_parts(base.add(v.text_rva as usize), v.text_len as usize)
    };
    // Code another DLL patched in memory (Sunbird jumps out of the start of the functions it takes
    // over) cannot be matched by its own bytes: they are looked for in the file's `.text`, whose
    // offsets are the same RVAs, and hooked in the running code, on top of that patch.
    let pristine = patched_image.and_then(|image| match version::file_text(image, &exe) {
        Ok(t) => {
            log.log("functions are located in the exe file's .text; hooks go on the running code");
            Some(t)
        }
        Err(e) => {
            log.log(&format!(
                "cannot read .text of {}: {e}; locating in the patched memory, functions another                  DLL changed will not be found",
                exe.display()
            ));
            None
        }
    });
    locate_structural(log, &v, pristine.as_deref());
    let text = pristine.as_deref().unwrap_or(text);
    log.log(&format!("using signature table {key}"));
    let mut missed = 0;
    for (name, r) in signatures::resolve_all(sigs, text, v.text_rva) {
        // Hooked from `DllMain` already: its first bytes are the hook's jump now, so a rescan
        // cannot match; `report_full_ready` checks it instead.
        #[cfg(target_arch = "x86_64")]
        if (name == crate::found::CLIENT_STATE && crate::hooks::client_state::installed())
            || (name == crate::found::GATEWAY_SEND_TEXT && crate::hooks::gateway_send_text::early())
            || (name == crate::found::DM_LIST_IDS && crate::hooks::lists::early_dm())
        {
            log.log(&format!(
                "signature {name}: hooked before the client started"
            ));
            continue;
        }
        match r {
            Ok(rva) => log.log(&format!("signature {name}: rva {rva:#x}")),
            Err(e) => {
                missed += 1;
                log.log(&format!("signature {name}: {e}; its feature stays off"));
            }
        }
    }
    let kind = version::ClientKind::of(&exe.to_string_lossy(), v.file_version.as_deref());
    let mut menu = false;
    let mut patched = false;
    #[cfg(target_arch = "x86_64")]
    report_full_ready(log, sigs);
    #[cfg(target_arch = "x86_64")]
    report_send_text(log, sigs);
    if kind == version::ClientKind::Phoenix {
        let found = report_network_plan(log, sigs, text, &v, image_len());
        match launched
            .as_ref()
            .filter(|l| l.mode == crate::choice::Mode::InProcess)
        {
            Some(l) => start_in_process(l, found, &v.text_hash),
            // The proxy keeps the wire; the loader still learns from the dispatches (2.4.28).
            None if crate::hooks::skip::skipped("observer") => {
                log.log("gateway observer: off (skipped)")
            }
            None => install_gateway_observer(log, &found),
        }
        use crate::hooks::skip::skipped;
        let patches = !skipped("patches");
        menu = !skipped("context_menu") && install_context_menus(log, sigs, text, &v);
        if patches {
            patched = install_behaviour_patches(log, sigs, text, &v);
            patched |= install_no_unblock_to_jump(log, sigs, text, &v);
            patched |= install_show_all_message_buttons(log, sigs, text, &v);
            patched |= install_edit_last_patch(log, sigs, text, &v);
            patched |= install_emoji_command_patch(log, sigs, text, &v);
            patched |= install_list_order(log, sigs, text, &v);
            patched |= install_volume_booster(log, sigs, text, &v);
            patched |= install_avatar_zoom(log, sigs, text, &v);
            patched |= install_picture_hook(log, sigs, text, &v);
            patched |= install_attachment_size(log, sigs, text, &v);
        }
        patched |= install_view_wraps(log, sigs, text, &v);
        if patches {
            patched |= install_settings_page(log, sigs, text, &v);
            patched |= install_theme(log);
            patched |= install_tweaks(log);
            patched |= install_no_accidental_calls(log);
            patched |= install_voice_join(log);
            patched |= install_gif_paste(log);
            patched |= install_gif_picker_start(log);
            patched |= install_ctrl_enter_send(log, sigs, text, &v);
            patched |= install_frame_scripts(log);
            patched |= install_no_mosaic(log);
            patched |= install_plain_folder_icon(log, v.file_version.as_deref());
            patched |= install_no_system_badge(log);
            patched |= install_mention_avatars(log, sigs, text, &v);
            patched |= install_avatar_viewer(log);
        }
        // The element ID recorder waits for `phoecord theme elements record on`; nothing is hooked
        // until then.
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        crate::hooks::element_ids::start(log, base, image_len() as usize, v.file_version.clone());
        crate::hooks::element_rules::start(log, base, image_len() as usize);
    } else {
        log.log("Electron client: the in-process network hooks do not apply");
    }
    if menu || patched {
        return Some(Report {
            version: v,
            detect_ms,
            ui: true,
            reason: None,
        });
    }
    let reason = if missed > 0 {
        format!("{missed} signature(s) did not match")
    } else {
        "signatures resolved, no UI hook installed".to_string()
    };
    off(v, &reason)
}

/// `[phoenix] full_ready` for the early `client_state` hook, read first thing (the hook may run
/// about 0.35 s after start). A missing or unreadable config leaves the default, on.
#[cfg(target_arch = "x86_64")]
fn configure_full_ready(log: &Logger) {
    use phoecord_transport::config::{Config, Paths};
    let paths = Paths::resolve();
    if !paths.config.is_file() {
        return;
    }
    match Config::load(&paths.config) {
        Ok(cfg) => crate::hooks::client_state::configure(cfg.phoenix.full_ready),
        Err(e) => log.log(&format!(
            "full_ready: {} not readable ({e:#}); on by default",
            paths.config.display()
        )),
    }
}

/// `[phoenix] access_gate` for the early `access_gate` hook (task 2.4.26), read first thing. A
/// missing or unreadable config leaves the default, on. The hook installs (or not) from
/// `DllMain` regardless of this setting; this only flips whether an installed hook answers
/// "no gate" or passes through (`hooks::access_gate`'s module doc).
#[cfg(target_arch = "x86_64")]
fn configure_access_gate(log: &Logger) {
    use phoecord_transport::config::{Config, Paths};
    let paths = Paths::resolve();
    if !paths.config.is_file() {
        return;
    }
    match Config::load(&paths.config) {
        Ok(cfg) => crate::hooks::access_gate::configure(cfg.phoenix.access_gate),
        Err(e) => log.log(&format!(
            "access_gate: {} not readable ({e:#}); on by default",
            paths.config.display()
        )),
    }
}

/// Phoenix's own restart (Ctrl+R) through `phoecord launch` (`hooks::restart`), so the new process
/// gets the loader again. Only in a client a `phoecord launch` started and said where it is.
#[cfg(target_arch = "x86_64")]
fn configure_restart(log: &Logger) {
    let Some(launcher) = std::env::var_os(crate::choice::ENV_LAUNCHER)
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_file())
    else {
        return log.log("restart: off (not started by phoecord launch)");
    };
    let proxy =
        crate::choice::Launched::from_env().is_some_and(|l| l.mode == crate::choice::Mode::Proxy);
    let installed = match crate::hook::global().lock() {
        Ok(mut set) => crate::hooks::restart::prepare(
            &mut set,
            launcher.clone(),
            proxy,
            crate::log::default_log_path(),
        )
        .and_then(|()| set.install_all().map_err(|e| e.to_string())),
        Err(_) => Err("hook set poisoned".into()),
    };
    match installed {
        Ok(()) => log.log(&format!(
            "restart: Phoenix's own restart goes through {}",
            launcher.display()
        )),
        Err(e) => log.log(&format!("restart: off ({e})")),
    }
}

/// Pins made from the running Phoenix window start through `phoecord launch` (`taskbar`, #416).
/// Only in a client a `phoecord launch` started and said where it is.
#[cfg(target_arch = "x86_64")]
fn configure_taskbar(log: &Logger) {
    let Some(launcher) = std::env::var_os(crate::choice::ENV_LAUNCHER)
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_file())
    else {
        return log.log("taskbar: off (not started by phoecord launch)");
    };
    // The window may not exist yet: the thread waits for it and logs the result itself.
    crate::taskbar::start(launcher);
}

/// oneko's cat (P.79): its own window over the client, when `[plugins.oneko]` is on at start.
#[cfg(target_arch = "x86_64")]
fn start_oneko(log: &Logger) {
    use phoecord_transport::config::{Config, Paths};
    let on = Config::load(&Paths::resolve().config)
        .map(|c| c.is_enabled(crate::oneko_window::ID))
        .unwrap_or(false);
    if on {
        // The thread fetches the sprite sheet, waits for the window and logs the result itself.
        crate::oneko_window::start();
    } else {
        log.log("oneko: off");
    }
}

/// Logs what the early `access_gate` hook (2.4.26) did. Unlike `report_full_ready`, there is no
/// hashed-table re-check afterwards: the hook's search is live (no `signatures/*.toml` entry to
/// compare against), so `early_install`'s own result, logged here, is the whole story.
#[cfg(target_arch = "x86_64")]
fn report_access_gate(log: &Logger) {
    let Some(status) = crate::hooks::access_gate::status() else {
        return;
    };
    log.log(&format!("access_gate: {status}"));
}

/// How long the worker waits to report the first emptied `IDENTIFY`.
#[cfg(target_arch = "x86_64")]
const FULL_READY_WAIT: Duration = Duration::from_secs(30);

/// Logs what the early `client_state` hook did and checks it against the hashed build's table.
#[cfg(target_arch = "x86_64")]
fn report_full_ready(log: &Logger, sigs: &[signatures::Signature]) {
    use crate::hooks::client_state as cs;
    let Some(status) = cs::status() else { return };
    log.log(&format!("full_ready: {status}"));
    match cs::confirm(sigs, structural()) {
        // `IDENTIFY` may still be ahead (the client connects the gateway after its first REST
        // calls): wait for it on a thread of our own, never the client's.
        Ok(_) => {
            std::thread::spawn(|| {
                let log = Logger::from_env();
                let started = Instant::now();
                while started.elapsed() < FULL_READY_WAIT {
                    let (n, len) = cs::emptied();
                    if n > 0 {
                        return log.log(&format!(
                            "full_ready: IDENTIFY's client_state sent its {len} guild versions as {{}}"
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                log.log(&format!(
                    "full_ready: no IDENTIFY emptied in {} s (full_ready off, or no guild versions)",
                    FULL_READY_WAIT.as_secs()
                ));
            });
        }
        Err(e) if e == "not installed" => {}
        Err(e) => log.log(&format!("full_ready: {e}")),
    }
}

/// Logs what the early `send_text` hook (2.2.4) did and checks it against the hashed build's table.
#[cfg(target_arch = "x86_64")]
fn report_send_text(log: &Logger, sigs: &[signatures::Signature]) {
    use crate::hooks::gateway_send_text as text;
    let Some(status) = text::status() else { return };
    log.log(&format!("gateway send: {status}"));
    if text::early()
        && let Err(e) = text::confirm(sigs, structural())
    {
        log.log(&format!("gateway send: {e}"));
    }
}

/// MessageLogger's patch of the message menu (2.4.11): a message it keeps after its deletion
/// shows no actions that would fail on it. On with `[plugins.message_logger] enabled = true`;
/// `push_rva` is the menu's append helper, whose cleanup leads to the record's drop glue.
#[cfg(target_arch = "x86_64")]
fn hide_deleted_actions(
    log: &Logger,
    scan: &crate::hooks::found::Scan<'_>,
    push_rva: u32,
    base: usize,
) -> Option<crate::hooks::context_menu::HideDeleted> {
    use phoecord_transport::config::{Config, Paths};
    let id = "message_logger";
    let paths = Paths::resolve();
    if !paths.config.is_file() || !Config::load(&paths.config).is_ok_and(|c| c.is_enabled(id)) {
        return None;
    }
    match scan.menu_item_drop(push_rva) {
        Ok(f) => Some(crate::hooks::context_menu::HideDeleted {
            drop: base + f.rva as usize,
            deleted: crate::hooks::deleted_messages::deleted,
        }),
        Err(e) => {
            log.log(&format!(
                "{id}: a deleted message's menu keeps its actions ({e})"
            ));
            None
        }
    }
}

/// The context menu hooks (2.3.5, 2.3.11): plugin entries in Phoenix's own menus. Its entries and
/// clicks go to the engine of an in-process launch, or to the proxy over the loader IPC. Returns
/// whether it is on.
fn install_context_menus(
    log: &Logger,
    sigs: &[signatures::Signature],
    text: &[u8],
    v: &version::ClientVersion,
) -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        use crate::hooks::context_menu::{self, IdSource, MenuSink, MenuTarget};
        use crate::ui::context_menu as layout;
        use phoecord_core::MenuKind;
        // Without the entry record's layout (a build whose message menu inlines its push, 2.0.101441)
        // only the server menu can be on: its records and their pass are its own.
        let menus = layout::for_build(v.file_version.as_deref());
        if menus.is_none() {
            log.log(&format!(
                "context menu: no menu layout for build {}; the message, user and channel menus are off",
                v.file_version.as_deref().unwrap_or("unknown")
            ));
        }
        let scan = crate::hooks::found::Scan {
            sigs,
            text,
            text_rva: v.text_rva,
            image_len: image_len(),
            structural: structural(),
            build: v.file_version.as_deref().unwrap_or(""),
        };
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let mut targets = Vec::new();
        let mut server_size = None;
        // A build whose builders inline `Vec<MenuItem>::push` (2.0.101652, task 2.4.34): the push
        // names are the client's grow, and PhoeCord's records go into the finished Vecs.
        let grows = menus.is_some()
            && structural()
                .is_some_and(|s| s.targets.layouts.menu_push_grows.as_ref().ok() == Some(&true));
        if grows {
            log.log("context menu: the menu builders inline their push; PhoeCord's entries go into the built menus");
        }
        match menus.map(|_| scan.message_menu()) {
            None => {}
            Some(Ok(f)) if grows => targets.push(MenuTarget {
                kind: MenuKind::Message,
                push: base + f.rva as usize,
                after_anchor: 0,
                anchor_id: Some(crate::ui::context_menu::MESSAGE_ANCHOR_ID),
                ids: IdSource::BuildCall(base + f.target.build_call_rva as usize),
                // No push helper whose cleanup leads to the record's drop glue.
                hide: None,
                grows: Some(context_menu::Grow {
                    pass: None,
                    anchor: context_menu::Anchor::Ids(&[
                        crate::ui::context_menu::MESSAGE_ANCHOR_ID,
                    ]),
                }),
            }),
            Some(Ok(f)) => targets.push(MenuTarget {
                kind: MenuKind::Message,
                push: base + f.rva as usize,
                after_anchor: f
                    .target
                    .after_anchor_rva
                    .map_or(0, |rva| base + rva as usize),
                anchor_id: Some(crate::ui::context_menu::MESSAGE_ANCHOR_ID),
                ids: IdSource::BuildCall(base + f.target.build_call_rva as usize),
                hide: hide_deleted_actions(log, &scan, f.rva, base),
                grows: None,
            }),
            Some(Err(e)) => log.log(&format!("context menu: message menu off ({e})")),
        }
        let found = |name: &str| {
            structural().and_then(|s| s.rva(name)).map(|r| {
                r.and_then(|rva| {
                    (rva < scan.image_len)
                        .then_some(base + rva as usize)
                        .ok_or_else(|| format!("{rva:#x} is outside the image"))
                })
            })
        };
        for (kind, at) in [
            (MenuKind::User, menus.and_then(|m| m.user)),
            (MenuKind::Channel, menus.map(|m| m.channel)),
            (MenuKind::Server, menus.map(|m| m.server)),
        ] {
            if menus.is_none() && kind != MenuKind::Server {
                continue;
            }
            // The user menu's ids come from its builder's arguments wherever the structural
            // locator finds the builder (both builds), else from a native entry's closure.
            let ids = match (kind, at) {
                (MenuKind::User, closure) => match scan.user_menu_builder() {
                    Ok(rva) => IdSource::BuilderArgs(base + rva as usize),
                    Err(e) => match closure {
                        Some(c) => IdSource::Closure(c),
                        None => {
                            log.log(&format!("context menu: user menu off ({e})"));
                            continue;
                        }
                    },
                },
                // Discord 2.0.x's server menu: entries without a handler of their own, clicks
                // through the menu's id dispatcher (`phoecord-sigs` finds it only there), shown in
                // one PhoeCord submenu filled by the menu's submenu builder (2.4.33).
                (MenuKind::Server, closure) => {
                    match (found("server_menu_dispatch"), found("server_menu_submenu")) {
                        (Some(Ok(entry)), Some(Ok(submenu))) => IdSource::Dispatcher {
                            entry,
                            submenu,
                            records: None,
                        },
                        (Some(Ok(_)), miss) => {
                            let why = match miss {
                                Some(Err(e)) => e,
                                _ => "not located".to_owned(),
                            };
                            log.log(&format!(
                                "context menu: server menu off (no submenu builder: {why})"
                            ));
                            continue;
                        }
                        _ => match closure {
                            Some(c) => IdSource::Closure(c),
                            None => continue,
                        },
                    }
                }
                (_, Some(c)) => IdSource::Closure(c),
                (_, None) => continue,
            };
            let anchor_id = match ids {
                IdSource::Dispatcher { .. } => Some(layout::SERVER_ANCHOR_ID),
                IdSource::BuilderArgs(_) => Some(layout::USER_SECTION_ANCHOR_ID),
                _ => None,
            };
            // Grow mode: the user and channel menus get their records at their rows pass; the
            // server menu keeps its own record pass (below).
            if grows && kind != MenuKind::Server {
                match grow_target(kind, ids, anchor_id, &found) {
                    Ok(t) => targets.push(t),
                    Err(e) => log.log(&format!("context menu: {} menu off ({e})", kind.name())),
                }
                continue;
            }
            match scan.context_menu(kind) {
                Ok(f) => targets.push(MenuTarget {
                    kind,
                    push: base + f.rva as usize,
                    after_anchor: base + f.target.after_anchor_rva as usize,
                    anchor_id,
                    ids,
                    hide: None,
                    grows: None,
                }),
                // The 2.0.x server menu with no push helper (2.0.101441 inlines `Vec::push`): its
                // PhoeCord record goes into its finished records, through the client's allocator.
                Err(e) => match (ids, server_records(&scan, &found)) {
                    (IdSource::Dispatcher { entry, submenu, .. }, Ok(records)) => {
                        log.log(&format!(
                            "context menu: server menu without a push helper ({e}); its PhoeCord record goes into its {:#x}-byte records",
                            records.size
                        ));
                        server_size = Some(records.size);
                        targets.push(MenuTarget {
                            kind,
                            push: 0,
                            after_anchor: 0,
                            anchor_id,
                            ids: IdSource::Dispatcher {
                                entry,
                                submenu,
                                records: Some(records),
                            },
                            hide: None,
                            grows: None,
                        });
                    }
                    (IdSource::Dispatcher { .. }, Err(why)) => {
                        log.log(&format!("context menu: server menu off ({e}; and {why})"))
                    }
                    _ => log.log(&format!("context menu: {} menu off ({e})", kind.name())),
                },
            }
        }
        let Some(item_size) = menus.map(|m| m.item_size).or(server_size) else {
            return false;
        };
        if targets.is_empty() {
            return false;
        }
        let names: Vec<&str> = targets.iter().map(|t| t.kind.name()).collect();
        let names = names.join(", ");
        let sink: std::sync::Arc<dyn MenuSink> = match crate::start::running() {
            Some(t) => {
                crate::shell::register_outside();
                std::sync::Arc::new(InProcessMenu(t))
            }
            None => match pipe::current_pipe_name() {
                Ok(name) => std::sync::Arc::new(IpcMenu(name)),
                Err(e) => {
                    log.log(&format!("context menu: off (cannot name the pipe: {e})"));
                    return false;
                }
            },
        };
        let hook_log: crate::hooks::guard::LogFn =
            std::sync::Arc::new(|l: &str| Logger::from_env().log(l));
        // Each entry's own icon (issue #497), where this build's records were decoded with the
        // size the hook uses.
        let icons = structural()
            .map(|s| &s.targets.layouts)
            .filter(|l| l.menu_item_size.as_ref().ok() == Some(&item_size))
            .map(|l| l.menu_icon.clone());
        let icons = match icons {
            Some(Ok(icon)) => {
                log.log(&format!(
                    "context menu: entry icons on ({} client icons)",
                    icon.names.len()
                ));
                Some(context_menu::MenuIcons {
                    field: icon.field,
                    none: icon.none,
                    id: Box::new(move |name| icon.id(name)),
                })
            }
            Some(Err(e)) => {
                log.log(&format!(
                    "context menu: entry icons off, PhoeCord's entries keep the copied entry's ({e})"
                ));
                None
            }
            None => None,
        };
        let installed = match crate::hook::global().lock() {
            // SAFETY: every target is the unique match of its locator inside this image.
            Ok(mut set) => unsafe {
                context_menu::prepare(&mut set, targets, item_size, icons, sink, hook_log)
            }
            .and_then(|()| set.install_all()),
            Err(_) => {
                log.log("context menu: off (hook set poisoned)");
                return false;
            }
        };
        match installed {
            Ok(()) => {
                log.log(&format!(
                    "context menu: hooked ({names}); plugin entries show there"
                ));
                true
            }
            Err(e) => {
                log.log(&format!("context menu: not installed ({e})"));
                false
            }
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (sigs, text, v);
        log.log("context menu: not on this architecture");
        false
    }
}

/// The user or channel menu of a build whose builders inline `Vec<MenuItem>::push` (2.0.101652):
/// the grow its builder calls (`<menu>_menu_push`), the pass it hands its finished Vec to
/// (`<menu>_menu_rows`), and its anchor: the user menu's first of
/// [`crate::ui::context_menu::USER_GROW_ANCHORS`], the channel menu's Copy Link by its handler's
/// vtable (`channel_menu_anchor`). `found` reads a structural name as an absolute address.
#[cfg(target_arch = "x86_64")]
fn grow_target(
    kind: phoecord_core::MenuKind,
    ids: crate::hooks::context_menu::IdSource,
    anchor_id: Option<&'static str>,
    found: &dyn Fn(&str) -> Option<Result<usize, String>>,
) -> Result<crate::hooks::context_menu::MenuTarget, String> {
    use crate::hooks::context_menu::{Anchor, Grow, MenuTarget};
    use phoecord_core::MenuKind;
    let name = kind.name();
    let get = |what: &str| match found(&format!("{name}_menu_{what}")) {
        Some(Ok(at)) => Ok(at),
        Some(Err(e)) => Err(format!("no {what}: {e}")),
        None => Err(format!("no {what}: not located")),
    };
    let anchor = match kind {
        MenuKind::User => Anchor::Ids(crate::ui::context_menu::USER_GROW_ANCHORS),
        MenuKind::Channel => Anchor::Vtable(get("anchor")?),
        _ => return Err("no grow-mode anchor for this menu".into()),
    };
    Ok(MenuTarget {
        kind,
        push: get("push")?,
        after_anchor: 0,
        anchor_id,
        ids,
        hide: None,
        grows: Some(Grow {
            pass: Some(get("rows")?),
            anchor,
        }),
    })
}

/// The 2.0.x server menu's record-to-item pass and the client's allocator, for a build whose server
/// builder has no push helper (`hooks::context_menu::Records`); `found` reads a structural name
/// as an absolute address.
#[cfg(target_arch = "x86_64")]
fn server_records(
    scan: &crate::hooks::found::Scan<'_>,
    found: &dyn Fn(&str) -> Option<Result<usize, String>>,
) -> Result<crate::hooks::context_menu::Records, String> {
    use crate::hooks::context_menu::{Records, record_pass_size};
    // SAFETY: a null module name returns the host exe's base, mapped for the life of the process.
    let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
    let entry = match found("server_menu_records") {
        Some(Ok(entry)) => entry,
        Some(Err(e)) => return Err(format!("no record pass: {e}")),
        None => return Err("no record pass: not located".into()),
    };
    let size = record_pass_size(&crate::hooks::detour::ProcessMemory, entry)
        .ok_or("the record pass multiplies by no record size")?;
    if crate::ui::context_menu::RecordShape::server(size).is_none() {
        return Err(format!(
            "its records are {size:#x} bytes, a size no build was read with"
        ));
    }
    let allocator = scan.allocator().map_err(|e| format!("no allocator: {e}"))?;
    Ok(Records {
        entry,
        size,
        alloc: base + allocator.rva as usize,
        dealloc: base + allocator.target.dealloc_rva as usize,
    })
}

/// Builds whose remaining struct layouts the hooks were written against. 0.1.0.2498 moved the
/// menu record, the switch row, the sidebar context, the settings page byte and the `+:emoji:`
/// future; those are adapted per build (`ui::context_menu::for_build`, `switch::layout_for_build`,
/// `settings_sidebar::captures_for_build`, `settings_page::page_byte_for_build`, the emoji twin).
const ADAPTED_LAYOUTS: &[&str] = &["0.1.0.2208"];

/// The gate of the hooks whose functions read other moved fields (`phoecord-recon/tools/dispdiff.py`
/// compares the displacement operands of the two builds, here with `jmp` thunks followed to the
/// function). Of the element builders the settings surfaces use, none moved on 2498: `div`, `push_child`,
/// `into_any_element`, `text`, the style and group functions, the style layout, the click listener
/// list (`+0x2e8`, group `+0x3d0`) and the element id (`+0x390`) read the same displacements on
/// both builds. What moved is the text field (`element_input_new` `+0x5d8` to `+0x5e8`,
/// `_value` `+0x78` to `+0x98`, `_bar` several), so the settings page's text fields are on only
/// where this gate holds, as is the avatar (its size byte moved and was not read live). The
/// view wraps that read a view's struct have their own per-build layouts
/// ([`crate::hooks::view_layout`], read live on both builds).
/// The attachment size, the volume booster, the show-all-buttons patch and CallTimer read no
/// view's struct: they have their own, per-build checks ([`build_checked`],
/// `behaviour::shift_offset_for_build`, `VolumeSite::offset`) and are on for 0.1.0.2498.
/// `Err(why)` when `v`'s struct layouts are not the ones the hooks read.
fn layouts_adapted(v: &version::ClientVersion) -> Result<(), String> {
    match v.file_version.as_deref() {
        Some(f) if ADAPTED_LAYOUTS.contains(&f) => Ok(()),
        other => Err(format!(
            "layouts of build {} not adapted yet (2.5.1)",
            other.unwrap_or("unknown")
        )),
    }
}

/// Builds whose functions the patches that read no view's struct (the attachment size's
/// arguments, the volume ceiling's instructions) were checked on: both read as the same code
/// (`phoecord-recon/tools/dispdiff.py`, 2.4.21) and the volume patch also checks each
/// instruction and the `200.0` it loads before it writes anything.
const CHECKED_BUILDS: &[&str] = &["0.1.0.2208", "0.1.0.2498"];

/// [`build_checked`] for a build with a signature table (`sigs` not empty). A build without one
/// (2.0.x) passes when the structural locators ran and found every one of `names`: the hooks this
/// gates find their places by code shape (`phoecord_sigs::table`) and check each instruction and
/// the constant it loads before they write anything, so they need no list of checked builds.
fn checked_or_structural(
    v: &version::ClientVersion,
    sigs: &[signatures::Signature],
    names: &[&str],
) -> Result<(), String> {
    if !sigs.is_empty() || build_checked(v).is_ok() {
        return build_checked(v);
    }
    let found = structural().ok_or("no signature table and no structural result for this build")?;
    for name in names {
        match found.rva(name) {
            Some(Ok(_)) => {}
            Some(Err(why)) => return Err(format!("{name}: {why}")),
            None => return Err(format!("{name}: no structural locator")),
        }
    }
    Ok(())
}

/// `Err(why)` when `v`'s build is not one of [`CHECKED_BUILDS`].
fn build_checked(v: &version::ClientVersion) -> Result<(), String> {
    match v.file_version.as_deref() {
        Some(f) if CHECKED_BUILDS.contains(&f) => Ok(()),
        other => Err(format!(
            "build {} not checked yet (2.5.1)",
            other.unwrap_or("unknown")
        )),
    }
}

/// The settings surface (page, sidebar, title, switch rows, account and toolbox entries): it
/// reads three layouts, each known per build.
/// `Err(why)` when `v`'s build lacks one of them.
fn settings_adapted(v: &version::ClientVersion) -> Result<(), String> {
    let build = v.file_version.as_deref();
    if crate::hooks::switch::layout_for_build(build).is_some()
        && crate::hooks::settings_page::page_byte_for_build(build).is_some()
        && crate::hooks::settings_sidebar::captures_for_build(build).is_some()
    {
        Ok(())
    } else {
        Err(format!(
            "settings layouts of build {} not known (2.5.1)",
            build.unwrap_or("unknown")
        ))
    }
}

/// The settings render and the switch row functions (2.3.3).
#[cfg(target_arch = "x86_64")]
fn find_settings_page(
    text: &[u8],
    v: &version::ClientVersion,
) -> Result<crate::locators::settings_page::SettingsPage, String> {
    settings_adapted(v)?;
    use crate::locators::{Image, Region};
    let image = Image {
        text: Region {
            rva: v.text_rva,
            bytes: text,
        },
        rdata: Region { rva: 0, bytes: &[] },
        functions: Vec::new(),
        image_base: 0,
    };
    crate::locators::settings_page::find(&image)
        .map(|f| f.value)
        .or_else(|aob| {
            // Discord 2.0.x: the masked AOBs miss; the structural locator finds the same functions
            // (equal to them on 0.1.0.2498).
            let fns = structural()
                .ok_or_else(|| aob.to_string())?
                .targets
                .settings_page
                .clone()
                .map_err(|why| format!("{aob}; structurally: {why}"))?;
            crate::locators::settings_page::SettingsPage::from_rvas(fns)
                .ok_or_else(|| format!("{aob}; structurally: an rva does not fit"))
        })
}

/// Whether the function at `address` (`rva` in the image) can be hooked: its entry in the running
/// process is what `text` has there, or a plain jump another DLL put there
/// ([`crate::hooks::patched_entry`]).
#[cfg(target_arch = "x86_64")]
fn check_entry(
    text: &[u8],
    text_rva: u32,
    address: usize,
    rva: u32,
    what: &str,
) -> Result<(), String> {
    use crate::hooks::abi::Memory;
    use crate::hooks::patched_entry::{ENTRY_LEN, Entry, classify, hex};
    let at = (rva - text_rva) as usize;
    let file = text
        .get(at..)
        .map_or(&[][..], |t| &t[..t.len().min(ENTRY_LEN)]);
    let mut memory = [0u8; ENTRY_LEN];
    if !crate::hooks::ProcessMemory.read(address, &mut memory) {
        return Err(format!("{what}: its entry is not readable"));
    }
    match classify(&memory, file) {
        Entry::Intact => Ok(()),
        Entry::Jump => {
            Logger::from_env().log(&format!(
                "{what}: another DLL jumps out of its entry ({}); hooked on top of it",
                hex(&memory)
            ));
            Ok(())
        }
        Entry::Unknown => Err(format!(
            "{what}: its entry was changed by another DLL ({}, the file has {})",
            hex(&memory),
            hex(file)
        )),
    }
}

/// PhoeCord's section in the native settings (2.3.3, 2.3.24): the entries in the sidebar
/// (`crate::hooks::settings_sidebar`) and the pages they open (`crate::hooks::settings_page`),
/// both or neither. Not yet run on Phoenix (2.5.1).
fn install_settings_page(
    log: &Logger,
    sigs: &[signatures::Signature],
    text: &[u8],
    v: &version::ClientVersion,
) -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        use crate::hooks::{element, settings_page, settings_sidebar, settings_title, switch};
        let found = match find_settings_page(text, v) {
            Ok(f) => f,
            Err(e) => {
                log.log(&format!("settings page: off ({e})"));
                return false;
            }
        };
        let scan = crate::hooks::found::Scan {
            sigs,
            text,
            text_rva: v.text_rva,
            image_len: image_len(),
            structural: structural(),
            build: v.file_version.as_deref().unwrap_or(""),
        };
        // The page is text and switches: without the text element there is nothing to draw.
        // Without the sidebar's functions no page of PhoeCord's can be opened, and without the
        // click its buttons would do nothing: any of them missing turns the section off.
        let (builders, string, sidebar, clicks) = match scan.element_builders().and_then(|b| {
            Ok((
                b,
                scan.element_text()?,
                scan.settings_sidebar()?,
                scan.element_clicks()?,
            ))
        }) {
            Ok(all) => all,
            Err(e) => {
                log.log(&format!("settings page: off ({e})"));
                return false;
            }
        };
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let abs = |rva: u32| base + rva as usize;
        // Both hooks go on the running code; another DLL's patch at their entry is chained onto
        // when it is a plain jump, and anything else leaves the section off.
        // A list call (2.0.x) is checked as a `call [rip + slot]` by the scan and redirected,
        // not hooked at an entry.
        let list_call = sidebar.target.list == crate::hooks::found::SidebarList::Call;
        let entries = [
            Some(("user settings section render", found.render_rva)),
            (!list_call).then_some(("settings sidebar list", sidebar.rva)),
        ];
        for (what, rva) in entries.into_iter().flatten() {
            if let Err(e) = check_entry(text, v.text_rva, abs(rva), rva, what) {
                log.log(&format!("settings page: off ({e})"));
                return false;
            }
        }
        let build = v.file_version.as_deref();
        let (Some(switch_layout), Some(page_byte), Some(captures)) = (
            switch::layout_for_build(build),
            settings_page::page_byte_for_build(build),
            settings_sidebar::captures_for_build(build),
        ) else {
            log.log("settings page: off (no layouts for this build)");
            return false;
        };
        // SAFETY: each address is the unique match of that function's locator in this image.
        let (builders, switches) = unsafe {
            (
                element::Builders::at(
                    abs(builders.rva),
                    abs(builders.target.push_child_rva),
                    abs(builders.target.into_any_rva),
                )
                .with_text(abs(string.rva))
                .with_clicks(crate::hooks::click::Clicks::at(
                    abs(clicks.target.interactivity_rva),
                    abs(clicks.target.alloc_rva),
                )),
                switch::Switches::at(
                    abs(found.switch_row_rva),
                    abs(found.switch_label_rva),
                    abs(found.switch_into_any_rva),
                    switch_layout,
                ),
            )
        };
        // Layout and colours, apart: without them the page is a plain column that still works.
        let builders = match scan
            .element_styling()
            .and_then(|styling| Ok((styling, scan.element_layout()?)))
        {
            Ok((styling, _)) => {
                // SAFETY: each address is the unique match of that function's locator in this
                // image, and the style's layout was located in it.
                unsafe {
                    builders
                        .with_styling(element::Styling::at(
                            abs(styling.rva),
                            abs(styling.target.interactivity_rva),
                            abs(styling.target.default_style_rva),
                            abs(styling.target.alloc_rva),
                        ))
                        .with_layout()
                }
            }
            Err(e) => {
                log.log(&format!("settings page: unstyled ({e})"));
                builders
            }
        };
        let hook_log: crate::hooks::guard::LogFn =
            std::sync::Arc::new(|l: &str| Logger::from_env().log(l));
        let host = match crate::worker::settings_host_of_process() {
            Ok(host) => host,
            Err(e) => {
                log.log(&format!("settings page: off ({e})"));
                return false;
            }
        };
        // The client's text field, for the search and the text settings; without it they are
        // shown as text and the pages say they are read-only.
        // The text field's functions are the same on both checked builds apart from the size of the
        // search bar they build (`input::bar_len_for_build`); any other build stays read-only.
        let inputs = crate::hooks::input::bar_len_for_build(v.file_version.as_deref())
            .ok_or_else(|| "the search bar's size is not known on this build".to_owned())
            .and_then(|len| {
                scan.element_input()
                    .map(|input| (input, len))
                    .map_err(|e| e.to_string())
            });
        let builders = match inputs {
            // SAFETY: each address is the unique match of that function's locator in this image.
            Ok((input, bar_len)) => builders.with_inputs(unsafe {
                crate::hooks::input::Inputs::at(
                    abs(input.rva),
                    abs(input.target.bar_rva),
                    abs(input.target.into_any_rva),
                    abs(input.target.read_rva),
                    abs(input.target.value_rva),
                    abs(input.target.dealloc_rva),
                    bar_len,
                )
            }),
            Err(e) => {
                log.log(&format!("settings page: no text fields ({e})"));
                builders
            }
        };
        // Asking for frames lets a page's modal see Escape and notice the settings closed; the
        // notify function it sets up redraws the page after a click (0.9.3).
        let frames = match scan.frame_requests() {
            // SAFETY: each address is the unique match of that function's locator in this image.
            Ok(found) => Some(unsafe {
                crate::hooks::frames::Frames::at(
                    abs(found.rva),
                    abs(found.target.notify_rva),
                    found.target.callbacks,
                )
            }),
            Err(e) => {
                log.log(&format!(
                    "settings page: no frame requests ({e}): a click redraws only through the client"
                ));
                None
            }
        };
        let transitions =
            std::sync::Mutex::new(crate::ui::transitions::Transitions::new(frames.is_some()));
        // The modal joins the client's dismiss stack, so Escape closes it alone.
        let dismiss = match scan.dismiss_stack() {
            // SAFETY: each address is the unique match of its signature in this image.
            Ok((build, register)) => unsafe {
                crate::hooks::dismiss::Dismiss::at(
                    &crate::hooks::ProcessMemory,
                    abs(build),
                    abs(register),
                    settings_page::on_dismiss,
                )
            },
            Err(e) => {
                log.log(&format!("settings page: no dismiss stack ({e})"));
                None
            }
        };
        log.log(&format!(
            "settings page: dismiss stack {}",
            if dismiss.is_some() { "on" } else { "off" }
        ));
        let page = settings_page::Page {
            fields: std::sync::Mutex::default(),
            builders,
            switches,
            host: host.clone(),
            frames,
            escape: crate::hooks::modal::escape_down,
            dismiss,
            viewport: crate::hooks::modal::client_height,
            transitions,
        };
        // SAFETY: each address is the unique match of its signature in this image, and the
        // vtable is the one the row builder loads.
        let rows = unsafe {
            let function = |rva: u32| std::mem::transmute::<usize, element::Two>(abs(rva));
            settings_sidebar::Sidebar::new(
                &crate::hooks::ProcessMemory,
                settings_sidebar::Functions {
                    row: std::mem::transmute::<usize, settings_sidebar::RowFn>(abs(sidebar
                        .target
                        .row_rva)),
                    push: function(sidebar.target.push_rva),
                    push_grows: sidebar.target.push_grows,
                    clone_context: sidebar.target.clone_context_rva.map(function),
                    clone_weak: function(sidebar.target.clone_weak_rva),
                },
                abs(sidebar.target.row_vtable_rva),
                captures,
            )
        };
        let rows = match rows {
            Ok(rows) => rows,
            Err(e) => {
                log.log(&format!("settings page: off (sidebar: {e:?})"));
                return false;
            }
        };
        // The pane's title is a nicety: without it the header says "Developer" and the section
        // still works, so a miss logs its own line and nothing else.
        let title = scan.settings_title();
        let installed = match crate::hook::global().lock() {
            // SAFETY: the render, the list's function and every other function are unique matches
            // of their locators in this image. The render goes into the set first: left there by
            // a failure of the second, it does nothing, as nothing can select a page.
            Ok(mut set) => unsafe {
                use crate::hooks::diag::{self, Mode};
                for (name, mode) in [("sidebar", diag::sidebar()), ("render", diag::render())] {
                    if mode != Mode::On {
                        log.log(&format!("settings page: diagnostic, {name} hook {mode:?}"));
                    }
                }
                let render = if diag::render() == Mode::Off {
                    Ok(())
                } else {
                    settings_page::prepare(
                        &mut set,
                        abs(found.render_rva),
                        page_byte,
                        page,
                        hook_log.clone(),
                    )
                };
                let titled = match title {
                    Ok(t)
                        if check_entry(text, v.text_rva, abs(t.rva), t.rva, "settings header")
                            .and(check_entry(
                                text,
                                v.text_rva,
                                abs(t.target.title_rva),
                                t.target.title_rva,
                                "page title",
                            ))
                            .map_err(|e| log.log(&format!("settings title: off ({e})")))
                            .is_ok() =>
                    {
                        settings_title::prepare(
                            &mut set,
                            abs(t.rva),
                            abs(t.target.title_rva),
                            host.clone(),
                            hook_log.clone(),
                        )
                    }
                    Ok(_) => Ok(()),
                    Err(e) => {
                        log.log(&format!("settings title: off ({e})"));
                        Ok(())
                    }
                };
                render
                    .and(titled)
                    .and_then(|()| {
                        if diag::sidebar() == Mode::Off {
                            return Ok(());
                        }
                        if list_call {
                            settings_sidebar::prepare_list_call(rows, host, hook_log)
                        } else {
                            settings_sidebar::prepare(
                                &mut set,
                                abs(sidebar.rva),
                                rows,
                                host,
                                hook_log,
                            )
                        }
                    })
                    .and_then(|()| set.install_all())
                    // The list call is patched last, once the page it opens is hooked.
                    .and_then(|()| {
                        if list_call && diag::sidebar() != Mode::Off {
                            log.log(&format!(
                                "settings sidebar: list caught at the render's call (rva {:#x}), \
                                 the build inlines the list's function",
                                sidebar.rva
                            ));
                            settings_sidebar::redirect_list_call(abs(sidebar.rva))
                        } else {
                            Ok(())
                        }
                    })
            },
            Err(_) => {
                log.log("settings page: off (hook set poisoned)");
                return false;
            }
        };
        match installed {
            Ok(()) => {
                log.log("settings page: hooked (sidebar section, not yet live-tested)");
                true
            }
            Err(e) => {
                log.log(&format!("settings page: not installed ({e})"));
                false
            }
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (log, sigs, text, v);
        false
    }
}

/// The client behaviour patches the user switched on (2.3.20, AlwaysTrust). Each is located and
/// hooked on its own. Returns whether at least one is on.
fn install_behaviour_patches(
    log: &Logger,
    sigs: &[signatures::Signature],
    text: &[u8],
    v: &version::ClientVersion,
) -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        use crate::hooks::behaviour;
        use phoecord_transport::config::{Config, Paths};
        let paths = Paths::resolve();
        if !paths.config.is_file() {
            return false;
        }
        let wanted = match Config::load(&paths.config) {
            Ok(cfg) => behaviour::wanted(&cfg),
            Err(e) => {
                log.log(&format!(
                    "{}: off ({} not readable: {e:#})",
                    behaviour::ID,
                    paths.config.display()
                ));
                return false;
            }
        };
        if wanted.is_empty() {
            return false;
        }
        let scan = crate::hooks::found::Scan {
            sigs,
            text,
            text_rva: v.text_rva,
            image_len: image_len(),
            structural: structural(),
            build: v.file_version.as_deref().unwrap_or(""),
        };
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let Ok(mut set) = crate::hook::global().lock() else {
            log.log(&format!("{}: off (hook set poisoned)", behaviour::ID));
            return false;
        };
        let mut on = Vec::new();
        for patch in wanted {
            let name = patch.setting();
            let prepared = match patch.locate(&scan) {
                // SAFETY: the target is the unique match of this patch's locator in this image.
                Ok(rva) => unsafe { behaviour::prepare(&mut set, patch, base + rva as usize) }
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            match prepared {
                Ok(()) => on.push(name),
                Err(e) => log.log(&format!("{}: {name} off ({e})", behaviour::ID)),
            }
        }
        if on.is_empty() {
            return false;
        }
        match set.install_all() {
            Ok(()) => {
                log.log(&format!("{}: patched ({})", behaviour::ID, on.join(", ")));
                true
            }
            Err(e) => {
                log.log(&format!("{}: not installed ({e})", behaviour::ID));
                false
            }
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (log, sigs, text, v);
        false
    }
}

/// The 2.4.23 plugins' client patches ([`crate::hooks::tweaks`]) the user switched on, each from
/// the structural locators and each on its own. Returns whether at least one is in place.
fn install_tweaks(log: &Logger) -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        use crate::hooks::tweaks;
        use phoecord_transport::config::{Config, Paths};
        let paths = Paths::resolve();
        if !paths.config.is_file() {
            return false;
        }
        let wanted = match Config::load(&paths.config) {
            Ok(cfg) => tweaks::wanted(&cfg),
            Err(e) => {
                log.log(&format!(
                    "tweaks: off ({} not readable: {e:#})",
                    paths.config.display()
                ));
                return false;
            }
        };
        if wanted.is_empty() {
            return false;
        }
        let Some(found) = structural().map(|s| &s.targets.tweaks) else {
            for s in wanted {
                log.log(&format!(
                    "{}: {} off (no structural locators on this build)",
                    s.plugin(),
                    s.label()
                ));
            }
            return false;
        };
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let image = base..base + image_len() as usize;
        let mut on = false;
        for s in wanted {
            let applied = s.patches(found).and_then(|patches| {
                // SAFETY: as below, `patches` are what the locators found on this build.
                if unsafe { tweaks::trace(s, image.clone(), base, &patches) } {
                    return Ok(patches);
                }
                // SAFETY: as below; nothing is written, only read.
                unsafe { tweaks::verify(image.clone(), base, &patches) }
                    .map_err(|e| e.to_string())?;
                for patch in &patches {
                    // SAFETY: `image` is the host exe's mapped range from `base`, and `patch` is
                    // what the structural locators found on this build; `apply` checks the
                    // bytes first.
                    unsafe { tweaks::apply(image.clone(), base, patch) }
                        .map_err(|e| e.to_string())?;
                }
                Ok(patches)
            });
            match applied {
                Ok(patches) => {
                    on = true;
                    if s == tweaks::Switch::ComposerGift {
                        crate::hooks::chat_bar::GIFT_HIDDEN
                            .store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    let sites: Vec<String> =
                        patches.iter().map(|p| format!("{:#x}", p.site)).collect();
                    log.log(&format!(
                        "{}: {} on (rva {})",
                        s.plugin(),
                        s.label(),
                        sites.join(", ")
                    ));
                }
                Err(e) => log.log(&format!("{}: {} off ({e})", s.plugin(), s.label())),
            }
        }
        on
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = log;
        false
    }
}

/// NoAccidentalCalls (2.4.23), if the user switched it on, from the structural `call_buttons`
/// target. Returns whether it is in place.
fn install_no_accidental_calls(log: &Logger) -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        use crate::hooks::calls;
        use phoecord_transport::config::{Config, Paths};
        let id = calls::ID;
        let paths = Paths::resolve();
        if !paths.config.is_file() {
            return false;
        }
        if !Config::load(&paths.config).is_ok_and(|cfg| calls::wanted(&cfg)) {
            return false;
        }
        let Some(found) = structural().map(|s| &s.targets.calls) else {
            log.log(&format!("{id}: off (no structural locators on this build)"));
            return false;
        };
        let target = match found {
            Ok(c) => c,
            Err(e) => {
                log.log(&format!("{id}: off ({e})"));
                return false;
            }
        };
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let installed = match crate::hook::global().lock() {
            // SAFETY: the target is the unique match of its locator in this image.
            Ok(mut set) => unsafe { calls::prepare(&mut set, base + target.func, target.video) }
                .and_then(|()| set.install_all()),
            Err(_) => {
                log.log(&format!("{id}: off (hook set poisoned)"));
                return false;
            }
        };
        match installed {
            Ok(()) => {
                log.log(&format!("{id}: patched"));
                true
            }
            Err(e) => {
                log.log(&format!("{id}: not installed ({e})"));
                false
            }
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = log;
        false
    }
}

/// The frame scripts of the built-in plugins that are on: added to every web view the client
/// creates. Returns whether the hook is in place or waits for the WebView2 runtime to load.
fn install_frame_scripts(log: &Logger) -> bool {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        use crate::hooks::frame_scripts;
        let Some((ready, refused)) = frame_scripts::configured() else {
            return false;
        };
        for why in refused {
            log.log(&format!("frame_scripts: refused ({why})"));
        }
        frame_scripts::install(&ready, &|line| log.log(line))
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let _ = log;
        false
    }
}

/// GifPaste, if the user switched it on, from the structural `gif_send` target. Returns whether it
/// is in place.
fn install_gif_paste(log: &Logger) -> bool {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        use crate::hooks::gif_paste;
        use phoecord_transport::config::{Config, Paths};
        let id = gif_paste::ID;
        let Ok(cfg) = Config::load(&Paths::resolve().config) else {
            return false;
        };
        if !cfg.is_enabled(id) {
            return false;
        }
        let send = match structural().map(|s| &s.targets.gif_send) {
            Some(Ok(v)) => *v,
            Some(Err(e)) => {
                log.log(&format!("{id}: off ({e})"));
                return false;
            }
            None => {
                log.log(&format!("{id}: off (no structural locators on this build)"));
                return false;
            }
        };
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let installed = match crate::hook::global().lock() {
            // SAFETY: the target is the unique match of its locator in this image.
            Ok(mut set) => unsafe { gif_paste::prepare(&mut set, base + send) }
                .and_then(|()| set.install_all()),
            Err(_) => {
                log.log(&format!("{id}: off (hook set poisoned)"));
                return false;
            }
        };
        match installed {
            Ok(()) => {
                log.log(&format!("{id}: the picker's GIFs go to the message box"));
                true
            }
            Err(e) => {
                log.log(&format!("{id}: not installed ({e})"));
                false
            }
        }
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let _ = log;
        false
    }
}

/// BetterGifPicker, if the user switched it on, from the structural `gif picker start` layout: the
/// detour over the picker's constructor that sets its mode byte to favourites. A miss, or a site
/// the detour cannot take, turns off this plugin alone. Returns whether it is in place.
fn install_gif_picker_start(log: &Logger) -> bool {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        use crate::hooks::gif_picker_start;
        use phoecord_transport::config::{Config, Paths};
        let id = gif_picker_start::ID;
        let Ok(cfg) = Config::load(&Paths::resolve().config) else {
            return false;
        };
        if !cfg.is_enabled(id) || crate::hooks::skip::skipped("gif_picker_start") {
            return false;
        }
        let found = match crate::structural::layouts().map(|l| &l.gif_picker_start) {
            Some(Ok(v)) => *v,
            Some(Err(e)) => {
                log.log(&format!("{id}: off ({e})"));
                return false;
            }
            None => {
                log.log(&format!("{id}: off (no structural locators on this build)"));
                return false;
            }
        };
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let installed = match crate::hook::global().lock() {
            // SAFETY: the target is the unique match of its locator in this image, and the mode
            // byte comes from the picker's own render.
            Ok(mut set) => unsafe {
                gif_picker_start::prepare(&mut set, base + found.new, found.mode, found.favorites)
            }
            .and_then(|()| set.install_all()),
            Err(_) => {
                log.log(&format!("{id}: off (hook set poisoned)"));
                return false;
            }
        };
        match installed {
            Ok(()) => {
                log.log(&format!(
                    "{id}: on (GifPicker::new rva {:#x}, mode byte +{:#x}, favorites {})",
                    found.new, found.mode, found.favorites
                ));
                true
            }
            Err(e) => {
                log.log(&format!("{id}: not installed ({e})"));
                false
            }
        }
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let _ = log;
        false
    }
}

/// CtrlEnterSend (P.87) and ComposerSelect (P.88), if the user switched either on, from the
/// structural `ctrl_enter` targets: all four hooks or none, shared by both. ComposerSelect also
/// needs the `text_selection` layout and the client's allocator; without them it stays off and
/// CtrlEnterSend is installed alone. Returns whether the hooks are in place.
fn install_ctrl_enter_send(
    log: &Logger,
    sigs: &[signatures::Signature],
    text: &[u8],
    v: &version::ClientVersion,
) -> bool {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        use crate::hooks::{ctrl_enter, line_select};
        use phoecord_transport::config::{Config, Paths};
        let Ok(cfg) = Config::load(&Paths::resolve().config) else {
            return false;
        };
        let enter = cfg.is_enabled(ctrl_enter::ID);
        let select_on = cfg.is_enabled(line_select::ID);
        if !enter && !select_on {
            return false;
        }
        let ids = match (enter, select_on) {
            (true, true) => format!("{}, {}", ctrl_enter::ID, line_select::ID),
            (true, false) => ctrl_enter::ID.to_owned(),
            _ => line_select::ID.to_owned(),
        };
        let found = match structural().map(|s| &s.targets.ctrl_enter) {
            Some(Ok(v)) => *v,
            Some(Err(e)) => {
                log.log(&format!("{ids}: off ({e})"));
                return false;
            }
            None => {
                log.log(&format!(
                    "{ids}: off (no structural locators on this build)"
                ));
                return false;
            }
        };
        if found.bar {
            // The button row's render is wrapped by the chat bar's hooks already; a second
            // detour on it is not made.
            log.log(&format!(
                "{ids}: off (this build draws the message box in the button row's render)"
            ));
            return false;
        }
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let select = if select_on {
            let id = line_select::ID;
            let scan = crate::hooks::found::Scan {
                sigs,
                text,
                text_rva: v.text_rva,
                image_len: image_len(),
                structural: structural(),
                build: v.file_version.as_deref().unwrap_or(""),
            };
            let layout = match structural().map(|s| &s.targets.text_selection) {
                Some(Ok(l)) => Ok(*l),
                Some(Err(e)) => Err(e.clone()),
                None => Err("no structural locators on this build".to_owned()),
            };
            let image = crate::hooks::input_handler::image_range();
            // QuickReply declares Ctrl+Up/Down: while it is on they stay its keys.
            let quick_reply = cfg.is_enabled("quick_reply");
            if quick_reply {
                log.log(&format!(
                    "{id}: Ctrl+Up/Down are left to QuickReply (on); only Ctrl+Shift+Up/Down are taken"
                ));
            }
            // The key-down's layout, checked against the client's own destructor: the keys
            // sent are copies of it, so anything unsure leaves ComposerSelect off.
            let none = line_select::key_char_none(
                &crate::hooks::detour::ProcessMemory,
                base + found.drop_event,
                found.key_down.key,
                found.key_down.key_char,
            );
            match (layout, scan.allocator(), image, none) {
                (Ok(layout), Ok(allocator), Some(image), Ok(key_char_none)) => {
                    log.log(&format!(
                        "{id}: key-down checked (key +{:#x}, key_char +{:#x}, None {key_char_none:#x})",
                        found.key_down.key, found.key_down.key_char
                    ));
                    Some(line_select::Setup {
                        layout,
                        whole: cfg
                            .plugins
                            .get(id)
                            .and_then(|t| t.get(line_select::WHOLE_TEXT))
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false),
                        moves: !quick_reply,
                        alloc: base + allocator.rva as usize,
                        drop_event: base + found.drop_event,
                        image,
                        key_char_none,
                        log: std::sync::Arc::new(|l: &str| Logger::from_env().log(l)),
                    })
                }
                (_, _, _, Err(e)) => {
                    log.log(&format!(
                        "{id}: off (the key-down's layout does not match its destructor: {e})"
                    ));
                    None
                }
                (Err(e), _, _, _) => {
                    log.log(&format!("{id}: off (the editor's selection: {e})"));
                    None
                }
                (_, Err(e), _, _) => {
                    log.log(&format!("{id}: off (no allocator: {e})"));
                    None
                }
                (_, _, None, _) => {
                    log.log(&format!("{id}: off (no image range)"));
                    None
                }
            }
        } else {
            None
        };
        let selects = select.is_some();
        if !enter && !selects {
            return false;
        }
        let installed = match crate::hook::global().lock() {
            // SAFETY: the targets are the unique matches of their locators in this image; the
            // allocator shim and the key-down destructor are the client's own.
            Ok(mut set) => unsafe { ctrl_enter::prepare(&mut set, base, &found, enter, select) }
                .and_then(|()| set.install_all()),
            Err(_) => {
                log.log(&format!("{ids}: off (hook set poisoned)"));
                return false;
            }
        };
        match installed {
            Ok(()) => {
                if enter {
                    log.log(&format!(
                        "{}: Enter starts a new line and Ctrl+Enter sends in the message box",
                        ctrl_enter::ID
                    ));
                }
                if selects {
                    log.log(&format!(
                        "{}: Ctrl+Shift+Up/Down extend the selection and Ctrl+Up/Down move the caret by paragraph in the message box",
                        line_select::ID
                    ));
                }
                true
            }
            Err(e) => {
                log.log(&format!("{ids}: not installed ({e})"));
                false
            }
        }
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let _ = (log, sigs, text, v);
        false
    }
}

/// VoiceChatDoubleClick (P.74), if the user switched it on, from the structural `voice_join`
/// target: the voice channel join a sidebar click reaches. Returns whether it is in place.
fn install_voice_join(log: &Logger) -> bool {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        use crate::hooks::voice_join;
        use phoecord_transport::config::{Config, Paths};
        let id = voice_join::ID;
        let paths = Paths::resolve();
        let Ok(cfg) = Config::load(&paths.config) else {
            return false;
        };
        if !voice_join::wanted(&cfg) {
            return false;
        }
        let Some(found) = structural().map(|s| &s.targets.voice_join) else {
            log.log(&format!("{id}: off (no structural locators on this build)"));
            return false;
        };
        let found = match found {
            Ok(v) => v,
            Err(e) => {
                log.log(&format!("{id}: off ({e})"));
                return false;
            }
        };
        if found.joins.is_empty() || found.joins.len() > 4 || found.channel_arg >= 6 {
            log.log(&format!(
                "{id}: off ({} joins with the channel at argument {} do not fit the detours)",
                found.joins.len(),
                found.channel_arg
            ));
            return false;
        }
        let window = voice_join::window(&cfg);
        let hint = voice_join::show_hint(&cfg).then(|| {
            let tr = phoecord_i18n::Localizer::new(&crate::ui::settings::language(&cfg));
            (
                tr.t("voice-double-click-hint-title"),
                tr.t("voice-double-click-hint"),
            )
        });
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let targets: Vec<usize> = found.joins.iter().map(|rva| base + rva).collect();
        let installed = match crate::hook::global().lock() {
            // SAFETY: the targets are the joins the locator found in this image, with the
            // channel id at `channel_arg`.
            Ok(mut set) => {
                unsafe { voice_join::prepare(&mut set, &targets, found.channel_arg, window, hint) }
                    .and_then(|()| set.install_all())
            }
            Err(_) => {
                log.log(&format!("{id}: off (hook set poisoned)"));
                return false;
            }
        };
        match installed {
            Ok(()) => {
                log.log(&format!(
                    "{id}: hooked {} join(s), window {} ms",
                    targets.len(),
                    window.as_millis()
                ));
                true
            }
            Err(e) => {
                log.log(&format!("{id}: not installed ({e})"));
                false
            }
        }
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let _ = log;
        false
    }
}

/// Builds PlainFolderIcon's detour crashes: 2.0.x (live 2026-12-13, Stable 2.0.101321).
#[cfg_attr(not(all(windows, target_arch = "x86_64")), allow(dead_code))]
fn crashes_on(file_version: Option<&str>) -> bool {
    file_version.is_some_and(|v| v.starts_with("2."))
}

/// PlainFolderIcon (P.67), if the user switched it on, from the structural `folder_grid` target.
/// Returns whether it is in place.
fn install_plain_folder_icon(log: &Logger, file_version: Option<&str>) -> bool {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        use crate::hooks::plain_folder_icon;
        use phoecord_transport::config::{Config, Paths};
        let id = plain_folder_icon::ID;
        // Live 2026-12-13 on Stable 2.0.101321: with the detour on, Discord exits about a
        // second after start (0xC0000409, fail-fast). The grid was only checked on 0.1.0.2498.
        // Kept off on 2.0.x until the detour is fixed there.
        if crashes_on(file_version) {
            if Paths::resolve().config.is_file()
                && Config::load(&Paths::resolve().config)
                    .is_ok_and(|cfg| plain_folder_icon::wanted(&cfg))
            {
                log.log(&format!(
                    "{id}: off (it crashes Discord {} at start; fix pending)",
                    file_version.unwrap_or("2.0.x")
                ));
            }
            return false;
        }
        let paths = Paths::resolve();
        if !paths.config.is_file() {
            return false;
        }
        if !Config::load(&paths.config).is_ok_and(|cfg| plain_folder_icon::wanted(&cfg)) {
            return false;
        }
        let Some(found) = structural().map(|s| &s.targets.folder_grid) else {
            log.log(&format!("{id}: off (no structural locators on this build)"));
            return false;
        };
        let g = match found {
            Ok(v) => *v,
            Err(e) => {
                log.log(&format!("{id}: off ({e})"));
                return false;
            }
        };
        let layout = plain_folder_icon::Layout {
            mask_size: g.mask_size,
            layer_size: g.layout.size,
            fields: g.layout.fields,
            image: g.layout.image,
            takes_name: g.takes_name,
        };
        if let Some(why) = layout.unfit() {
            log.log(&format!("{id}: off ({why})"));
            return false;
        }
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let fns = plain_folder_icon::Fns {
            layer: base + g.layer,
            source: base + g.source,
        };
        let installed = match crate::hook::global().lock() {
            // SAFETY: the grid, `BlobMask::layer` and `ImageSource::from` are the unique matches
            // of the structural locator in this image, checked for Win64's arguments, and the
            // layout is what it read for them (and fits the detour's buffers, above).
            Ok(mut set) => {
                unsafe { plain_folder_icon::prepare(&mut set, base + g.grid, fns, layout) }
                    .and_then(|()| set.install_all())
            }
            Err(_) => {
                log.log(&format!("{id}: off (hook set poisoned)"));
                return false;
            }
        };
        match installed {
            Ok(()) => {
                log.log(&format!(
                    "{id}: patched (mask {:#x}, layer {:#x}, fields +{:#x}, name {})",
                    g.mask_size, g.layout.size, g.layout.fields, g.takes_name
                ));
                true
            }
            Err(e) => {
                log.log(&format!("{id}: not installed ({e})"));
                false
            }
        }
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let _ = (log, file_version);
        false
    }
}

/// NoSystemBadge (P.64), if the user switched it on, from the structural `taskbar_overlay` and
/// `tray_icon` targets: each part goes on where its target is found. Returns whether any is in
/// place.
fn install_no_system_badge(log: &Logger) -> bool {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        use crate::hooks::no_system_badge::{self, Tray};
        use phoecord_transport::config::{Config, Paths};
        let id = no_system_badge::ID;
        let paths = Paths::resolve();
        if !paths.config.is_file()
            || !Config::load(&paths.config).is_ok_and(|cfg| no_system_badge::wanted(&cfg))
        {
            return false;
        }
        let Some(targets) = structural().map(|s| &s.targets) else {
            log.log(&format!("{id}: off (no structural locators on this build)"));
            return false;
        };
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let overlay = match &targets.taskbar_overlay {
            Ok(rva) => Some(base + rva),
            Err(e) => {
                log.log(&format!("{id}: taskbar badge left ({e})"));
                None
            }
        };
        let tray = match &targets.tray_icon {
            Ok(t) => Some(Tray {
                picker: base + t.picker,
                unread: t.unread,
                plain: t.plain,
            }),
            Err(e) => {
                log.log(&format!("{id}: tray picture left ({e})"));
                None
            }
        };
        if overlay.is_none() && tray.is_none() {
            log.log(&format!("{id}: off (neither part is found on this build)"));
            return false;
        }
        let installed = match crate::hook::global().lock() {
            // SAFETY: the overlay wrapper and the tray picker are the unique matches of the
            // structural locator in this image, the picker checked for reading its state in `dl`.
            Ok(mut set) => unsafe { no_system_badge::prepare(&mut set, overlay, tray) }
                .and_then(|()| set.install_all()),
            Err(_) => {
                log.log(&format!("{id}: off (hook set poisoned)"));
                return false;
            }
        };
        match installed {
            Ok(()) => {
                log.log(&format!(
                    "{id}: patched (taskbar badge {}, tray picture {})",
                    if overlay.is_some() { "off" } else { "left" },
                    tray.map_or_else(
                        || "left".to_owned(),
                        |t| format!("state {} drawn as {}", t.unread, t.plain)
                    )
                ));
                true
            }
            Err(e) => {
                log.log(&format!("{id}: not installed ({e})"));
                false
            }
        }
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let _ = log;
        false
    }
}

/// NoMosaic (2.4.15), if the user switched it on, from the structural `mosaic` target. Returns
/// whether it is in place.
fn install_no_mosaic(log: &Logger) -> bool {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        use crate::hooks::no_mosaic;
        use phoecord_transport::config::{Config, Paths};
        let id = no_mosaic::ID;
        let paths = Paths::resolve();
        if !paths.config.is_file() {
            return false;
        }
        if !Config::load(&paths.config).is_ok_and(|cfg| no_mosaic::wanted(&cfg)) {
            return false;
        }
        let Some(found) = structural().map(|s| &s.targets.mosaic) else {
            log.log(&format!("{id}: off (no structural locators on this build)"));
            return false;
        };
        let m = match found {
            Ok(v) => *v,
            Err(e) => {
                log.log(&format!("{id}: off ({e})"));
                return false;
            }
        };
        let layout = no_mosaic::Layout {
            items_ptr: m.items_ptr,
            items_len: m.items_len,
            stride: m.stride,
        };
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let installed = match crate::hook::global().lock() {
            // SAFETY: the mosaic function and its child function are the unique matches of the
            // structural locator in this image, and the layout is what it read for them.
            Ok(mut set) => {
                unsafe { no_mosaic::prepare(&mut set, base + m.func, base + m.child, layout) }
                    .and_then(|()| set.install_all())
            }
            Err(_) => {
                log.log(&format!("{id}: off (hook set poisoned)"));
                return false;
            }
        };
        match installed {
            Ok(()) => {
                log.log(&format!(
                    "{id}: patched (items +{:#x}/+{:#x}, stride {:#x})",
                    m.items_ptr, m.items_len, m.stride
                ));
                true
            }
            Err(e) => {
                log.log(&format!("{id}: not installed ({e})"));
                false
            }
        }
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let _ = log;
        false
    }
}

/// ViewIcons' copy and save in the media viewer's avatars (P.1), if the user switched the
/// plugin on, from the structural `avatar_viewer` target. Returns whether it is in place.
fn install_avatar_viewer(log: &Logger) -> bool {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        use crate::hooks::avatar_viewer;
        use phoecord_transport::config::{Config, Paths};
        let id = "view_icons viewer";
        let paths = Paths::resolve();
        if !paths.config.is_file() {
            return false;
        }
        if !Config::load(&paths.config).is_ok_and(|cfg| avatar_viewer::wanted(&cfg)) {
            return false;
        }
        let Some(found) = structural().map(|s| &s.targets.avatar_viewer) else {
            log.log(&format!("{id}: off (no structural locators on this build)"));
            return false;
        };
        let v = match found {
            Ok(v) => *v,
            Err(e) => {
                log.log(&format!("{id}: off ({e})"));
                return false;
            }
        };
        let layout = avatar_viewer::Layout {
            items: v.items,
            hide_options: v.hide_options,
            copy: v.copy,
            save: v.save,
        };
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let installed = match crate::hook::global().lock() {
            // SAFETY: the builder is the unique match of the structural locator in this image,
            // and the layout is what it read for the `ViewerStart` it builds.
            Ok(mut set) => unsafe { avatar_viewer::prepare(&mut set, base + v.build, layout) }
                .and_then(|()| set.install_all()),
            Err(_) => {
                log.log(&format!("{id}: off (hook set poisoned)"));
                return false;
            }
        };
        match installed {
            Ok(()) => {
                log.log(&format!(
                    "{id}: patched (items +{:#x}, hide options +{:#x}, copy +{:#x}, save +{:#x})",
                    v.items, v.hide_options, v.copy, v.save
                ));
                true
            }
            Err(e) => {
                log.log(&format!("{id}: not installed ({e})"));
                false
            }
        }
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let _ = log;
        false
    }
}

/// NoUnblockToJump (2.3.20), if the user switched it on. Returns whether it is.
fn install_no_unblock_to_jump(
    log: &Logger,
    sigs: &[signatures::Signature],
    text: &[u8],
    v: &version::ClientVersion,
) -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        use crate::hooks::behaviour;
        use phoecord_transport::config::{Config, Paths};
        let id = behaviour::NO_UNBLOCK_ID;
        let paths = Paths::resolve();
        if !paths.config.is_file() {
            return false;
        }
        // An unreadable config is already reported by the patches before this one.
        if !Config::load(&paths.config).is_ok_and(|cfg| behaviour::jump_wanted(&cfg)) {
            return false;
        }
        let scan = crate::hooks::found::Scan {
            sigs,
            text,
            text_rva: v.text_rva,
            image_len: image_len(),
            structural: structural(),
            build: v.file_version.as_deref().unwrap_or(""),
        };
        let rva = match scan.jump_rejection() {
            Ok(found) => found.rva,
            Err(e) => {
                log.log(&format!("{id}: off ({e})"));
                return false;
            }
        };
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let installed = match crate::hook::global().lock() {
            // SAFETY: the target is the unique match of its locator in this image.
            Ok(mut set) => unsafe { behaviour::prepare_jump(&mut set, base + rva as usize) }
                .and_then(|()| set.install_all()),
            Err(_) => {
                log.log(&format!("{id}: off (hook set poisoned)"));
                return false;
            }
        };
        match installed {
            Ok(()) => {
                log.log(&format!("{id}: patched"));
                true
            }
            Err(e) => {
                log.log(&format!("{id}: not installed ({e})"));
                false
            }
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (log, sigs, text, v);
        false
    }
}

/// MessageLogger's edit-last patch (2.4.11), if MessageLogger is on: the Up arrow skips the
/// messages it keeps after their deletion. Returns whether it is installed.
fn install_edit_last_patch(
    log: &Logger,
    sigs: &[signatures::Signature],
    text: &[u8],
    v: &version::ClientVersion,
) -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        use crate::hooks::deleted_messages;
        use phoecord_transport::config::{Config, Paths};
        let id = "message_logger";
        let paths = Paths::resolve();
        if !paths.config.is_file() {
            return false;
        }
        // An unreadable config is already reported by the patches before this one.
        if !Config::load(&paths.config).is_ok_and(|cfg| cfg.is_enabled(id)) {
            return false;
        }
        let scan = crate::hooks::found::Scan {
            sigs,
            text,
            text_rva: v.text_rva,
            image_len: image_len(),
            structural: structural(),
            build: v.file_version.as_deref().unwrap_or(""),
        };
        let rva = match scan.last_editable_pick() {
            Ok(found) => found.rva,
            Err(e) => {
                log.log(&format!("{id}: edit-last patch off ({e})"));
                return false;
            }
        };
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let installed = match crate::hook::global().lock() {
            // SAFETY: the target is the unique match of its locator in this image.
            Ok(mut set) => {
                unsafe { deleted_messages::prepare_edit_last(&mut set, base + rva as usize) }
                    .and_then(|()| set.install_all())
            }
            Err(_) => {
                log.log(&format!("{id}: edit-last patch off (hook set poisoned)"));
                return false;
            }
        };
        match installed {
            Ok(()) => {
                log.log(&format!("{id}: edit-last patched"));
                true
            }
            Err(e) => {
                log.log(&format!("{id}: edit-last patch not installed ({e})"));
                false
            }
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (log, sigs, text, v);
        false
    }
}

/// MessageLogger's `+:emoji:` patch (2.4.11), if MessageLogger is on: the command reacts to the
/// newest live message instead of one kept after its deletion. Returns whether it is installed.
fn install_emoji_command_patch(
    log: &Logger,
    sigs: &[signatures::Signature],
    text: &[u8],
    v: &version::ClientVersion,
) -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        use crate::hooks::deleted_messages;
        use phoecord_transport::config::{Config, Paths};
        let id = "message_logger";
        let paths = Paths::resolve();
        if !paths.config.is_file() {
            return false;
        }
        if !Config::load(&paths.config).is_ok_and(|cfg| cfg.is_enabled(id)) {
            return false;
        }
        let scan = crate::hooks::found::Scan {
            sigs,
            text,
            text_rva: v.text_rva,
            image_len: image_len(),
            structural: structural(),
            build: v.file_version.as_deref().unwrap_or(""),
        };
        let found = match scan.emoji_command() {
            Ok(found) => found,
            Err(e) => {
                log.log(&format!("{id}: +:emoji: patch off ({e})"));
                return false;
            }
        };
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let installed = match crate::hook::global().lock() {
            // SAFETY: both targets are the unique matches of their locators in this image.
            Ok(mut set) => unsafe {
                deleted_messages::prepare_emoji_command(
                    &mut set,
                    base + found.target.command_step_rva as usize,
                    found.target.twin_step_rva.map(|rva| base + rva as usize),
                    base + found.rva as usize,
                )
            }
            .and_then(|()| set.install_all()),
            Err(_) => {
                log.log(&format!("{id}: +:emoji: patch off (hook set poisoned)"));
                return false;
            }
        };
        match installed {
            Ok(()) => {
                log.log(&format!("{id}: +:emoji: patched"));
                true
            }
            Err(e) => {
                log.log(&format!("{id}: +:emoji: patch not installed ({e})"));
                false
            }
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (log, sigs, text, v);
        false
    }
}

/// ShowAllMessageButtons (2.3.20), if the user switched it on. Returns whether it is.
fn install_show_all_message_buttons(
    log: &Logger,
    sigs: &[signatures::Signature],
    text: &[u8],
    v: &version::ClientVersion,
) -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        use crate::hooks::behaviour;
        let Some(shift_at) = behaviour::shift_offset_for_build(v.file_version.as_deref()) else {
            log.log(&format!(
                "show all message buttons: off (the Shift byte of build {} is not known, 2.5.1)",
                v.file_version.as_deref().unwrap_or("unknown")
            ));
            return false;
        };
        use phoecord_transport::config::{Config, Paths};
        let id = behaviour::SHOW_BUTTONS_ID;
        let paths = Paths::resolve();
        if !paths.config.is_file() {
            return false;
        }
        // An unreadable config is already reported by the patches before this one.
        if !Config::load(&paths.config).is_ok_and(|cfg| behaviour::show_buttons_wanted(&cfg)) {
            return false;
        }
        let scan = crate::hooks::found::Scan {
            sigs,
            text,
            text_rva: v.text_rva,
            image_len: image_len(),
            structural: structural(),
            build: v.file_version.as_deref().unwrap_or(""),
        };
        let rva = match scan.modifier_update() {
            Ok(found) => found.rva,
            Err(e) => {
                log.log(&format!("{id}: off ({e})"));
                return false;
            }
        };
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let installed = match crate::hook::global().lock() {
            // SAFETY: the target is the unique match of its locator in this image.
            Ok(mut set) => {
                unsafe { behaviour::prepare_show_buttons(&mut set, base + rva as usize, shift_at) }
                    .and_then(|()| set.install_all())
            }
            Err(_) => {
                log.log(&format!("{id}: off (hook set poisoned)"));
                return false;
            }
        };
        match installed {
            Ok(()) => {
                log.log(&format!("{id}: patched"));
                true
            }
            Err(e) => {
                log.log(&format!("{id}: not installed ({e})"));
                false
            }
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (log, sigs, text, v);
        false
    }
}

/// MentionAvatars (P.36), if the user switched it on, from the structural `mention_avatars`
/// target and the client's allocator. Returns whether it is in place.
fn install_mention_avatars(
    log: &Logger,
    sigs: &[signatures::Signature],
    text: &[u8],
    v: &version::ClientVersion,
) -> bool {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        use crate::hooks::mention_avatars;
        use phoecord_plugins::mention_avatars::shared_avatars;
        use phoecord_transport::config::{Config, Paths};
        let id = mention_avatars::ID;
        let paths = Paths::resolve();
        if !paths.config.is_file() {
            return false;
        }
        if !Config::load(&paths.config).is_ok_and(|cfg| mention_avatars::wanted(&cfg)) {
            return false;
        }
        let Some(found) = structural().map(|s| &s.targets.mention_avatars) else {
            log.log(&format!("{id}: off (no structural locators on this build)"));
            return false;
        };
        let m = match found {
            Ok(m) => *m,
            Err(e) => {
                log.log(&format!("{id}: off ({e})"));
                return false;
            }
        };
        let scan = crate::hooks::found::Scan {
            sigs,
            text,
            text_rva: v.text_rva,
            image_len: image_len(),
            structural: structural(),
            build: v.file_version.as_deref().unwrap_or(""),
        };
        let allocator = match scan.allocator() {
            Ok(found) => found,
            Err(e) => {
                log.log(&format!("{id}: off (no allocator: {e})"));
                return false;
            }
        };
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let fns = mention_avatars::Fns {
            inline: base + m.inline_push,
            allocator: (
                base + allocator.rva as usize,
                base + allocator.target.dealloc_rva as usize,
            ),
        };
        let model = shared_avatars();
        let hook_log: crate::hooks::guard::LogFn =
            std::sync::Arc::new(|l: &str| Logger::from_env().log(l));
        if !mention_avatars::attach(fns, model.clone(), hook_log) {
            return false;
        }
        let installed = match crate::hook::global().lock() {
            // SAFETY: `attach` has the inline push and the allocator; the run push and the emoji
            // URL are the unique matches of the structural locator in this image, checked for
            // their arguments.
            Ok(mut set) => {
                unsafe { mention_avatars::prepare(&mut set, base + m.run_push, base + m.emoji_url) }
                    .and_then(|()| set.install_all())
            }
            Err(_) => {
                log.log(&format!("{id}: off (hook set poisoned)"));
                return false;
            }
        };
        match installed {
            Ok(()) => {
                model.mark_hooked();
                log.log(&format!(
                    "{id}: patched (run push {:#x}, {} user runs, inline push {:#x}, emoji URL \
                     {:#x})",
                    m.run_push, m.user_runs, m.inline_push, m.emoji_url
                ));
                true
            }
            Err(e) => {
                log.log(&format!("{id}: not installed ({e})"));
                false
            }
        }
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let _ = (log, sigs, text, v);
        false
    }
}

/// The picture URL hook (2.3.8), if `config.toml` switches it on and names pictures, or switches
/// on USRBG or Decor (3.2.7), which fill it later. Each
/// builder is located and hooked on its own. Returns whether at least one is on.
fn install_picture_hook(
    log: &Logger,
    sigs: &[signatures::Signature],
    text: &[u8],
    v: &version::ClientVersion,
) -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        use crate::hooks::cdn;
        use phoecord_plugins::picture_overrides::shared_pictures;
        use phoecord_transport::config::{Config, Paths};
        let paths = Paths::resolve();
        if !paths.config.is_file() {
            return false;
        }
        // An unreadable config is already reported by the patches before this one.
        let Ok(cfg) = Config::load(&paths.config) else {
            return false;
        };
        if !cdn::wanted(&cfg) {
            return false;
        }
        let model = shared_pictures();
        // A switched-off `[plugins.picture_hook]` keeps its pictures out even when USRBG or
        // Decor installs the hook (`fill` checks it too).
        let filled = if cfg.is_enabled(cdn::ID) {
            cdn::fill(&cfg, &model)
        } else {
            cdn::Filled::default()
        };
        if filled.refused > 0 {
            log.log(&format!(
                "{}: {} entries refused (a banner needs a user id, every picture an https URL)",
                cdn::ID,
                filled.refused
            ));
        }
        // USRBG and Decor fill the model later, from their databases. AlwaysAnimate (P.46)
        // needs the hook without any picture to swap.
        let animate = cfg.is_enabled(cdn::ANIMATE_PLUGIN);
        let swap = !model.is_empty() || cdn::plugins_on(&cfg);
        if !swap && !animate {
            log.log(&format!("{}: off (no pictures to show)", cdn::ID));
            return false;
        }
        let scan = crate::hooks::found::Scan {
            sigs,
            text,
            text_rva: v.text_rva,
            image_len: image_len(),
            structural: structural(),
            build: v.file_version.as_deref().unwrap_or(""),
        };
        let allocator = match scan.allocator() {
            Ok(found) => found,
            Err(e) => {
                log.log(&format!("{}: off ({e})", cdn::ID));
                return false;
            }
        };
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let shims = (
            base + allocator.rva as usize,
            base + allocator.target.dealloc_rva as usize,
        );
        let hook_log: crate::hooks::guard::LogFn =
            std::sync::Arc::new(|l: &str| Logger::from_env().log(l));
        if !cdn::attach(shims, model.clone(), hook_log) {
            return false;
        }
        cdn::set_modes(animate, swap);
        let Ok(mut set) = crate::hook::global().lock() else {
            log.log(&format!("{}: off (hook set poisoned)", cdn::ID));
            return false;
        };
        let mut on = Vec::new();
        for builder in cdn::builders(swap, animate) {
            let name = builder.name();
            let prepared = match builder.locate(&scan) {
                // SAFETY: `attach` has the client's allocator; the target is the unique match
                // of this builder's locator in this image.
                Ok(rva) => unsafe { cdn::prepare(&mut set, builder, base + rva as usize) }
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            match prepared {
                Ok(()) => on.push(builder),
                Err(e) => log.log(&format!("{}: {name} off ({e})", cdn::ID)),
            }
        }
        if on.is_empty() {
            return false;
        }
        match set.install_all() {
            Ok(()) => {
                let names: Vec<&str> = on.iter().map(|b| b.name()).collect();
                log.log(&format!("{}: hooked ({})", cdn::ID, names.join(", ")));
                // Each kind on its own: a plugin whose builder missed must not edit the client's
                // data for a picture nobody swaps.
                if swap {
                    cdn::mark_hooked(&model, &on);
                }
                true
            }
            Err(e) => {
                log.log(&format!("{}: not installed ({e})", cdn::ID));
                false
            }
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (log, sigs, text, v);
        false
    }
}

/// FixImagesQuality's default mode (2.3.9), if the plugin is on: the formatter of attachment
/// URLs is hooked. Returns whether it is.
fn install_attachment_size(
    log: &Logger,
    sigs: &[signatures::Signature],
    text: &[u8],
    v: &version::ClientVersion,
) -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        // On 2.0.x the formatter is the one function loading its `width=`/`&height=` template,
        // and takes its arguments as on 0.1.0.2498 (`out`, the URL, the original size in `r9`).
        if let Err(e) = checked_or_structural(
            v,
            sigs,
            &[crate::hooks::found::PictureUrl::AttachmentUrl.signature()],
        ) {
            log.log(&format!("attachment size: off ({e})"));
            return false;
        }
        use crate::hooks::attachment_size;
        use crate::hooks::found::PictureUrl;
        use phoecord_transport::config::{Config, Paths};
        let id = attachment_size::ID;
        let paths = Paths::resolve();
        if !paths.config.is_file() {
            return false;
        }
        // An unreadable config is already reported by the patches before this one.
        if !Config::load(&paths.config).is_ok_and(|cfg| attachment_size::wanted(&cfg)) {
            return false;
        }
        let scan = crate::hooks::found::Scan {
            sigs,
            text,
            text_rva: v.text_rva,
            image_len: image_len(),
            structural: structural(),
            build: v.file_version.as_deref().unwrap_or(""),
        };
        let located = scan.allocator().and_then(|allocator| {
            let formatter = scan.picture_url(PictureUrl::AttachmentUrl)?;
            Ok((allocator, formatter))
        });
        let (allocator, formatter) = match located {
            Ok(found) => found,
            Err(e) => {
                log.log(&format!("{id}: off ({e})"));
                return false;
            }
        };
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let shims = (
            base + allocator.rva as usize,
            base + allocator.target.dealloc_rva as usize,
        );
        let hook_log: crate::hooks::guard::LogFn =
            std::sync::Arc::new(|l: &str| Logger::from_env().log(l));
        let installed = match crate::hook::global().lock() {
            // SAFETY: the allocator shims and the target are the unique matches of their
            // locators in this image.
            Ok(mut set) => unsafe {
                attachment_size::prepare(&mut set, base + formatter.rva as usize, shims, hook_log)
            }
            .and_then(|()| set.install_all()),
            Err(_) => {
                log.log(&format!("{id}: off (hook set poisoned)"));
                return false;
            }
        };
        match installed {
            Ok(()) => {
                log.log(&format!("{id}: chat images hooked"));
                true
            }
            Err(e) => {
                log.log(&format!("{id}: not installed ({e})"));
                false
            }
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (log, sigs, text, v);
        false
    }
}

/// VolumeBooster (2.3.16), if the user switched it on: the clamps and sliders get the higher
/// ceiling, each group on its own. Returns whether at least one did.
fn install_volume_booster(
    log: &Logger,
    sigs: &[signatures::Signature],
    text: &[u8],
    v: &version::ClientVersion,
) -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        // Each group below misses on its own; one structural site is enough to go on.
        let any_site = crate::found::VolumeSite::ALL.map(|site| site.signature());
        let gate = checked_or_structural(v, sigs, &[]).and_then(|()| match structural() {
            Some(found) if sigs.is_empty() => any_site
                .iter()
                .any(|name| matches!(found.rva(name), Some(Ok(_))))
                .then_some(())
                .ok_or_else(|| "no volume site found structurally".to_owned()),
            _ => Ok(()),
        });
        if let Err(e) = gate {
            log.log(&format!("volume booster: off ({e})"));
            return false;
        }
        use crate::hooks::volume;
        use crate::ui::voice;
        use phoecord_transport::config::{Config, Paths};
        let paths = Paths::resolve();
        if !paths.config.is_file() {
            return false;
        }
        let ceiling = match Config::load(&paths.config) {
            Ok(cfg) => voice::ceiling(&cfg),
            Err(e) => {
                log.log(&format!(
                    "{}: off ({} not readable: {e:#})",
                    voice::ID,
                    paths.config.display()
                ));
                return false;
            }
        };
        let Some(ceiling) = ceiling else {
            return false;
        };
        let image_len = image_len();
        let scan = crate::hooks::found::Scan {
            sigs,
            text,
            text_rva: v.text_rva,
            image_len,
            structural: structural(),
            build: v.file_version.as_deref().unwrap_or(""),
        };
        use crate::found::VolumeSite as Site;
        // The stream slider's three places only make sense together.
        let groups: [(&str, &[Site]); 5] = [
            ("user", &[Site::UserClamp]),
            ("stream", &[Site::StreamClamp]),
            ("engine", &[Site::EngineClamp]),
            ("menu slider", &[Site::MenuSliderMax]),
            (
                "stream slider",
                &[Site::StreamDrag, Site::StreamFill, Site::StreamKeys],
            ),
        ];
        // All are located before any is patched.
        let targets = groups.map(|(name, sites)| {
            let found = sites
                .iter()
                .map(|&s| scan.volume_load(s).map(|f| (f.rva, s.opcode())))
                .collect::<Result<Vec<_>, _>>();
            (name, found)
        });
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let slot = match volume::Slot::near(base, ceiling) {
            Ok(slot) => slot,
            Err(e) => {
                log.log(&format!("{}: off ({e})", voice::ID));
                return false;
            }
        };
        let mut on = Vec::new();
        for (name, target) in targets {
            let lifted = match target {
                Ok(places) => {
                    let places: Vec<_> = places
                        .into_iter()
                        .map(|(rva, opcode)| (base + rva as usize, opcode))
                        .collect();
                    // SAFETY: the host image is mapped for the life of the process; each address
                    // is the unique match of its locator, and the client has not run it yet.
                    unsafe { volume::lift_all(base..base + image_len as usize, &places, &slot) }
                        .map_err(|e| e.to_string())
                }
                Err(e) => Err(e.to_string()),
            };
            match lifted {
                // The patch stays for the life of the process.
                Ok(()) => on.push(name),
                Err(e) => log.log(&format!("{}: {name} unchanged ({e})", voice::ID)),
            }
        }
        if on.is_empty() {
            return false;
        }
        log.log(&format!(
            "{}: ceiling {ceiling} % ({})",
            voice::ID,
            on.join(", ")
        ));
        true
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (log, sigs, text, v);
        false
    }
}

/// UnlockedAvatarZoom (P.56), if the user switched it on: the avatar crop slider's maximum load
/// reads PhoeCord's own value. Returns whether it did.
fn install_avatar_zoom(
    log: &Logger,
    sigs: &[signatures::Signature],
    text: &[u8],
    v: &version::ClientVersion,
) -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        use crate::hooks::volume;
        use crate::ui::avatar_zoom::{self as zoom, ID};
        use phoecord_transport::config::{Config, Paths};
        let paths = Paths::resolve();
        if !paths.config.is_file() {
            return false;
        }
        let max = match Config::load(&paths.config) {
            Ok(cfg) => zoom::max_zoom(&cfg),
            Err(e) => {
                log.log(&format!(
                    "{ID}: off ({} not readable: {e:#})",
                    paths.config.display()
                ));
                return false;
            }
        };
        let Some(max) = max else {
            return false;
        };
        if let Err(e) = checked_or_structural(v, sigs, &[crate::found::AVATAR_CROP_ZOOM]) {
            log.log(&format!("{ID}: off ({e})"));
            return false;
        }
        let image_len = image_len();
        let scan = crate::hooks::found::Scan {
            sigs,
            text,
            text_rva: v.text_rva,
            image_len,
            structural: structural(),
            build: v.file_version.as_deref().unwrap_or(""),
        };
        let rva = match scan.avatar_crop_zoom() {
            Ok(found) => found.rva,
            Err(e) => {
                log.log(&format!("{ID}: off ({e})"));
                return false;
            }
        };
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let image = base..base + image_len as usize;
        let at = base + rva as usize;
        // The minimum's load, right before, must read the client's `1.0` too: two checked
        // values for a signature not yet run against the whole `.text`.
        let min_ok = at
            .checked_sub(crate::ui::voice::INSTRUCTION_LEN)
            .filter(|&m| m >= image.start)
            .and_then(|m| {
                // SAFETY: `m..m + 8` lies inside the mapped image (checked: `m` is in it and
                // `at`, eight bytes on, is a located instruction inside it).
                let code = unsafe { (m as *const [u8; 8]).read_unaligned() };
                crate::ui::voice::loaded_from(code, zoom::MIN_LOAD, m)
            })
            .filter(|&c| image.contains(&c) && c + size_of::<f32>() <= image.end)
            // SAFETY: the literal lies inside the mapped image (checked above).
            .is_some_and(|c| {
                unsafe { (c as *const f32).read_unaligned() }.to_bits()
                    == zoom::NATIVE_MIN.to_bits()
            });
        if !min_ok {
            log.log(&format!(
                "{ID}: off (the load before the maximum is not of the 1.0 minimum)"
            ));
            return false;
        }
        let slot = match volume::Slot::near(base, max) {
            Ok(slot) => slot,
            Err(e) => {
                log.log(&format!("{ID}: off ({e})"));
                return false;
            }
        };
        // SAFETY: the host image is mapped for the life of the process; `at` is the unique match
        // of its locator, and the client has not run it yet. The patch stays for the life of the
        // process.
        match unsafe { volume::lift_value(image, at, zoom::MAX_LOAD, zoom::NATIVE_MAX, &slot) } {
            Ok(_) => {
                log.log(&format!("{ID}: crop zoom up to {max}x"));
                true
            }
            Err(e) => {
                log.log(&format!("{ID}: off ({e})"));
                false
            }
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (log, sigs, text, v);
        false
    }
}

/// The callbacks of the UI surfaces around Phoenix's views (2.3.10). Each surface adds its own
/// here; a view nobody hooks is not touched.
#[cfg(target_arch = "x86_64")]
fn view_surfaces() -> crate::hooks::view_wrap::ViewHooks {
    crate::hooks::view_wrap::ViewHooks::new()
}

/// Serves and draws `theme`'s `[background]` picture, or stops drawing one (3.1.4). Does nothing
/// while the background surface is not registered. The loopback server starts on the first
/// picture.
#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn apply_background(theme: &crate::theme::Theme, log: &Logger) {
    use crate::theme::serve::PictureServer;
    static SERVER: std::sync::OnceLock<Option<PictureServer>> = std::sync::OnceLock::new();
    if !crate::worker::BACKGROUND_ON.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let Some(background) = &theme.background else {
        if let Some(Some(server)) = SERVER.get() {
            let _ = server.set(None);
        }
        crate::hooks::background::set_url(None);
        return;
    };
    let server = SERVER.get_or_init(|| match PictureServer::start() {
        Ok(server) => Some(server),
        Err(e) => {
            log.log(&format!("background: off (no loopback server: {e})"));
            None
        }
    });
    let Some(server) = server else {
        return;
    };
    match server.set(Some(&background.image)) {
        Ok(url) => {
            crate::hooks::background::set_url(url.as_deref());
            log.log(&format!("background: {}", background.image.display()));
        }
        Err(e) => {
            crate::hooks::background::set_url(None);
            log.log(&format!("background: not drawn ({e})"));
        }
    }
}

/// CallTimer's hover card on a voice user's row (P.25): placed only when `[plugins.call_timer]`
/// is enabled at start and the row builder and the functions the card is drawn with are found.
#[cfg(target_arch = "x86_64")]
fn voice_user_card_surface(scan: &crate::hooks::found::Scan<'_>, base: usize, log: &Logger) {
    use crate::hooks::{element, voice_user_card};
    use phoecord_transport::config::{Config, Paths};
    if crate::hooks::skip::skipped("voice_card") {
        return;
    }
    let config = Config::load(&Paths::resolve().config).unwrap_or_default();
    let Some(format) = crate::ui::call_timer::wanted(&config) else {
        return;
    };
    let found = scan.voice_user_row().and_then(|row| {
        scan.element_layout()?;
        Ok((
            row,
            scan.element_builders()?,
            scan.element_text()?,
            scan.element_styling()?,
        ))
    });
    let (row, builders, text, styling) = match found {
        Ok(found) => found,
        Err(e) => {
            log.log(&format!("call timer: no hover card ({e})"));
            return;
        }
    };
    // SAFETY: each address is the unique match of that function's locator in this image, and
    // the style's layout was located in it.
    let builders = unsafe {
        element::Builders::at(
            base + builders.rva as usize,
            base + builders.target.push_child_rva as usize,
            base + builders.target.into_any_rva as usize,
        )
        .with_text(base + text.rva as usize)
        .with_styling(element::Styling::at(
            base + styling.rva as usize,
            base + styling.target.interactivity_rva as usize,
            base + styling.target.default_style_rva as usize,
            base + styling.target.alloc_rva as usize,
        ))
        .with_layout()
    };
    let probe = std::env::var_os(voice_user_card::PROBE_VAR).is_some_and(|v| v == "1");
    let out: crate::hooks::guard::LogFn =
        std::sync::Arc::new(|line: &str| Logger::from_env().log(line));
    let Ok(mut set) = crate::hook::global().lock() else {
        log.log("call timer: no hover card (hook set poisoned)");
        return;
    };
    // SAFETY: the target is the unique match of its locator in this image, the builders are
    // the client's own.
    let placed = unsafe {
        voice_user_card::prepare(
            &mut set,
            base + row.rva as usize,
            builders,
            format,
            probe,
            out,
        )
    }
    .and_then(|()| set.install_all());
    match placed {
        Ok(()) if probe => log.log("call timer: hover card on, argument log on"),
        Ok(()) => log.log("call timer: hover card on"),
        Err(e) => log.log(&format!("call timer: no hover card ({e})")),
    }
}

/// The marks after a name in the member list (2.3.13): ForceOwnerCrown's crown and
/// ShowHiddenThings' timeout mark (P.3). Registered only when one of them is on at start (the
/// crown only where the client's own crown hook is not found) and the element functions (with
/// their layout, to pin) are found. After PlatformIndicators' pills, which it keeps clear of.
#[cfg(target_arch = "x86_64")]
fn member_nodes_surface(base: usize, log: &Logger) {
    use crate::hooks::member_nodes;
    use phoecord_transport::config::{Config, Paths};
    // Only where the member list's rows are UI nodes (Discord 2.0.x): 0.1.0.2498's rows are GPUI
    // views, drawn on by the member-row and name-icon surfaces.
    let Some(nodes) = crate::structural::layouts().and_then(|l| l.member_nodes.as_ref().ok())
    else {
        return;
    };
    let config = Config::load(&Paths::resolve().config).unwrap_or_default();
    let on = crate::ui::name::On {
        show_me_your_name: false,
        force_owner_crown: config.is_enabled("force_owner_crown"),
        show_hidden_things: config.is_enabled("show_hidden_things"),
    };
    let platforms = config.is_enabled("platform_indicators");
    if !on.force_owner_crown && !on.show_hidden_things && !platforms {
        return;
    }
    let names = phoecord_plugins::names::shared_names();
    let hidden = phoecord_plugins::show_hidden_things::shared_hidden();
    let explain: member_nodes::Explain = {
        let (names, hidden) = (names.clone(), hidden.clone());
        Box::new(move |user| {
            let guild = crate::hooks::open_server::current();
            member_nodes::explain_row(
                user,
                member_nodes::RowFacts {
                    guild,
                    owner: guild.and_then(|g| names.owner(g)),
                    crown_on: on.force_owner_crown,
                    timeouts_on: on.show_hidden_things,
                    timed_out: guild.is_some_and(|g| hidden.timed_out(g, user)),
                    platforms_on: platforms,
                    platforms: if platforms {
                        crate::hooks::member_row::presence(user).len()
                    } else {
                        0
                    },
                },
            )
        })
    };
    let decorate: member_nodes::Decorate = Box::new(move |user| {
        let models = crate::ui::name::Models {
            names: &names,
            hidden: &hidden,
        };
        let guild = crate::hooks::open_server::current();
        let marks = crate::ui::name::style(
            models,
            on,
            phoecord_plugins::names::Place::MemberList,
            guild,
            user,
        )
        .icons;
        let indicators = if platforms {
            crate::hooks::member_row::presence(user)
        } else {
            Vec::new()
        };
        member_nodes::pieces(&marks, &indicators)
    });
    let at = |rva: usize| base + rva;
    let fns = member_nodes::NodeFns {
        child_node: at(nodes.child_node),
        node_new: at(nodes.node_new),
        text_color: at(nodes.text_color),
        push_text: at(nodes.push_text),
        svg: nodes.svg.map(|svg| member_nodes::SvgFns {
            new: at(svg.new),
            push: at(svg.push),
            color: svg.color,
            size: svg.size,
        }),
    };
    let icons = fns.svg.is_some();
    let sites: Vec<usize> = nodes.sites.iter().copied().map(at).collect();
    let adds: Vec<usize> = nodes.adds.iter().copied().map(at).collect();
    let hook_log: crate::hooks::guard::LogFn =
        std::sync::Arc::new(|l: &str| Logger::from_env().log(l));
    // SAFETY: every address is from `phoecord-sigs`' member row and message header locators on
    // this image: the name builder and its `call rel32`s, the `call rel32`s adding its node, and
    // the client's node functions.
    let done = unsafe {
        member_nodes::prepare(
            at(nodes.builder),
            nodes.stack_args,
            &sites,
            &adds,
            fns,
            decorate,
            explain,
            hook_log,
        )
    };
    match done {
        Ok(n) => log.log(&format!(
            "member nodes: on ({n} calls; crown: {}, timeouts: {}, platforms: {platforms}, icons: {icons})",
            on.force_owner_crown, on.show_hidden_things
        )),
        Err(e) => log.log(&format!("member nodes: off ({e})")),
    }
}

/// PinDMs' saved pins, read when the list hooks go in (2.4.25): in an in-process launch `READY`
/// goes past before the plugin sees any event, so without this the pinned DMs would move up only
/// after the first menu click. The plugin's own first read is then skipped.
#[cfg(target_arch = "x86_64")]
fn seed_pins(log: &Logger) {
    use phoecord_plugins::pin_dms::{
        KV_CATEGORIES, KV_PINNED, PLUGIN_ID, SETTING_PINNED, shared_pins,
    };
    use phoecord_transport::config::{Config, Paths};
    let paths = Paths::resolve();
    let mut store = phoecord_transport::host::KvStore::new(paths.data.join("plugins"));
    let categories = store.get(PLUGIN_ID, KV_CATEGORIES);
    let kv = store.get(PLUGIN_ID, KV_PINNED);
    let setting = Config::load(&paths.config).ok().and_then(|cfg| {
        let v = cfg.plugins.get(PLUGIN_ID)?.get(SETTING_PINNED)?;
        Some(phoecord_core::Val::from_json(serde_json::to_value(v).ok()?))
    });
    let pins = shared_pins();
    if pins.load_saved(categories, kv, setting) {
        log.log(&format!(
            "pin_dms: {} saved pin(s) read in {} categor(y/ies)",
            pins.pinned().len(),
            pins.categories().len()
        ));
    }
}

/// Re-reads PinDMs' categories every second (every 100 ms for a few seconds after a click on a
/// dialog or a header, [`crate::hooks::lists::expect_change`]): through the proxy the menu's clicks and the
/// category dialog are handled in the proxy's process, which writes the store this process's
/// list hooks read.
#[cfg(target_arch = "x86_64")]
fn watch_pins() {
    use phoecord_plugins::pin_dms::{KV_CATEGORIES, KV_PINNED, PLUGIN_ID, shared_pins};
    use phoecord_transport::config::Paths;
    let dir = Paths::resolve().data.join("plugins");
    let _ = std::thread::Builder::new()
        .name("phoecord-pins".into())
        .spawn(move || {
            loop {
                std::thread::sleep(crate::hooks::lists::read_every());
                let mut store = phoecord_transport::host::KvStore::new(dir.clone());
                let read = shared_pins().refresh(
                    store.get(PLUGIN_ID, KV_CATEGORIES),
                    store.get(PLUGIN_ID, KV_PINNED),
                );
                note_pins_read(read);
                shared_pins().refresh_dms(store.get(PLUGIN_ID, phoecord_plugins::pin_dms::KV_DMS));
            }
        });
}

/// Logs once each way a store read met a click applied in the loader: kept over a read the
/// proxy had not written yet (expected after a header click), or given up after the hold.
#[cfg(target_arch = "x86_64")]
fn note_pins_read(read: phoecord_plugins::pin_dms::Refreshed) {
    use phoecord_plugins::pin_dms::Refreshed;
    use std::sync::atomic::{AtomicBool, Ordering};
    static KEPT: AtomicBool = AtomicBool::new(false);
    static EXPIRED: AtomicBool = AtomicBool::new(false);
    let (flag, line) = match read {
        Refreshed::KeptClick => (
            &KEPT,
            "pin_dms: a store read older than the click was skipped (the click stays)",
        ),
        Refreshed::ClickExpired => (
            &EXPIRED,
            "pin_dms: the store never showed the click within the hold; took the store's",
        ),
        Refreshed::Took | Refreshed::Nothing => return,
    };
    if !flag.swap(true, Ordering::Relaxed) {
        Logger::from_env().log(line);
    }
}

/// The DM list's order (2.3.19), for PinDMs when on at start. Returns whether it is installed.
fn install_list_order(
    log: &Logger,
    sigs: &[signatures::Signature],
    text: &[u8],
    v: &version::ClientVersion,
) -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        use crate::hooks::lists::{
            early_dm, early_status, enable, prepare_dm_order, same_as_placed,
        };
        use crate::ui::lists::On;
        if let Some(status) = early_status() {
            log.log(status);
        }
        let on = crate::worker::lists_on();
        if !on.pin_dms {
            return false;
        }
        if on.pin_dms {
            seed_pins(log);
        }
        let scan = crate::hooks::found::Scan {
            sigs,
            text,
            text_rva: v.text_rva,
            image_len: image_len(),
            structural: structural(),
            build: v.file_version.as_deref().unwrap_or(""),
        };
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let Ok(mut set) = crate::hook::global().lock() else {
            log.log("lists: order off (hook set poisoned)");
            return false;
        };
        // Each list: its early detour when this build's table has the signature it was placed
        // by, else a detour placed now.
        let mut placed_now = false;
        let mut dm = false;
        if on.pin_dms {
            if early_dm() {
                dm = same_as_placed(sigs, structural(), crate::found::DM_LIST_IDS);
                if !dm {
                    log.log("pin_dms: DM order off (placed early by another build's signature)");
                }
            } else {
                match scan.dm_list_ids() {
                    // SAFETY: the target is the unique match of its locator in this image.
                    Ok(found) => {
                        match unsafe { prepare_dm_order(&mut set, base + found.rva as usize) } {
                            Ok(()) => (dm, placed_now) = (true, true),
                            Err(e) => log.log(&format!("pin_dms: DM order off ({e})")),
                        }
                    }
                    Err(e) => log.log(&format!("pin_dms: DM order off ({e})")),
                }
            }
        }
        // The sync step: its `force` set once after a change of the categories, so the list
        // takes the new order on the next layout (P.84). Without it the order waits for the
        // client's next change of its DM data.
        let mut sync = false;
        if on.pin_dms {
            match scan.dm_list_sync() {
                // SAFETY: the target is the unique match of its structural locator, whose
                // fifth argument it checked is the `force` byte handed to the sync.
                Ok(found) => match unsafe {
                    crate::hooks::lists::prepare_dm_sync(&mut set, base + found.rva as usize)
                } {
                    Ok(()) => (sync, placed_now) = (true, true),
                    Err(e) => log.log(&format!("pin_dms: forced DM list sync off ({e})")),
                },
                Err(e) => log.log(&format!("pin_dms: forced DM list sync off ({e})")),
            }
        }
        if placed_now && let Err(e) = set.install_all() {
            log.log(&format!("lists: order not installed ({e})"));
            return false;
        }
        // Exactly these: an early detour whose signature is not this build's is turned off.
        enable(On { pin_dms: dm });
        if !dm {
            return false;
        }
        if sync {
            crate::hooks::lists::set_sync_hooked();
        }
        let mut names = Vec::new();
        if dm {
            names.push("DM list");
        }
        if sync {
            names.push("DM list sync");
        }
        if dm {
            watch_pins();
        }
        log.log(&format!("lists: order on ({})", names.join(", ")));
        true
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (log, sigs, text, v);
        false
    }
}

/// Plugin keys in the chat (2.3.15): the channel tracker on the typing indicator and the key hook,
/// installed from the first draw of the chat input. Always registered: a key no running plugin
/// declares is never taken.
#[cfg(target_arch = "x86_64")]
fn shortcut_surface(hooks: &mut crate::hooks::view_wrap::ViewHooks, log: &Logger) {
    use crate::hooks::{shortcut, typing};
    {
        use phoecord_transport::config::{Config, Paths};
        let config = Config::load(&Paths::resolve().config).unwrap_or_default();
        if config.is_enabled("no_f1") {
            shortcut::take_f1(true);
            log.log("no_f1: F1 is taken once a channel was shown");
        }
    }
    typing::track(hooks, crate::hooks::ProcessMemory);
    let keys = shortcut::Shortcuts::new(std::sync::Arc::new(LazyMenu), typing::shown_channel);
    if !keys.start() {
        return log.log("shortcuts: off, no thread for the keys");
    }
    restart_key(log);
    shortcut::add(hooks, keys, |line: &str| Logger::from_env().log(line));
}

/// Ctrl+R restarts Phoenix through PhoeCord, the way "Restart now" in PhoeCord's settings does:
/// Phoenix 2.0.101321's own Ctrl+R (`nav::Restart`) did nothing live. Only in a client a
/// `phoecord launch` started and said where it is, else the key stays the client's.
#[cfg(target_arch = "x86_64")]
fn restart_key(log: &Logger) {
    use crate::ui::system::{Desktop, RestartError, System};
    let launched = std::env::var_os(crate::choice::ENV_LAUNCHER)
        .map(std::path::PathBuf::from)
        .is_some_and(|p| p.is_file());
    if !launched {
        return log.log("shortcuts: Ctrl+R stays the client's (not started by phoecord launch)");
    }
    crate::hooks::shortcut::on_restart(|| {
        let log = Logger::from_env();
        log.log("shortcuts: Ctrl+R, restarting Phoenix through PhoeCord");
        match Desktop.restart_client() {
            Ok(()) => {}
            Err(RestartError::NoLauncher) => log.log("shortcuts: Ctrl+R: the launcher is gone"),
            Err(RestartError::Failed(e)) => {
                log.log(&format!(
                    "shortcuts: Ctrl+R: the launcher did not start: {e}"
                ));
            }
        }
    });
    log.log("shortcuts: Ctrl+R restarts Phoenix through PhoeCord");
}

/// ImageZoom on the client's media viewer (2.3.18): registered on `Viewer`'s render only when
/// `image_zoom` is on at start, the build is checked and its viewer layout has something the
/// callback may do (`hooks::image_zoom::wanted`: the zoom write, confirmed on 0.1.0.2498 by probe
/// v7). The message menu's zoom window stays the plugin's other way in, on every build.
#[cfg(target_arch = "x86_64")]
fn image_zoom_surface(
    hooks: &mut crate::hooks::view_wrap::ViewHooks,
    v: &version::ClientVersion,
    log: &Logger,
) {
    use crate::hooks::image_zoom;
    use crate::ui::image_zoom::Settings;
    use phoecord_transport::config::{Config, Paths};
    let config = Config::load(&Paths::resolve().config).unwrap_or_default();
    let Some(settings) = Settings::from_config(&config) else {
        return;
    };
    if let Err(e) = build_checked(v) {
        return log.log(&format!("image zoom: viewer off ({e})"));
    }
    let Some(layout) = image_zoom::for_build(v.file_version.as_deref()) else {
        return log.log("image zoom: viewer off (no viewer layout for this build, 2.5.1)");
    };
    if !image_zoom::wanted(&layout) {
        return log.log("image zoom: viewer off (the zoom write is not confirmed for this build)");
    }
    let out: crate::hooks::guard::LogFn =
        std::sync::Arc::new(|line: &str| Logger::from_env().log(line));
    hooks.add(
        crate::found::View::MediaViewer,
        image_zoom::ViewerZoom::new(crate::hooks::ProcessMemory, layout, settings, out),
    );
    log.log("image zoom: on the media viewer");
}

/// The built-in plugins whose member list marks need the server that is open.
#[cfg(target_arch = "x86_64")]
const OPEN_SERVER_PLUGINS: &[&str] = &["force_owner_crown", "show_hidden_things"];

/// Where the server list keeps the server that is open, when a plugin that marks the member list
/// is on at start and the structural locator found it; the reader is configured with it. `None`
/// (and the marks that need a server stay hidden) otherwise.
#[cfg(target_arch = "x86_64")]
fn open_server_target(log: &Logger) -> Option<phoecord_sigs::targets::OpenServer> {
    use phoecord_transport::config::{Config, Paths};
    let config = Config::load(&Paths::resolve().config).unwrap_or_default();
    if !OPEN_SERVER_PLUGINS.iter().any(|id| config.is_enabled(id)) {
        return None;
    }
    if crate::hooks::skip::skipped("open_server") {
        log.log("open server: off (skipped); the member list's crown and timeouts are hidden");
        return None;
    }
    match structural().map(|s| &s.targets.open_server) {
        Some(Ok(target)) => {
            let out: crate::hooks::guard::LogFn =
                std::sync::Arc::new(|line: &str| Logger::from_env().log(line));
            crate::hooks::open_server::configure(target.field, out);
            Some(*target)
        }
        Some(Err(e)) => {
            log.log(&format!(
                "open server: off ({e}); the member list's crown and timeouts are hidden"
            ));
            None
        }
        None => {
            log.log(
                "open server: off (no structural locators); the member list's crown and timeouts \
                 are hidden",
            );
            None
        }
    }
}

/// The reader of the server that is open: the server list's own detour on its entry function
/// reads it when the buttons under Home wrap it (`rail_on`), else a detour of its own is prepared
/// in `set` on the same function.
#[cfg(target_arch = "x86_64")]
fn open_server_surface(
    set: &mut crate::hook::HookSet,
    base: usize,
    target: phoecord_sigs::targets::OpenServer,
    rail_on: bool,
    log: &Logger,
) {
    if rail_on {
        crate::hooks::open_server::watched();
        log.log(&format!(
            "open server: read by the server list's entries (Rail +{:#x})",
            target.field
        ));
        return;
    }
    // SAFETY: `target.item` is the structural locator's match for the server list's entry
    // function in this image, and the server list's own detours are not prepared (`rail_on`).
    match unsafe { crate::hooks::open_server::prepare(set, base + target.item) } {
        Ok(()) => log.log(&format!(
            "open server: on (the server list's entries, Rail +{:#x})",
            target.field
        )),
        Err(e) => log.log(&format!(
            "open server: off ({e}); the member list's crown and timeouts are hidden"
        )),
    }
}

/// The built-in plugins that put a button under Home in the server list (`MenuKind::ServerList`,
/// 2.4.24): the rail is wrapped only while one is on at start.
#[cfg(target_arch = "x86_64")]
const RAIL_PLUGINS: &[&str] = &[
    "custom_rpc",
    "read_all_notifications_button",
    "server_list_indicators",
];

/// Whether a plugin that wants buttons in the server list is on at start.
#[cfg(target_arch = "x86_64")]
fn rail_wanted() -> bool {
    use phoecord_transport::config::{Config, Paths};
    let config = Config::load(&Paths::resolve().config).unwrap_or_default();
    RAIL_PLUGINS.iter().any(|id| config.is_enabled(id))
}

/// The plugin buttons under Home in the server list (2.4.24): the two detours of
/// [`crate::hooks::server_list`], prepared in `set` (installed with the view wraps). Needs the
/// rail's functions, the element functions (with their layout, to style) and the click functions.
/// Returns whether it is prepared.
#[cfg(target_arch = "x86_64")]
fn rail_surface(
    set: &mut crate::hook::HookSet,
    scan: &crate::hooks::found::Scan<'_>,
    base: usize,
    log: &Logger,
) -> bool {
    use crate::hooks::server_list;
    let rail = match structural().map(|s| &s.targets.rail) {
        Some(Ok(rail)) => *rail,
        Some(Err(e)) => {
            log.log(&format!("server list: off ({e})"));
            return false;
        }
        None => {
            log.log("server list: off (no structural locators)");
            return false;
        }
    };
    let found = match scan.element_builders() {
        Ok(found) => found,
        Err(e) => {
            log.log(&format!("server list: off ({e})"));
            return false;
        }
    };
    let (text, styling, clicks) = match (
        scan.element_text(),
        scan.element_styling()
            .and_then(|styling| Ok((styling, scan.element_layout()?))),
        scan.element_clicks(),
    ) {
        (Ok(text), Ok((styling, _)), Ok(clicks)) => (text, styling, clicks),
        (a, b, c) => {
            let why = a
                .err()
                .or(b.err())
                .or(c.err())
                .map_or_else(String::new, |e| e.to_string());
            log.log(&format!("server list: off ({why})"));
            return false;
        }
    };
    // SAFETY: each address is the unique match of that function's locator in this image, and the
    // style's layout was located in it.
    let builders = unsafe {
        crate::hooks::element::Builders::at(
            base + found.rva as usize,
            base + found.target.push_child_rva as usize,
            base + found.target.into_any_rva as usize,
        )
        .with_text(base + text.rva as usize)
        .with_styling(crate::hooks::element::Styling::at(
            base + styling.rva as usize,
            base + styling.target.interactivity_rva as usize,
            base + styling.target.default_style_rva as usize,
            base + styling.target.alloc_rva as usize,
        ))
        .with_layout()
        .with_clicks(crate::hooks::click::Clicks::at(
            base + clicks.target.interactivity_rva as usize,
            base + clicks.target.alloc_rva as usize,
        ))
    };
    // SAFETY: as above.
    let frames = scan.frame_requests().ok().map(|found| unsafe {
        crate::hooks::frames::Frames::at(
            base + found.rva as usize,
            base + found.target.notify_rva as usize,
            found.target.callbacks,
        )
    });
    // ServerListIndicators' button shows its counts instead of its label.
    let counts = phoecord_plugins::server_list_indicators::shared_text();
    let texts: server_list::Texts = Box::new(move |plugin, entry| {
        (plugin == "server_list_indicators"
            && entry == phoecord_plugins::server_list_indicators::BUTTON)
            .then(|| counts.lock().map(|t| t.clone()).unwrap_or_default())
    });
    let buttons = server_list::RailButtons::with_texts(Some(std::sync::Arc::new(LazyMenu)), texts);
    if !buttons.route() {
        log.log("server list: off, clicks not routed");
        return false;
    }
    if !buttons.start() {
        log.log("server list: no thread for the buttons");
        return false;
    }
    let state = server_list::ListState {
        field: rail.field,
        borrow: rail.borrow,
        remeasure: base + rail.remeasure,
    };
    // SAFETY: each address is the structural locator's match for that function in this image.
    let prepared = unsafe {
        server_list::prepare(
            set,
            base + rail.item,
            base + rail.render,
            crate::hooks::ProcessMemory,
            builders,
            buttons,
            state,
            frames,
        )
    };
    match prepared {
        Ok(()) => true,
        Err(e) => {
            log.log(&format!("server list: off ({e})"));
            false
        }
    }
}

/// The theme hook (2.3.1, from the client's start since 2.4.20): [`install_palette`] themes the
/// client with `theme.toml` next to `config.toml` (the file the themes picker writes, 2.3.22),
/// and a thread that reads the file again every `theme::POLL_INTERVAL`, so an edit or a
/// pick applies without a restart (an emptied or removed file gives the client its own colours
/// back). The detour goes on even when there is no `theme.toml` at start
/// ([`crate::theme::Theme::at_start`]): with nothing to paint a call costs one lock and one
/// check, and the very first pick then applies live too. A locator miss or a refused target
/// turns off only this hook. Not run on Phoenix yet (2.5.1); its first call logs the live tag and the first default
/// colours.
fn install_theme(log: &Logger) -> bool {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        use crate::hooks::theme::ID;
        use phoecord_transport::config::Paths;
        let paths = Paths::resolve();
        // The release has no `themes/` folder: the loader writes its own copies on a first run
        // (ruling, 2026-12-01).
        if let Err(e) = crate::ui::themes::seed(&paths.data.join("themes")) {
            log.log(&format!("{ID}: shipped themes not written ({e})"));
        }
        let path = crate::theme::user_theme_path(&paths.config);
        // Shipped themes the user never edited get PhoeCord's newer text.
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
                return false;
            }
        };
        theme.tint = crate::worker::client_tint(&paths.config, log);
        if !path.is_file() {
            log.log(&format!(
                "{ID}: no {} yet; the client keeps its own colours until a theme is picked",
                path.display()
            ));
        } else if theme.colors.is_empty() {
            log.log(&format!(
                "{ID}: {} sets no palette token yet; the client keeps its own colours",
                path.display()
            ));
        }
        // SAFETY: a null module name returns the host exe's base, mapped for `image_len()` bytes
        // for the life of the process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let len = image_len() as usize;
        if base == 0 || len == 0 {
            log.log(&format!("{ID}: off (cannot read the client image)"));
            return false;
        }
        // SAFETY: as above; the image is only read.
        let bytes = unsafe { std::slice::from_raw_parts(base as *const u8, len) };
        let image = match crate::pe::Pe::parse_mapped(bytes)
            .map_err(|e| e.to_string())
            .and_then(|pe| {
                crate::locators::Image::from_pe(&pe).ok_or_else(|| "no .text section".to_string())
            }) {
            Ok(image) => image,
            Err(e) => {
                log.log(&format!("{ID}: off ({e})"));
                return false;
            }
        };
        let palette = install_palette(log, &image, base, &theme);
        let remap = install_colour_remap(log, &image, base, &theme);
        apply_background(&theme, log);
        let background = crate::worker::BACKGROUND_ON.load(std::sync::atomic::Ordering::Relaxed);
        if palette || remap || background {
            crate::worker::watch_theme(path, paths.config.clone(), theme);
        }
        palette || remap
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let _ = log;
        false
    }
}

/// The palette hook of [`install_theme`]: the theme from the client's start (2.4.20), a detour on
/// `App::set_global::<ManaTheme>` and a flush in the overlay render, found by the structural
/// locators; when they miss or their targets refuse, the palette accessor's detour of 2.3.1,
/// found by its AOB (0.1.0.2208 only).
#[cfg(all(windows, target_arch = "x86_64"))]
fn install_palette(
    log: &Logger,
    image: &crate::locators::Image<'_>,
    base: usize,
    theme: &crate::theme::Theme,
) -> bool {
    use crate::hooks::theme::ID;
    match structural().map(|s| &s.targets) {
        Some(t) => match &t.mana_theme {
            Ok(found) => {
                if crate::worker::install_mana_theme(log, base, found, &t.overlay_render, theme) {
                    return true;
                }
            }
            Err(e) => log.log(&format!("{ID}: structural locator missed ({e})")),
        },
        None => log.log(&format!("{ID}: no structural locators on this build")),
    }
    log.log(&format!("{ID}: falling back to the palette accessor"));
    if theme.tint.is_some() {
        log.log(&format!(
            "{}: off (the palette accessor does not recolour the client's own colours; the \
             structural theme hook does)",
            phoecord_plugins::client_theme::PLUGIN_ID
        ));
    }
    install_palette_accessor(log, image, base, theme)
}

/// The palette accessor's detour (2.3.1), the fallback of [`install_palette`].
#[cfg(all(windows, target_arch = "x86_64"))]
fn install_palette_accessor(
    log: &Logger,
    image: &crate::locators::Image<'_>,
    base: usize,
    theme: &crate::theme::Theme,
) -> bool {
    use crate::hooks::theme::{ID, prepare};
    let rva = match crate::locators::theme::find(image) {
        Ok(f) => f.value.accessor_rva,
        Err(e) => {
            log.log(&format!("{ID}: off ({e})"));
            return false;
        }
    };
    let hook_log: crate::hooks::guard::LogFn =
        std::sync::Arc::new(|l: &str| Logger::from_env().log(l));
    let installed = match crate::hook::global().lock() {
        // SAFETY: the target is the unique match of the accessor's locator in this image.
        Ok(mut set) => unsafe { prepare(&mut set, base + rva as usize, theme, hook_log) }
            .and_then(|()| set.install_all()),
        Err(_) => {
            log.log(&format!("{ID}: off (hook set poisoned)"));
            return false;
        }
    };
    match installed {
        Ok(()) => {
            log.log(&format!("{ID}: \"{}\" on the palette accessor", theme.name));
            true
        }
        Err(e) => {
            log.log(&format!("{ID}: not installed ({e})"));
            false
        }
    }
}

/// The `[remap]` hook of [`install_theme`] (3.1.4): a detour on every copy of the client's colour
/// builder. Goes on with an empty table too (one atomic load per colour), so a `[remap]` added
/// later applies live. A locator miss or a refused target turns off only this hook.
#[cfg(all(windows, target_arch = "x86_64"))]
fn install_colour_remap(
    log: &Logger,
    image: &crate::locators::Image<'_>,
    base: usize,
    theme: &crate::theme::Theme,
) -> bool {
    use crate::hooks::colour_remap::{ID, prepare, set_remap};
    let found = match crate::locators::colour::find(image) {
        Ok(f) => f.value,
        Err(e) => {
            log.log(&format!("{ID}: off ({e})"));
            return false;
        }
    };
    set_remap(&theme.remap);
    for (rva, layout) in found.rvas.iter().zip(&found.layouts) {
        if layout.is_none() {
            log.log(&format!(
                "{ID}: copy at {rva:#x} left alone (its colour layout is not known)"
            ));
        }
    }
    let targets: Vec<(usize, crate::locators::colour::Layout)> = found
        .rvas
        .iter()
        .zip(&found.layouts)
        .filter_map(|(&rva, layout)| Some((base + rva as usize, (*layout)?)))
        .collect();
    let installed = match crate::hook::global().lock() {
        // SAFETY: every target is a match of the builder's locator in this image (each starts a
        // function and calls a helper in .text), with the layout told from that helper.
        Ok(mut set) => unsafe { prepare(&mut set, &targets) }.and_then(|()| set.install_all()),
        Err(_) => {
            log.log(&format!("{ID}: off (hook set poisoned)"));
            return false;
        }
    };
    match installed {
        Ok(()) => {
            log.log(&format!(
                "{ID}: on {} cop{} of the colour builder, {} entr{}",
                targets.len(),
                if targets.len() == 1 { "y" } else { "ies" },
                theme.remap.len(),
                if theme.remap.len() == 1 { "y" } else { "ies" }
            ));
            true
        }
        Err(e) => {
            log.log(&format!("{ID}: not installed ({e})"));
            false
        }
    }
}

/// The view-render wrap: one detour for each view a surface hooks, each located on its own.
/// Returns whether at least one is on.
fn install_view_wraps(
    log: &Logger,
    sigs: &[signatures::Signature],
    text: &[u8],
    v: &version::ClientVersion,
) -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        // The account panel and the window chrome carry the settings entries, whose layouts are
        // known per build; the profile, member and message-row wraps read fields of the views,
        // known per build too (`view_layout`, read live on both); the avatar's size byte is
        // 0.1.0.2208's or decoded from the build's code.
        let all = layouts_adapted(v);
        let settings = settings_adapted(v);
        let views = crate::hooks::view_layout::for_build(v.file_version.as_deref());
        if let (Err(e), Err(_), None) = (&all, &settings, &views) {
            log.log(&format!("view wrap: off ({e})"));
            return false;
        }
        // The avatar reads its size byte: 0.1.0.2208's is read, any other build's is decoded from
        // its code (`hooks::avatar::decoded`). The text fields have their own layouts
        // (`hooks::input`).
        let avatar_known = all.is_ok() || crate::hooks::avatar::decoded().is_some();
        if let (Err(e), false) = (&all, avatar_known) {
            log.log(&format!(
                "view wrap: without the avatar ({e}; its size byte was not decoded on this build)"
            ));
        }
        if let Some(layout) = views {
            crate::hooks::view_layout::set_current(layout);
        }
        use crate::found::View;
        use crate::hooks::view_wrap;
        let scan = crate::hooks::found::Scan {
            sigs,
            text,
            text_rva: v.text_rva,
            image_len: image_len(),
            structural: structural(),
            build: v.file_version.as_deref().unwrap_or(""),
        };
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        // Which render the message row hooks wrap: `RowView`'s on the 0.1.0.x builds read live,
        // Sunbird's `MessageRow::render` where the structural locators decoded it (2.0.x).
        let row = crate::hooks::message_row::configure(
            v.file_version.as_deref(),
            crate::structural::layouts().map(|l| l.message_row.clone()),
        );
        match &row {
            crate::hooks::message_row::RowTarget::RowView => {}
            crate::hooks::message_row::RowTarget::Sunbird(layout) => {
                view_wrap::set_args(View::MessageRow, layout.window, layout.app);
                log.log(&format!(
                    "message rows: Sunbird's MessageRow render at {:#x} (message id +{:#x}, window arg {}, app arg {})",
                    layout.render, layout.id, layout.window, layout.app
                ));
            }
            crate::hooks::message_row::RowTarget::Off(why) => {
                log.log(&format!(
                    "message rows: off (no row's message id on this build: {why}); MessageLogger writes into the text"
                ));
            }
        }
        let mut hooks = view_surfaces();
        if let Some(layout) = views {
            // A field a build does not have decoded (2.0.x: the profile's user id, the gone member
            // row view) leaves only the wraps that read it out.
            if layout.profile_known() {
                profile_surface(&mut hooks, &scan, base, log);
            } else {
                log.log(
                    "view wrap: profile off (the viewed user's offset is not known on this build); \
                     probing its state instead (`profile probe` lines)",
                );
                let out: crate::hooks::guard::LogFn =
                    std::sync::Arc::new(|line: &str| Logger::from_env().log(line));
                hooks.add(
                    crate::found::View::Profile,
                    crate::hooks::profile_probe::ProfileProbe::new(
                        crate::hooks::ProcessMemory,
                        out,
                    ),
                );
            }
            // Before the overlay and the modals: the picture is the innermost layer.
            crate::worker::background_surface(&mut hooks, &scan, base, log);
            crate::worker::overlay_surface(&mut hooks, &scan, base, log);
            crate::worker::modal_surface(&mut hooks, &scan, base, log);
            crate::worker::message_row_surface(&mut hooks, &scan, base, log);
            crate::worker::message_click_surface(&mut hooks, &scan, base, log);
            if layout.member_known() {
                crate::worker::member_row_surface(&mut hooks, &scan, base, log);
                crate::worker::name_icons_surface(&mut hooks, &scan, base, log);
            } else {
                log.log("view wrap: member rows off (no member row view on this build)");
            }
            crate::worker::voice_row_surface(&mut hooks, &scan, base, log);
            crate::worker::member_count_surface(&mut hooks, &scan, base, log);
            crate::worker::dm_pin_surface(&mut hooks, &scan, base, log);
            crate::worker::chat_bar_surface(&mut hooks, &scan, base, log);
            crate::worker::character_counter_surface(&mut hooks, &scan, base, log);
            crate::worker::typing_surface(&mut hooks, &scan, base, log);
            crate::worker::typing_row_surface(&mut hooks, &scan, base, log);
            crate::worker::streamer_mode_surface(&mut hooks, &scan, base, log);
        }
        member_nodes_surface(base, log);
        image_zoom_surface(&mut hooks, v, log);
        shortcut_surface(&mut hooks, log);
        if avatar_known {
            avatar_surface(&mut hooks, &scan, base, log);
            crate::worker::radial_status_surface(&mut hooks, &scan, base, log);
        } else if phoecord_transport::config::Config::load(
            &phoecord_transport::config::Paths::resolve().config,
        )
        .is_ok_and(|cfg| cfg.is_enabled(phoecord_plugins::radial_status::PLUGIN_ID))
        {
            log.log("radial status: off (the avatar's size byte was not decoded on this build)");
        }
        role_button_surface(&mut hooks, &scan, base, log);
        crate::worker::role_dots_surface(&mut hooks, &scan, base, log);
        crate::worker::media_buttons_surface(&mut hooks, &scan, base, log);
        crate::worker::quest_card_surface(&mut hooks, &scan, base, log);
        crate::worker::title_bar_surface(&mut hooks, &scan, base, log);
        if settings.is_ok() {
            crate::worker::account_surface(
                &mut hooks,
                &scan,
                find_settings_page(text, v),
                base,
                log,
            );
            crate::worker::toolbox_surface(
                &mut hooks,
                &scan,
                find_settings_page(text, v),
                base,
                log,
            );
            // On `PanelView`'s render with the account entries' own builders: it reads none of
            // the panel's fields, only what the render leaves in `out`.
            crate::worker::call_timer_surface(&mut hooks, &scan, base, log);
            crate::worker::gif_provider_surface(&mut hooks, &scan, base, log);
            crate::worker::spotify_player_surface(&mut hooks, &scan, base, log);
        }
        // Not a view: its own inline hook.
        voice_user_card_surface(&scan, base, log);
        let rail_wanted = rail_wanted();
        let open_server = open_server_target(log);
        if hooks.is_empty() && !rail_wanted && open_server.is_none() {
            return false;
        }
        let Ok(mut set) = crate::hook::global().lock() else {
            log.log("view wrap: off (hook set poisoned)");
            return false;
        };
        let locate = |view| match (&row, view) {
            (crate::hooks::message_row::RowTarget::Sunbird(layout), View::MessageRow)
                if layout.render < image_len() as usize =>
            {
                Ok(base + layout.render)
            }
            _ => scan
                .view_render(view)
                .map(|found| base + found.rva as usize)
                .map_err(|e| e.to_string()),
        };
        let hook_log: crate::hooks::guard::LogFn =
            std::sync::Arc::new(|l: &str| Logger::from_env().log(l));
        let skip = std::env::var(crate::hooks::skip::VAR).unwrap_or_default();
        if !skip.is_empty() {
            log.log(&format!("{}: leaving out {skip}", crate::hooks::skip::VAR));
        }
        hooks.skip(|view| crate::hooks::skip::names(&skip, view.signature()));
        // SAFETY: each address is the unique match of that view's render locator in this image.
        let results = unsafe { view_wrap::prepare(&mut set, hooks, locate, &hook_log) };
        let mut on = Vec::new();
        for (view, result) in results {
            match result {
                Ok(()) => on.push(view.signature()),
                Err(e) => log.log(&format!("view wrap: {} off ({e})", view.signature())),
            }
        }
        // Before the detours go live: the chat bar is drawn beside the client's button row from
        // the first frame, and over the composer only on a build where that row is not hooked.
        if on.contains(&View::ComposerButtons.signature()) {
            crate::hooks::chat_bar::ROW_WRAPPED.store(true, std::sync::atomic::Ordering::Release);
        }
        let rail_on = rail_wanted
            && !crate::hooks::skip::skipped("server_list")
            && rail_surface(&mut set, &scan, base, log);
        if rail_on {
            on.push("server_list");
        }
        if let Some(target) = open_server {
            open_server_surface(&mut set, base, target, rail_on, log);
            if !rail_on && crate::hooks::open_server::reading() {
                on.push("open_server");
            }
        }
        if on.is_empty() {
            return false;
        }
        match set.install_all() {
            Ok(()) => {
                log.log(&format!("view wrap: on ({})", on.join(", ")));
                // The rows now say what was deleted or edited, so the plugin running in this
                // process stops writing it into the messages' text; and they show
                // translations, so Translate stops answering its menu entry in the chat.
                // A plugin may open a modal only once the root view's render is wrapped.
                if on.contains(&View::App.signature()) {
                    crate::ui::modal::set_available(true);
                }
                // The row hands MessageLogger's red text and earlier versions to the message's
                // body only once a closure that draws it is wrapped.
                if crate::hooks::message_body::VIEWS
                    .iter()
                    .any(|view| on.contains(&view.signature()))
                {
                    crate::hooks::message_body::set_on();
                }
                if on.contains(&View::MessageRow.signature()) {
                    // On the proxy transport the marks come from the proxy's MessageLogger,
                    // where the rows know which message they draw (Sunbird's row on 2.0.x).
                    if crate::worker::in_process().is_none()
                        && crate::hooks::message_row::rows_known()
                        && phoecord_transport::config::Config::load(
                            &phoecord_transport::config::Paths::resolve().config,
                        )
                        .is_ok_and(|cfg| cfg.is_enabled("message_logger"))
                    {
                        crate::hooks::logger_marks::start();
                    }
                    phoecord_plugins::message_logger::shared_marks().show_in_rows();
                    // In this process the plugin learns here that the client keeps your own
                    // deleted messages (on the proxy transport, with the marks' subscription).
                    if crate::worker::in_process().is_some()
                        && crate::hooks::pending_delete::KEEPS_OWN
                            .load(std::sync::atomic::Ordering::Acquire)
                    {
                        let marks = phoecord_plugins::message_logger::shared_marks();
                        marks.client_keeps_own();
                        // The record detour says each delete it gave up.
                        marks.kept_reports_on();
                    }
                    phoecord_plugins::translate::shared_translations().show_in_rows();
                    phoecord_plugins::message_link_embeds::shared_previews().show_in_rows();
                    if crate::worker::ROW_IMAGES.load(std::sync::atomic::Ordering::Relaxed) {
                        phoecord_plugins::fake_nitro_view::shared_view().show_images();
                    }
                }
                true
            }
            Err(e) => {
                log.log(&format!("view wrap: not installed ({e})"));
                false
            }
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (log, sigs, text, v);
        false
    }
}

/// What the structural locators found on the running build (2.4.22), once [`locate_structural`]
/// ran; every [`crate::hooks::found::Scan`] of this process asks it first.
fn structural() -> Option<&'static crate::structural::Structural> {
    crate::structural::current()
}

/// Runs the structural locators on the mapped exe (its `.text` replaced by `pristine`, the
/// file's, when another DLL patched the running code), or reads what they found on this build
/// from `%LOCALAPPDATA%\PhoeCord\locators.json`, and logs each target.
fn locate_structural(log: &Logger, v: &version::ClientVersion, pristine: Option<&[u8]>) {
    if crate::structural::current().is_some() {
        return;
    }
    let started = Instant::now();
    // SAFETY: a null module name returns the host exe's base, mapped for the life of the
    // process; `SizeOfImage` bytes from it are the mapped image. Only the readable sections are
    // read, through the headers' own section table.
    let image = unsafe {
        let base = GetModuleHandleW(std::ptr::null()) as *const u8;
        if base.is_null() {
            return log.log("structural locators: cannot get the host module");
        }
        let Ok(size) = crate::pe::Pe::image_size(std::slice::from_raw_parts(base, 0x1000)) else {
            return log.log("structural locators: cannot read the image size");
        };
        std::slice::from_raw_parts(base, size)
    };
    let Ok(pe) = crate::pe::Pe::parse_mapped(image) else {
        return log.log("structural locators: cannot parse the mapped exe");
    };
    let cache = crate::structural::Cache::default_path(phoecord_core::portable::local_app_data());
    let found =
        crate::structural::cached_or(cache.as_deref(), &crate::structural::build_key(v), || {
            crate::structural::locate(&pe, image.as_ptr() as usize, pristine)
        });
    let Some((targets, cached)) = found else {
        return log
            .log("structural locators: not an x86-64 exe with a function table; signatures only");
    };
    log.log(&format!(
        "structural locators: {} in {} ms (source {})",
        if cached { "read from the cache" } else { "ran" },
        started.elapsed().as_millis(),
        phoecord_sigs::SOURCE
    ));
    let s = crate::structural::Structural { targets };
    for line in s.report() {
        log.log(&line);
    }
    crate::structural::set_current(s);
}

/// `SizeOfImage` of the host exe, 0 when unreadable (every locator then fails as out of image).
pub(crate) fn image_len() -> u32 {
    // SAFETY: a null module name returns the host exe's base, mapped for the life of the process;
    // its first page holds the PE headers.
    unsafe {
        let base = GetModuleHandleW(std::ptr::null()) as *const u8;
        if base.is_null() {
            return 0;
        }
        crate::pe::Pe::image_size(std::slice::from_raw_parts(base, 0x1000))
            .map_or(0, |n| u32::try_from(n).unwrap_or(0))
    }
}

/// Logs which network entry points this Phoenix build could run in-process, and whether the
/// launch would (all or nothing, 2.2.8); returns what the locators found. The transport is
/// started only by an `in-process` launch ([`start_in_process`]).
fn report_network_plan(
    log: &Logger,
    sigs: &[signatures::Signature],
    text: &[u8],
    v: &version::ClientVersion,
    image_len: u32,
) -> crate::hooks::found::HookPlan {
    #[allow(unused_mut)]
    let mut found = crate::hooks::found::HookPlan::locate(&crate::hooks::found::Scan {
        sigs,
        text,
        text_rva: v.text_rva,
        image_len,
        structural: structural(),
        build: v.file_version.as_deref().unwrap_or(""),
    });
    // Hooked from `DllMain`: the rescan cannot match its patched first bytes.
    #[cfg(target_arch = "x86_64")]
    if crate::hooks::gateway_send_text::early() {
        found.send_text = Ok(crate::hooks::found::Found {
            rva: crate::hooks::gateway_send_text::rva(),
            target: crate::hooks::found::GatewaySendText,
        });
    }
    for line in found.failures() {
        log.log(&line);
    }
    let plan = crate::plan::Plan::from_hooks(&found);
    // The network half only: every UI surface logs its own line when it installs.
    for line in plan.report_network() {
        log.log(&line);
    }
    log.log(if plan.all_in_process() {
        "network: every entry point found; an in-process launch runs here without the proxy"
    } else {
        "network: through the proxy for this launch"
    });
    found
}

/// An `in-process` launch (2.2.8): the loader runs the plugin chain (2.2.7). On other targets
/// than Windows x64 there is no detour, so nothing starts.
fn start_in_process(
    launched: &crate::choice::Launched,
    found: crate::hooks::found::HookPlan,
    text_hash: &str,
) {
    #[cfg(target_arch = "x86_64")]
    {
        // SAFETY: a null module name returns the host exe's base, mapped for the life of the
        // process.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let log: crate::hooks::guard::LogFn =
            std::sync::Arc::new(|l: &str| Logger::from_env().log(l));
        crate::start::start(
            launched,
            found,
            base..base + image_len() as usize,
            text_hash,
            log,
        );
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (launched, found, text_hash);
        Logger::from_env().log("in-process: not on this architecture; nothing hooked");
    }
}

/// The read-only gateway observer of a proxy launch (2.4.28), on the shared worker code.
fn install_gateway_observer(log: &Logger, found: &crate::hooks::found::HookPlan) {
    // SAFETY: a null module name returns the host exe's base, mapped for the life of the process.
    let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
    crate::worker::install_gateway_observer(log, found, base);
}

#[cfg(test)]
mod layout_gate_tests {
    use super::*;

    fn with(f: Option<&str>) -> version::ClientVersion {
        version::ClientVersion {
            file_version: f.map(str::to_string),
            text_hash: String::new(),
            text_rva: 0,
            text_len: 0,
        }
    }
    fn at(f: &str) -> version::ClientVersion {
        with(Some(f))
    }

    #[test]
    fn hooks_that_read_moved_layouts_stay_off_on_2498() {
        assert!(build_checked(&at("0.1.0.2208")).is_ok());
        assert!(build_checked(&at("0.1.0.2498")).is_ok());
        assert!(build_checked(&at("0.1.0.9999")).is_err());
        assert!(build_checked(&with(None)).is_err());
        assert!(layouts_adapted(&at("0.1.0.2208")).is_ok());
        let e = layouts_adapted(&at("0.1.0.2498")).unwrap_err();
        assert!(e.contains("0.1.0.2498"), "{e}");
        assert!(layouts_adapted(&with(None)).is_err());
    }

    #[test]
    fn the_settings_area_is_on_for_both_checked_builds_and_off_for_others() {
        assert!(settings_adapted(&at("0.1.0.2208")).is_ok());
        assert!(settings_adapted(&at("0.1.0.2498")).is_ok());
        assert!(settings_adapted(&at("0.1.0.7")).is_err());
        assert!(settings_adapted(&with(None)).is_err());
    }
}

#[cfg(test)]
mod plain_folder_icon_gate {
    #[test]
    fn the_folder_icon_stays_off_on_2_0_x_only() {
        assert!(super::crashes_on(Some("2.0.101321")));
        assert!(!super::crashes_on(Some("0.1.0.2498")));
        assert!(!super::crashes_on(None));
    }
}
