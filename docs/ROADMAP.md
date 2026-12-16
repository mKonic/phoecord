# PhoeCord roadmap

The plan from rebuilding the v0 codebase to a v1.0 release on Project Phoenix. How it all fits together: [`ARCHITECTURE.md`](ARCHITECTURE.md). Tick a box in the same PR that does the work. Task-level detail for the current phase: [`docs/phase-1/`](phase-1/README.md).

| Phase | When | Goal | Versions |
|:---|:---|:---|:---|
| **0. Foundation** | November 2026 | Workspace, docs, CI | ✅ |
| **1. Before the Phoenix Canary public beta** | until Canary ships | Network layer works on today's Discord, dynamic plugins, installer and loader prototypes, localization | `0.2` – `0.6` |
| **2. Phoenix Canary release** | 25.11.2026 – 12.12.2026 ✅ v1.0 released | Reverse engineering, signatures, UI hooks and themes, v1.0 (checks after the release: 2.5.1) | `0.7` – `1.0` |
| **3. After v1.0** | from 04.12.2026; 3.1.2, 3.1.3 and Linux (3.4.1–3.4.5) shipped in `1.0.0` | PDSTheme in the setup; the `1.x` plugins (3.2); Discord Phoenix on Linux (3.4, proxy-only in 1.0.0); macOS: discovery (P.92), proxy-only launch (P.93) merged and the UI layer (P.89) closed 2026-12-16, in `docs/phase-2-plugins/` | `1.0` (themes tab, saving as a PhoeCord theme, Linux), then `1.x` |

Phase 2 started 25.11.2026: Phoenix Canary is available on the owner's account. **v1.0 was released as `1.0.0` on 12.12.2026** (tag `v1.0.0`; release notes [`docs/releases/1.0.0.md`](releases/1.0.0.md)); fixes and new plugins since then shipped in `1.0.1` (12.12.2026), `1.0.2` (12.12.2026), `1.0.3`, `1.0.4` and `1.0.5` (all three 13.12.2026), `1.0.6` to `1.0.8` (13.12.2026 to 14.12.2026), `1.0.9`, `1.0.10` and `1.1.0` (14.12.2026) `1.1.1` (15.12.2026) and `1.2.0` (16.12.2026; release notes [`docs/releases/1.2.0.md`](releases/1.2.0.md) for the newest); what is still open in Phase 2 is 2.4.34 (the rest of Canary's locators and Stable 2.0.101652, ken, 1.x, urgent; on 16.12.2026 the message and channel menus of Stable 2.0.101652 still showed no PhoeCord entries live, a fix in progress); the checks of 2.5.1 are closed (owner, 2026-12-13 and 2026-12-15). Task-level detail: [`docs/phase-2/`](phase-2/README.md).

---

## Phase 0. Foundation ✅

- Audit of the v0 codebase and migration map: [`docs/phase-1/ai/spec.md`](phase-1/ai/spec.md)
- Cargo workspace: `core`, `proxy`, `plugin-runtime`, `plugin-sdk`, `plugins`, `loader`, `installer`, `cli`
- Ported `val`, `etf`, routes, `codec`, `ca`, `trust`, keeping the copyright
- Plugin API v1 (`Manifest`, `Event`, `Verdict`, `Host`) and `Chain`
- AOB scanner with tests
- README, CONTRIBUTING, SECURITY, CODE_OF_CONDUCT, issue and PR templates, CI on 3 OSes

---

## Phase 1. Before the Phoenix Canary public beta ✅

Closed 26.11.2026; the tasks still open then moved to Phase 2 (2.1.10, 2.2.11, 2.3.8, 2.3.9, 2.4.8). What each stage covers. Task status: the table in [`docs/phase-1/README.md`](phase-1/README.md).

### 1.1 Core refactor: the proxy on the new API · `0.2`

