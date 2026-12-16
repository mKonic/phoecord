//! NoSystemBadge (task P.64): no unread badge on the taskbar button and no unread picture in the
//! tray (Vencord: NoSystemBadge, "Disables the taskbar and system tray unread count badge").
//!
//! Two detours, both found by `phoecord_sigs::locate::system_badge`, each two instructions before
//! the client's own code, so they keep every argument register, the stack and the return value
//! as they are:
//!
//! - on the client's wrapper of `ITaskbarList3::SetOverlayIcon(this, hwnd, icon, description)`:
//!   `icon` (`r8`) becomes null, which Windows reads as "no overlay", so each badge update the
//!   client makes clears the overlay instead;
//! - on the tray picture picker, `fn(out, state: u8, ...)`: the unread state (`dl`) becomes the
//!   plain one, so the tray keeps `tray.png` while the other states (connected, speaking, muted,
//!   deafened) stay. The two states come from the locator ([`Tray`]).
//!
//! The detours go in right after the structural locators, before the rest of the loader's hooks
//! (`entry.rs`), and then [`clear_shown`] takes off an overlay the client set before they were in:
//! the client sets it again only when its unread count changes, so a badge drawn at start stayed
//! until then (7medic, 2026-12-16, on 1.2.0: "hide badges" did nothing).
//!
//! Windows only. Off until `[plugins.no_system_badge] enabled = true`. Read when the client
//! starts: a change needs a client restart. Not checked live (2.5.1).

use phoecord_transport::config::Config;

/// The plugin's table in `config.toml`.
pub const ID: &str = "no_system_badge";

/// Whether the user switched it on.
pub fn wanted(cfg: &Config) -> bool {
    cfg.is_enabled(ID)
}

/// The tray picker's states, from `phoecord_sigs::locate::system_badge::TrayIcon`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tray {
    /// The picker's entry.
    pub picker: usize,
    /// The state that shows the unread picture.
    pub unread: u8,
    /// The state that shows the plain picture.
    pub plain: u8,
}

/// What the tray detour hands on for `state`: the plain state for the unread one, else `state`.
/// The detour does this in two instructions; this is its rule, for the tests.
pub const fn tray_state(state: u8, unread: u8, plain: u8) -> u8 {
    if state == unread { plain } else { state }
}

