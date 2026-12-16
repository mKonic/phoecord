//! The Windows clipboard, for the texts plugins' menu entries copy (task 2.4.14: CopyUserURLs,
//! BetterRoleContext), and the paste into the client's message box (GifPaste; QuickMention,
//! P.42). `user32` is already imported by the loader; nothing is loaded for it.

/// Puts `text` on the clipboard as Unicode text. `false` when the clipboard is held by another
/// window or the copy failed (on macOS and Linux: when no clipboard tool could take it).
pub fn copy_text(text: &str) -> bool {
    #[cfg(windows)]
    {
        windows::copy(text)
    }
    // macOS (P.89): `pbcopy` reads the text on its input and puts it on the general pasteboard.
    #[cfg(target_os = "macos")]
    {
        piped("pbcopy", &[], text)
    }
    // Linux: the desktop's clipboard tool, which reads the text on its input and keeps serving it
    // from a process of its own: `wl-copy` on Wayland, else `xclip` or `xsel` on X11.
    #[cfg(target_os = "linux")]
    {
        let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
        (wayland && piped("wl-copy", &[], text))
            || piped("xclip", &["-selection", "clipboard"], text)
            || piped("xsel", &["--clipboard", "--input"], text)
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = text;
        false
    }
}

/// Hands `text` to `program`'s input; `false` when it could not be run or failed.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn piped(program: &str, args: &[&str], text: &str) -> bool {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let Ok(mut child) = Command::new(program)
        .args(args)
        .env("LANG", "en_US.UTF-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let wrote = child
        .stdin
        .take()
        .is_some_and(|mut stdin| stdin.write_all(text.as_bytes()).is_ok());
    child.wait().is_ok_and(|s| s.success()) && wrote
}

use std::sync::atomic::{AtomicU32, Ordering};

/// The client's process id when the plugins run in another process (the proxy transport: the
/// loader's `hello` carries it); 0 while unknown or in an in-process launch.
static CLIENT_PID: AtomicU32 = AtomicU32::new(0);

/// Tells [`paste_text`] which process is the client, for a process that does not host it
/// (`phoecord.exe` on the proxy transport): a window of that process in front counts as the
/// client's, as one of this process does.
pub fn set_client_pid(pid: u32) {
    CLIENT_PID.store(pid, Ordering::Relaxed);
}

/// Whether a window owned by process `owner` is the client's: this process's own (an in-process
/// launch) or the client process the loader named ([`set_client_pid`]).
pub fn is_client_window(owner: u32, own: u32, client: u32) -> bool {
    owner != 0 && (owner == own || (client != 0 && owner == client))
}

/// Puts `text` in the client's message box: on the clipboard, then Ctrl+V to the client after
/// [`SETTLE`], once a menu or picker that had the keyboard has closed. Only while the client is in
/// front (a window of this process, or of the client's process on the proxy transport): `false` otherwise, before anything
/// is copied, and when the copy failed. The text stays on the clipboard. Elsewhere than on
/// Windows, always `false`.
pub fn paste_text(text: &str) -> bool {
    #[cfg(windows)]
    {
        windows::ours() && windows::copy(text) && windows::paste_later()
    }
    #[cfg(not(windows))]
    {
        let _ = text;
        false
    }
}

/// How long [`paste_text`] waits before Ctrl+V: a menu or the GIF picker has closed and given the
/// message box the keyboard back by then.
pub const SETTLE: std::time::Duration = std::time::Duration::from_millis(150);

#[cfg(windows)]
mod windows {
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VK_CONTROL,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId,
    };

    const V: u16 = 0x56;

    /// Whether the window in front belongs to this process or to the client's.
    pub fn ours() -> bool {
        let mut owner = 0;
        // SAFETY: both calls only read; `owner` outlives the second.
        let own = unsafe {
            GetWindowThreadProcessId(GetForegroundWindow(), &mut owner);
            GetCurrentProcessId()
        };
        super::is_client_window(owner, own, super::CLIENT_PID.load(super::Ordering::Relaxed))
    }

    fn key(vk: u16, flags: u32) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }

    /// Ctrl+V after [`super::SETTLE`] on a thread of its own, only if a window of this process is
    /// still in front then. `true` once the thread is started.
    pub fn paste_later() -> bool {
        std::thread::Builder::new()
            .name("phoecord-paste".into())
            .spawn(|| {
                std::thread::sleep(super::SETTLE);
                if !ours() {
                    return;
                }
                let keys = [
                    key(VK_CONTROL, 0),
                    key(V, 0),
                    key(V, KEYEVENTF_KEYUP),
                    key(VK_CONTROL, KEYEVENTF_KEYUP),
                ];
                // SAFETY: four initialised keyboard inputs of the size given.
                unsafe {
                    SendInput(keys.len() as u32, keys.as_ptr(), size_of::<INPUT>() as i32);
                }
            })
            .is_ok()
    }

    use windows_sys::Win32::Foundation::{GlobalFree, HANDLE};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock,
    };

    /// `CF_UNICODETEXT`.
    const UNICODE_TEXT: u32 = 13;
    /// How many times [`copy`] tries to open the clipboard, and the pause between tries.
    const OPEN_ATTEMPTS: u32 = 10;
    const OPEN_PAUSE: std::time::Duration = std::time::Duration::from_millis(15);

    pub fn copy(text: &str) -> bool {
        let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
        let bytes = wide.len() * 2;
        // SAFETY: the clipboard is opened without an owner window and closed on every path; the
        // block is allocated, filled within its `bytes` and unlocked before it is handed over, and
        // freed only when the clipboard did not take it.
        unsafe {
            // Another program (a clipboard manager, the client itself) may hold the clipboard for
            // a moment, most often right after it changed: try again a few times before giving up.
            let mut opened = false;
            for attempt in 0..OPEN_ATTEMPTS {
                if OpenClipboard(std::ptr::null_mut()) != 0 {
                    opened = true;
                    break;
                }
                if attempt + 1 < OPEN_ATTEMPTS {
                    std::thread::sleep(OPEN_PAUSE);
                }
            }
            if !opened {
                return false;
            }
            let done = 'copy: {
                if EmptyClipboard() == 0 {
                    break 'copy false;
                }
                let block = GlobalAlloc(GMEM_MOVEABLE, bytes);
                if block.is_null() {
                    break 'copy false;
                }
                let at = GlobalLock(block) as *mut u16;
                if at.is_null() {
                    GlobalFree(block);
                    break 'copy false;
                }
                std::ptr::copy_nonoverlapping(wide.as_ptr(), at, wide.len());
                GlobalUnlock(block);
                if SetClipboardData(UNICODE_TEXT, block as HANDLE).is_null() {
                    GlobalFree(block);
                    break 'copy false;
                }
                true
            };
            CloseClipboard();
            done
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_client_in_front_is_ours_in_process_and_on_the_proxy() {
        // In process: the client is this process.
        assert!(is_client_window(10, 10, 0));
        // Proxy transport: the client is the process the loader named.
        assert!(is_client_window(20, 10, 20));
        // Another program in front is never ours; nor is no window at all.
        assert!(!is_client_window(30, 10, 20));
        assert!(!is_client_window(30, 10, 0));
        assert!(!is_client_window(0, 10, 0));
    }
}