- Move `proxy.rs`, `rest.rs`, `gateway.rs` into `phoecord-proxy`, replace `App::on_*` with `Chain`
- A proxy `Host`: settings from `config.toml`, KV in the data folder, `self_id` from READY, rate-limited `notify`
- `config.toml`: free-form `[plugins.<id>]` sections instead of a field per plugin; keep live reload
- Move `state.rs` (account knowledge) behind `Host`, drop the global `Mutex` held for the whole chain
- CLI: `run`, `launch`, `setup`, `trust`, `untrust`, `plugins`, `enable`, `disable`, `toggle`, `paths`
- `selftest`: REST + Gateway (JSON/zlib, ETF/zstd) against the real Discord without logging in
- Recorded Gateway payloads without personal data for tests (`tests/fixtures/`)
- Benchmark: Gateway frame latency through the chain ≤ 1 ms p99 on a 5 MB READY
- Upstream proxy (SOCKS5 / HTTP) for the proxy's outgoing connections, so VPN and zapret setups keep working
- A transport boundary: the proxy is one backend of the plugin chain, so an in-process backend can be added without touching plugins

### 1.2 Built-in plugins on the Plugin API · `0.3`

- `no_track`
- `silent_typing`
- `unindent`
- `game_activity_toggle` (built in 1.2, removed on 2026-12-13)
- `relationship_notifier`
- `fake_nitro` (emoji; stickers and stream quality separately)
- `message_logger` (cache, deleted and edited, `phoecord log`)
- New: `clear_urls`, strip tracking parameters from outgoing messages
- New: PhoeCord slash commands (`/phoecord plugins`, `/phoecord toggle`), a local reply to `POST /interactions`
- `phoecord import-vencord` via the `vencord` field in manifests
- Vencord parity, network parts: every 🌐 plugin and the data part of every 🌐 + 🎨 plugin in [`docs/PLUGINS.md`](PLUGINS.md), including the owner's userplugins (tasks 1.2.10–1.2.19)

### 1.3 Dynamic plugin engine (WASM) · `0.4`

- `wit/phoecord.wit`: the `plugin` world (exports `on-event`, `wants`, `manifest`) and the `host` interface
- A `wasmtime` backend in `phoecord-plugin-runtime` behind the same `Chain`
- Limits: per-event epoch timeout, memory limit, disabling a plugin on panic
- Package format: `plugin.toml` + `plugin.wasm`, a `plugins/` folder in PhoeCord's data, hot loading
- Rights from the manifest (`events`, `notify`, `kv`): the host never passes a plugin what it did not subscribe to
- `phoecord-plugin-sdk`: bindings + the `#[phoecord::plugin]` macro, example `examples/hello-plugin`
- A TypeScript plugin template via `componentize-js`
- `clear_urls` built as a WASM plugin: proof that an external plugin works without rebuilding PhoeCord

### 1.4 GUI installer prototype · `0.5`

- `phoecord-installer`: find Stable / PTB / Canary on Windows, macOS, Linux (Flatpak, Snap)
- Install and remove the CA, autostart the proxy (service / LaunchAgent / systemd user unit)
- GUI on egui, as easy as the BetterDiscord and Vencord installers and better-looking: dark red theme, tabs, motion animations; a client list and "Install", "Uninstall", "Repair" buttons
- Terms of use that must be accepted before anything is installed
- A "Plugins" tab in the GUI: install a plugin from a file or a link (rights shown before install), switch plugins on and off, remove them; no terminal and no rebuild
- Full rollback: CA, DLL, autostart, folders, one button
- Releases with `SHA256SUMS` on GitHub Releases (unsigned, like Vencord)

### 1.5 DLL sideloading prototype · `0.6`

- `phoecord-loader` as `version.dll`: forward every export to `System32\version.dll` by full path
- `DllMain` with no work under the loader lock, a worker thread, logging to a file
- Client version detection (exe resources + `.text` hash), the `signatures/*.toml` format
- Inline detours + hook removal on unload
- Loader ↔ proxy IPC (named pipe): status, settings, events for the UI
- Reinstall after a Discord update (`app-x.y.z`)
- Check on today's client: the loader starts and shuts down without a single crash on 3 consecutive versions

### 1.6 GPUI (Zed) research

- A map of GPUI: `App`, `Window`, elements, how a frame is built, where the theme palette lives
- A test GPUI app built like Phoenix (release, LTO, strip) as a signature reference
- Which GPUI functions survive LTO and are recognisable in the binary (strings, panics, `type_name`)
- How Zed loads themes (JSON) and whether to expect the same from Phoenix
- Report `docs/research/gpui.md` with hook candidates: palette, settings tab list, message render