#[cfg(all(windows, target_arch = "x86_64"))]
mod detour {
    use super::Tray;
    use crate::hook::{HookError, HookSet};
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsWindowVisible,
    };
    use windows_sys::core::{GUID, HRESULT};

    static OVERLAY_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
    static TRAY_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
    static TRAY_UNREAD: AtomicU8 = AtomicU8::new(u8::MAX);
    static TRAY_PLAIN: AtomicU8 = AtomicU8::new(u8::MAX);

    /// `SetOverlayIcon(this, hwnd, icon, description)` with `icon` null.
    #[unsafe(naked)]
    unsafe extern "C" fn overlay_entry() {
        std::arch::naked_asm!(
            "xor r8d, r8d",
            "jmp qword ptr [rip + {original}]",
            original = sym OVERLAY_ORIGINAL,
        );
    }

    /// The tray picker with its unread state (`dl`) made the plain one.
    #[unsafe(naked)]
    unsafe extern "C" fn tray_entry() {
        std::arch::naked_asm!(
            "cmp dl, byte ptr [rip + {unread}]",
            "jne 2f",
            "mov dl, byte ptr [rip + {plain}]",
            "2:",
            "jmp qword ptr [rip + {original}]",
            unread = sym TRAY_UNREAD,
            plain = sym TRAY_PLAIN,
            original = sym TRAY_ORIGINAL,
        );
    }

    /// Adds the detours of the parts found to `set`: the overlay wrapper at `overlay`, the tray
    /// picker per `tray`. Not installed until the set is.
    ///
    /// # Safety
    /// `overlay` must be the entry of the client's `ITaskbarList3::SetOverlayIcon` wrapper (Win64:
    /// `rcx` the interface, `rdx` the window, `r8` the icon, `r9` the description), and
    /// `tray.picker` the entry of its tray picture picker taking its state in `dl`, as the
    /// structural locator finds them in this image.
    pub unsafe fn prepare(
        set: &mut HookSet,
        overlay: Option<usize>,
        tray: Option<Tray>,
    ) -> Result<(), HookError> {
        if let Some(entry) = overlay {
            // SAFETY: forwarded from the caller's contract; the detour changes only `r8`, an
            // argument the wrapper reads as a handle, and jumps on with the rest as it came.
            let hook = unsafe { set.add(entry as *const (), overlay_entry as *const ()) }?;
            OVERLAY_ORIGINAL.store(hook.original() as usize, Ordering::Release);
        }
        if let Some(tray) = tray {
            TRAY_UNREAD.store(tray.unread, Ordering::Release);
            TRAY_PLAIN.store(tray.plain, Ordering::Release);
            // SAFETY: forwarded from the caller's contract; the detour changes only `dl`, the
            // state the picker indexes its table of names with, to another state of that table.
            let hook = unsafe { set.add(tray.picker as *const (), tray_entry as *const ()) }?;
            TRAY_ORIGINAL.store(hook.original() as usize, Ordering::Release);
        }
        Ok(())
    }

    /// `CLSID_TaskbarList`, `{56FDF344-FD6D-11D0-958A-006097C9A090}`.
    const CLSID_TASKBAR_LIST: GUID = GUID {
        data1: 0x56FD_F344,
        data2: 0xFD6D,
        data3: 0x11D0,
        data4: [0x95, 0x8A, 0x00, 0x60, 0x97, 0xC9, 0xA0, 0x90],
    };
    /// `IID_ITaskbarList3`, `{EA1AFB91-9E28-4B86-90E9-9E9F8A5EEFAF}`.
    const IID_TASKBAR_LIST3: GUID = GUID {
        data1: 0xEA1A_FB91,
        data2: 0x9E28,
        data3: 0x4B86,
        data4: [0x90, 0xE9, 0x9E, 0x9F, 0x8A, 0x5E, 0xEF, 0xAF],
    };
    /// `ITaskbarList3`'s vtable slots used here: IUnknown's `Release`, ITaskbarList's
    /// `HrInit` and `SetOverlayIcon` (IUnknown 3, ITaskbarList 5, ITaskbarList2 1, then nine of
    /// ITaskbarList3 before it: slot 18, the `+0x90` the locator reads).
    const SLOT_RELEASE: usize = 2;
    const SLOT_HR_INIT: usize = 3;
    const SLOT_SET_OVERLAY_ICON: usize = 18;

    type Release = unsafe extern "system" fn(*mut c_void) -> u32;
    type HrInit = unsafe extern "system" fn(*mut c_void) -> HRESULT;
    type SetOverlayIcon =
        unsafe extern "system" fn(*mut c_void, HWND, *mut c_void, *const u16) -> HRESULT;

    struct Windows {
        pid: u32,
        found: Vec<HWND>,
    }

    unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> i32 {
        // SAFETY: `lparam` is the `&mut Windows` `shown_windows` passed to `EnumWindows`.
        let windows = unsafe { &mut *(lparam as *mut Windows) };
        let mut pid = 0u32;
        // SAFETY: plain Win32 calls on a window handle `EnumWindows` gave us.
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == windows.pid
                && IsWindowVisible(hwnd) != 0
                && GetWindow(hwnd, GW_OWNER).is_null()
            {
                windows.found.push(hwnd);
            }
        }
        1
    }

    /// This process's visible top-level windows without an owner: the ones with a taskbar button.
    fn shown_windows() -> Vec<HWND> {
        let mut windows = Windows {
            // SAFETY: no arguments.
            pid: unsafe { GetCurrentProcessId() },
            found: Vec::new(),
        };
        // SAFETY: `visit` only uses `lparam` as the `Windows` that outlives this call.
        unsafe { EnumWindows(Some(visit), &mut windows as *mut Windows as LPARAM) };
        windows.found
    }

    /// Clears the overlay the client may have put on its taskbar buttons before the detour was
    /// in: the client sets it again only when its unread count changes, so a badge drawn at start
    /// (from its cache, or from `READY` while the structural locators ran) would stay. Each of
    /// this process's windows gets `SetOverlayIcon(hwnd, NULL, NULL)` from a `TaskbarList` of
    /// our own (the overlay is kept by the shell per window, not per instance). Returns how many
    /// windows were cleared. Call it on a thread of our own: it initialises COM there.
    pub fn clear_shown() -> Result<usize, String> {
        let windows = shown_windows();
        if windows.is_empty() {
            return Ok(0);
        }
        // SAFETY: balanced with `CoUninitialize` below when it succeeds (S_OK or S_FALSE).
        let init = unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
        let result = clear_on(&windows);
        if init >= 0 {
            // SAFETY: the matching call for the successful `CoInitializeEx` above; the
            // interface was released inside `clear_on`.
            unsafe { CoUninitialize() };
        }
        result
    }

    fn clear_on(windows: &[HWND]) -> Result<usize, String> {
        let mut list: *mut c_void = std::ptr::null_mut();
        // SAFETY: `list` receives an owned interface pointer on success.
        let hr = unsafe {
            CoCreateInstance(
                &CLSID_TASKBAR_LIST,
                std::ptr::null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_TASKBAR_LIST3,
                &mut list,
            )
        };
        if hr < 0 || list.is_null() {
            return Err(format!(
                "CoCreateInstance(TaskbarList) failed: 0x{:08X}",
                hr as u32
            ));
        }
        // SAFETY: `list` is a live `ITaskbarList3`; its first field is the vtable, whose slots
        // are the documented order above. One reference is ours and released last.
        unsafe {
            let vtbl = *(list as *const *const usize);
            let slot = |i: usize| *vtbl.add(i);
            let release: Release = std::mem::transmute(slot(SLOT_RELEASE));
            let hr_init: HrInit = std::mem::transmute(slot(SLOT_HR_INIT));
            let set_overlay: SetOverlayIcon = std::mem::transmute(slot(SLOT_SET_OVERLAY_ICON));
            let hr = hr_init(list);
            if hr < 0 {
                release(list);
                return Err(format!("HrInit failed: 0x{:08X}", hr as u32));
            }
            let cleared = windows
                .iter()
                .filter(|&&hwnd| {
                    set_overlay(list, hwnd, std::ptr::null_mut(), std::ptr::null()) >= 0
                })
                .count();
            release(list);
            Ok(cleared)
        }
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub use detour::{clear_shown, prepare};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_unread_state_turns_plain() {
        // Stable 2.0.101652: tray, unread, connected, speaking, muted, deafened.
        let (unread, plain) = (1, 0);
        assert_eq!(tray_state(unread, unread, plain), plain);
        for other in [0, 2, 3, 4, 5] {
            assert_eq!(tray_state(other, unread, plain), other);
        }
    }

    #[test]
    fn it_is_off_until_switched_on() {
        let mut cfg = Config::default();
        assert!(!wanted(&cfg));
        cfg.set_enabled(ID, true).unwrap();
        assert!(wanted(&cfg));
    }
}
