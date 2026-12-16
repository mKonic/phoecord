//! What the Linux constructor decides before the client's `main` (task 3.4.3): whether this
//! process is the one to work in, and how.
//!
//! `LD_PRELOAD` is inherited: the shell running Phoenix's `Discord` script, Phoenix itself, and
//! every program Phoenix starts (a browser for a link, `xdg-open`, a crash reporter, its web view
//! host) all load the shared object. Only the client's own executable gets the loader: not when it
//! runs as a probe ([`NOT_CLIENT_ARGS`]), and as the web view host only for the frame scripts. In
//! any other process the constructor returns at once and the library just sits there. The
//! variable is left set, so a Phoenix that restarts itself comes back with the loader, as on
//! Windows through `phoecord launch` (`crate::choice::ENV_LAUNCHER`).
//!
//! Plain string logic over what the constructor hands in: built and tested on every OS.

use crate::choice::{ENV_GATE_ONLY, Launched, gate_only_value};

/// Set to `0` to keep the loader out of a process it would otherwise start in (a test launch with
/// the variable set by hand, say).
pub const ENV_OFF: &str = "PHOECORD_LOADER";

/// What the constructor does in this process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Start {
    /// Not the client (or turned off): nothing at all, not even a log line.
    StayOut(&'static str),
    /// Phoenix's web view host ([`CEF_HOST_ARG`]): only the plugins' frame scripts
    /// (`crate::hooks::cef_scripts`).
    CefHost,
    /// The client: the early hooks, then the worker.
    Run {
        gate_only: bool,
        /// What `phoecord launch` chose; `None` when the variable was set by hand.
        launched: Option<Launched>,
    },
}

/// The client's executable on Linux, in every channel: `bin/discord-phoenix`.
pub const CLIENT_EXE: &str = "discord-phoenix";

/// Whether `file_name`, the executable's (`/proc/self/exe`), is the client's: exactly
/// [`CLIENT_EXE`]. Phoenix's own helpers (`lib/discord-phoenix/discord-desktop-crash-handler`,
/// live 2026-12-11) inherit `LD_PRELOAD` too and must stay out.
pub fn is_client_exe(file_name: &str) -> bool {
    file_name == CLIENT_EXE
}

/// The argument Phoenix starts its web view host with: the client's own executable again, as a
/// separate process that runs CEF for embeds and activities (live, 2.0.101652). It is not a
/// Chromium helper (no `--type=`). It gets [`Start::CefHost`], the frame scripts alone, not the
/// client's loader: the plugin engine, hooks and worker have nothing to do in a process that
/// draws none of the client.
pub const CEF_HOST_ARG: &str = "--webview-cef-host";

/// The other ways Phoenix starts its own executable for something else than the client: a probe
/// of GStreamer's Vulkan support at every start (`/proc/self/exe --gst-vulkan-probe`, live
/// 2.0.101652, which got the whole loader for its fraction of a second), and the probes of the
/// web view host and its helper (from the executable's strings). Each one is matched as the
/// argument itself or with `=value` after it.
pub const NOT_CLIENT_ARGS: [&str; 4] = [
    CEF_HOST_ARG,
    "--gst-vulkan-probe",
    "--discord-host-probe",
    "--discord-helper-probe",
];

/// Whether `arg` is one of [`NOT_CLIENT_ARGS`].
fn is_not_client_arg(arg: &str) -> bool {
    NOT_CLIENT_ARGS.iter().any(|a| {
        arg.strip_prefix(a)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('='))
    })
}

/// The decision, from the executable's file name, the process's arguments and its environment.
pub fn decide(
    exe_name: Option<&str>,
    args: &[String],
    get: impl Fn(&str) -> Option<String>,
) -> Start {
    if get(ENV_OFF).is_some_and(|v| v.trim() == "0") {
        return Start::StayOut("turned off by PHOECORD_LOADER=0");
    }
    let Some(name) = exe_name else {
        return Start::StayOut("no executable name");
    };
    if !is_client_exe(name) {
        return Start::StayOut("not the Discord client");
    }
    // A helper process of the client (Chromium-style `--type=`), as on Windows.
    if args
        .iter()
        .any(|a| crate::version::is_child_process(a.as_str()))
    {
        return Start::StayOut("a helper process of the client");
    }
    if args.iter().any(|a| a == CEF_HOST_ARG) {
        return Start::CefHost;
    }
    if args.iter().any(|a| is_not_client_arg(a)) {
        return Start::StayOut("one of the client's probes");
    }
    Start::Run {
        gate_only: gate_only_value(get(ENV_GATE_ONLY).as_deref()),
        launched: Launched::from_vars(&get),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::choice::{ENV_MODE, Mode};
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let m: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k| m.get(k).cloned()
    }

    #[test]
    fn only_the_client_s_executable_is_worked_in() {
        assert!(is_client_exe("discord-phoenix"));
        assert!(!is_client_exe("discord-desktop-crash-handler"));
        assert!(!is_client_exe("Discord"));
        assert!(!is_client_exe("sh"));
        assert!(!is_client_exe("firefox"));
        assert!(!is_client_exe("disc"));
        let none = env(&[]);
        assert_eq!(
            decide(Some("bash"), &[], &none),
            Start::StayOut("not the Discord client")
        );
        assert_eq!(
            decide(None, &[], &none),
            Start::StayOut("no executable name")
        );
        let helper = ["discord-phoenix".to_string(), "--type=gpu".to_string()];
        assert_eq!(
            decide(Some("discord-phoenix"), &helper, &none),
            Start::StayOut("a helper process of the client")
        );
        let host = ["/proc/self/exe".to_string(), CEF_HOST_ARG.to_string()];
        assert_eq!(
            decide(Some("discord-phoenix"), &host, &none),
            Start::CefHost
        );
        for arg in [
            "--gst-vulkan-probe",
            "--discord-host-probe=3",
            "--discord-helper-probe=/tmp/x",
        ] {
            let probe = ["/proc/self/exe".to_string(), arg.to_string()];
            assert_eq!(
                decide(Some("discord-phoenix"), &probe, &none),
                Start::StayOut("one of the client's probes"),
                "{arg}"
            );
        }
        assert!(!is_not_client_arg("--webview-cef-hostess"));
        assert!(!is_not_client_arg("--proxy-server=http://127.0.0.1:1"));
    }

    #[test]
    fn the_launch_s_variables_are_read() {
        let args = ["discord-phoenix".to_string()];
        assert_eq!(
            decide(Some("discord-phoenix"), &args, env(&[])),
            Start::Run {
                gate_only: false,
                launched: None
            }
        );
        let proxy = env(&[(ENV_MODE, "proxy")]);
        match decide(Some("discord-phoenix"), &args, proxy) {
            Start::Run {
                gate_only: false,
                launched: Some(l),
            } => assert_eq!(l.mode, Mode::Proxy),
            other => panic!("{other:?}"),
        }
        let gate = env(&[(ENV_GATE_ONLY, "1")]);
        assert_eq!(
            decide(Some("discord-phoenix"), &args, gate),
            Start::Run {
                gate_only: true,
                launched: None
            }
        );
        let off = env(&[(ENV_OFF, "0"), (ENV_MODE, "proxy")]);
        assert!(matches!(
            decide(Some("discord-phoenix"), &args, off),
            Start::StayOut(_)
        ));
    }
}