### 1.7 Localization: English and Russian · `0.6`

- `phoecord-i18n` helper on Fluent: per-crate `i18n/{en,ru}/main.ftl`, fallback to English
- `language` in `config.toml`, defaulting to the OS language
- CLI, notifications and installer strings moved into `.ftl`; Russian translation complete
- `Host::t()` and per-plugin `.ftl` files (Plugin API minor bump)
- CI check: every `en` key exists in `ru`

**Ready for Phase 2 when:** the network layer is stable on today's Discord, ≥ 8 plugins, a WASM plugin installs without a rebuild, the loader is proven on today's client, the GPUI report is done, the app speaks English and Russian.

---

## Phase 2. Phoenix Canary release

### 2.1 Phoenix reconnaissance · `0.7`

- Does Phoenix honour `HTTPS_PROXY` / the system proxy; does it trust the system store; does it pin
- Gateway encoding and compression in Phoenix (ETF? zstd?), new events and fields
- Choose how to reach the proxy (ARCHITECTURE.md, "Phoenix and the proxy") and implement it as the fallback
- Find Phoenix's network stack (TLS library, where Gateway frames and REST bodies are plain) for the in-process transport
- Import table: `version.dll` or `winhttp.dll` for sideloading; install path and update scheme
- `phoecord launch` and the installer find Phoenix

### 2.2 Reverse engineering and AOB signatures · `0.8`

- In-process transport on Phoenix: the plugin runtime linked into `version.dll`, hooks on the client's network read/write next to the UI hooks; no CA, no port, no extra process; the proxy stays as the fallback (ARCHITECTURE.md, "Two transports")
- The installer for Phoenix: put `version.dll` and the config in place, remove them on uninstall

- A Ghidra (and IDA) project on Phoenix Canary: GPUI symbols imported from the reference build (1.6)
- Signatures: theme palette, settings tab list, message render, HTTP client creation (if 2.1 needs it)
- Every signature is unique and verified on two adjacent builds
- CI check of signatures on `.text` dumps (dumps kept outside the repository)
- Signature updates without rebuilding the loader; the rule "new Canary build → signatures within 48 hours"

### 2.3 UI hooks and theme engine

The in-client UI exists only on Phoenix. On today's Electron client PhoeCord stays network-only (CLI and installer for control); no Electron UI is planned. · `0.9`

- Theme engine: `theme.toml` → GPUI palette, live switching
- 3 built-in themes + import of Vencord themes where they translate to a palette
- A "PhoeCord" tab in the client's settings: enable plugins, edit their settings, install and remove plugin packages with their rights shown first (English and Russian)
- `MessageLogger` in the UI: deleted messages struck through, edit history on hover
- Degradation verified: unknown build → network only, no crashes

### 2.4 Release v1.0 · `1.0` ✅ released 12.12.2026

The goal is full Vencord parity on Phoenix, visual plugins and panels included: every 🎨 plugin and every Vencord panel (settings, plugin list, plugin settings, modals) gets a Phoenix implementation. v1.0 is a release cut, not a scope limit: every 🌐 and 🌐 + 🎨 plugin of [`docs/PLUGINS.md`](PLUGINS.md) complete (network and on-screen parts), the theme engine, the PhoeCord settings panels, and the 30 most-used 🎨 plugins. The remaining 🎨 plugins follow in 1.x releases. The top 10, which must work first:

| # | Plugin | Layer | Status |
|---:|:---|:---|:---|
| 1 | MessageLogger | Network + UI | ✅ network (1.2.6; Phoenix in-process 2.4.1), ✅ UI data, ✅ row drawn (2.4.9, not checked live), ✅ history window (2.4.10, in 0.9.0) |
| 2 | FakeNitro | Network | ✅ emoji and stickers; the stream quality bypass (`enableStreamQualityBypass`, in 0.10.4) opens the client's own quality gates on Stable 2.0.101321, not checked live; what is sent to the voice gateway is not changed |
| 3 | NoTrack | Network | ✅ |
| 4 | ClearURLs | Network | ✅ native (1.2.7); WASM build is 1.3.8 |
| 5 | SilentTyping | Network | ✅ |
| 6 | ShowHiddenChannels | Network + UI | ⛔ removed (owner's ruling, 2026-11-26) |
| 7 | Translate | Network + UI | ✅ network (`/phoecord translate`, auto-translate; Phoenix in-process 2.4.1), ✅ UI data, ✅ translation, "Dismiss" and hover button on the row (2.4.9, not checked live), ✅ chat bar button (2.4.11) and window (2.4.10, in 0.9.0) |
| 8 | PlatformIndicators | Network + UI | ✅ data (`/phoecord platforms`; Phoenix in-process 2.4.1; for the UI, 2.4.9), ✅ pills on the profile and member list (2.4.9, not checked live) |
| 9 | PermissionsViewer | UI | ✅ data, ✅ chips on the profile (2.4.9, not checked live), ✅ popout and modal (2.4.10, in 0.9.0); the button beside the roles was 2.4.16, now P.1 of [`docs/phase-2-plugins/`](phase-2-plugins/README.md) (ken) |
| 10 | ViewIcons | UI | ✅ data, ✅ picture buttons on the profile (2.4.9, not checked live), ✅ image window (2.4.10, in 0.9.0); ✅ a click on the client's own avatar (2.4.16); the banner and group DM icons are P.1 of [`docs/phase-2-plugins/`](phase-2-plugins/README.md) (ken; the banner click in PR #505) |

- The plugins above work on Phoenix Canary, network and UI parts (2.4.9, 2.4.10), and their network parts on today's client: every plugin of the v1.0 scope (`docs/PLUGINS.md`, release `v1.0`) is ready before the release; Decor, USRBG and the others marked `—` stay out (owner's rulings, 2026-11-30, 2026-11-26)
- The rest of the v1.0 scope above
- The PhoeCord app's new look: opening, onboarding, tabs, colours, backgrounds and motion (2.4.19, ken)
- Docs for third-party developers in `docs/plugins/`: quick start (Rust and TypeScript), event reference, rights, publishing, localizing a plugin
- Plugin API stabilization: `API_VERSION = 1` is frozen, changes are minor-only
- Installer 1.0 for Windows; macOS and Linux with the network layer (in 1.0.0 Linux also got the UI layer on Phoenix Stable through the proxy, Phase 3 stage 3.4)
- Security audit of the CA, the proxy and the loader before release
- A GitHub release with binaries, `SHA256SUMS` and `docs/CHANGELOG.md`

---

## Phase 3. After v1.0

Planned for after the v1.0 release (owner's ruling, 2026-12-04); the themes tab (3.1.2) and saving as a PhoeCord theme (3.1.3) shipped with v1.0 (owner's ruling, 2026-12-04), 3.1.4 was done before it; Linux (stage 3.4, ruling 2026-12-11) shipped in 1.0.0 as well. Task-level detail: [`docs/phase-3/`](phase-3/README.md).

### 3.1 PDSTheme in the setup

Owners (owner's ruling, 2026-12-04): **ken**, the UI and the RE (the egui editors and live preview, and his own RE in his own Ghidra for whatever Phoenix needs to draw a theme) and saving as a PhoeCord theme with the mapping onto the 2.3.1 tokens (3.1.3); **Nanda**, everything else (the CSS generator, presets, randomizer and `.pds.json` projects in Rust, the credits and licence notices, the UI sounds' licence).

**PDSTheme in the setup** (owner's words relayed by ken, 2026-11-28: "После релиза: интеграция полного функционала этой программы: https://github.com/PrikolProvider/PDSTheme в наш setup, с указанием в credits в программе и на сайте" (translated: "after the release: integrate the full functionality of this program into our setup, credited in the program and on the site")): [PDSTheme](https://github.com/PrikolProvider/PDSTheme) (MIT, PrikolProvider) is a visual theme studio for Vencord / Vesktop: six editors (general, typography, colours, background, shapes, effects), a live Discord preview, 8 presets, a palette randomizer, `.pds.json` projects, a background image embedded in the CSS, custom CSS on top, CSS export. It is Python + PySide6 / QML; the setup is Rust + egui, so "integrate" means a port into a themes tab of `phoecord-installer-gui` (the CSS generator `pds/cssgen.py`, ~1,500 lines, the presets and the randomizer to Rust; the editors and preview to egui), not bundling Python and Qt. The result is saved as a PhoeCord theme: on Electron clients the CSS works as is (the `phoecord theme` path); on Phoenix there is no CSS, so the theme's values map onto the 2.3.1 token palette, and what has no token there (blur, background image, custom CSS) is Electron only until the theme engine can draw it. Credits: PDSTheme with its MIT notice in `NOTICE` and `LICENSES/`, a line in the setup's Credits section (today the repository link alone, per the owner's PR #66 review) and a `THANKS` entry on the site's credits page (`site/src/lib/credits.ts`, en + ru). Open: the licence of PDSTheme's UI sounds (none stated) before any are shipped; its JetBrains Mono Nerd Font is OFL-1.1, the setup already has its own font.

---

## Later (after 1.0)

- **Every check, by everyone together** (task 2.5.1, owner's ruling, 2026-11-29; closed 2026-12-13, what was not checked stays unchecked): every plugin on Phoenix and today's clients, `phoecord check` on new Phoenix builds, and real Windows, macOS and Linux machines, Desktop Phoenix on Linux and macOS included (2.1.3, 2.1.4; owner's ruling, 2026-11-27), the installers and the 0.5.1 macOS fixes.

- **Built-in DPI bypass for Discord** (owner's ruling, 2026-11-27): Discord reachable from Russian networks without a separate tool, switched on in the installer, touching Discord's traffic only (its domains, IPs and voice UDP ports; other programs untouched). Based on Flowseal's [zapret-discord-youtube](https://github.com/Flowseal/zapret-discord-youtube) (MIT; `winws.exe` and WinDivert from bol-van's zapret), Windows first. The driver needs administrator rights: one UAC prompt and a service when it is turned on. The strategy is picked automatically (Flowseal ships many because providers differ). Updates, proposed and not ruled: binaries and strategies pinned in PhoeCord and shipped through its own signed updates, a daily workflow opening a PR when Flowseal releases (its archives are unsigned and hold a kernel driver), only the Discord domain/IP lists fetched from Flowseal directly and checked. Advertising bypass tools is banned in Russia; using one is not, for individuals, today.

- A third-party plugin catalogue with rights and signature checks.
- UI plugins through WASM: declarative elements the loader turns into GPUI.
- The UI layer on Linux is in 1.0.0 (Phase 3, stage 3.4, ruling 2026-12-11), proxy-only; left for Linux: the in-process transport (3.4.6), CharacterCounter's reader (Windows only; the plugin is back since 1.0.2, off by default), streamer mode's automatic switch and the owner crown. The UI layer on macOS (Apple Silicon): P.89 of [`docs/phase-2-plugins/`](phase-2-plugins/README.md), the settings page and the first plugins merged in #884, themes (#887), ColorSighted, DontRoundMyTimestamps and HideNitroClutter's rows (#903) after it, the plugins with x86-64-only locators (the context-menu plugins, member rows, the user panel) still to port.
- **CSS themes on Phoenix (unreleased, after 1.1.1):** Midnight's palette is a built-in theme, a theme's `[elements]` CSS rules style Discord's own panels ([`docs/element-rules.md`](element-rules.md), Windows x64 Stable first), `phoecord theme elements on|off|dump|reset|tree` records the element IDs to write them against, and PhoeCord's own overlay containers have IDs. Still to do: Midnight's selector rules and layout (its islands), and the other OSes' locators for the element rules where they miss.
- More languages after English and Russian.
- The remaining 🎨 plugins of `docs/PLUGINS.md` until full Vencord parity: the 59 `1.x` plugins were Phase 3, stage 3.2 (tasks 3.2.1–3.2.6, added 2026-12-04), and are now P.26–P.79 of [`docs/phase-2-plugins/`](phase-2-plugins/README.md) or Phase 2's 2.4.27 (ruling 2026-12-07).
