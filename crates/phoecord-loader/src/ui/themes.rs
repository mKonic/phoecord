//! The themes page inside PhoeCord's own settings tab (task 2.3.22): list, preview, switch,
//! import (2.3.1, 2.3.2).
//!
//! `docs/phase-2/README.md`'s scoping note (confirmed, 2026-11-27) stands: this page is
//! PhoeCord's own, drawn by the same native settings page `ui::settings` already builds
//! (task 2.3.3) — it needs no Phoenix function of its own, only data. Like `ui::settings`
//! and `ui::packages`, everything here is plain data; the native page only draws it.
//!
//! * [`page`]: every `*.toml` in a themes directory, each with a short colour preview and
//!   whether it is the active one — the one whose contents are what the active file (the file
//!   [`crate::theme::ThemeWatcher`] polls) holds now, so the mark survives a restart with
//!   nothing else stored. A file that fails to parse is left off the list rather than shown
//!   broken — `themes/default.toml` and friends are tested elsewhere ([`crate::theme`]) to
//!   never be one of those. The active file itself is never listed, even when it sits in the
//!   themes directory.
//! * [`select`]: makes a theme active by writing its exact contents to the active file —
//!   "picked and applied" is then the watcher's own 2-second reload, same as editing
//!   `theme.toml` by hand (2.3.1's own done-when). The theme hook is put on at every start, with
//!   or without that file (`entry.rs`, [`crate::theme::Theme::at_start`]), so the first pick on
//!   a fresh install applies without a restart too. The live run on Phoenix is in 2.5.1.
//! * [`import`]: a Vencord CSS theme ([`crate::theme::import`]) saved as a new file in the
//!   themes directory, so it then shows up in [`page`]. Mirrors `phoecord theme import`
//!   (`phoecord-cli`), as a tab action instead of a command.
//! * [`save_new`]: the same new-file-named-after step `import` uses, public so the setup's
//!   PDSTheme editor (`phoecord-installer-gui`) writes its own `theme.toml` text straight into
//!   the themes directory ("Save to PhoeCord", task 3.1.3) without going through CSS at all.

use crate::theme::{Hsla, Theme, import};
use std::fmt;
use std::io::Write as _;
use std::path::{Path, PathBuf};

/// How many of a theme's colours [`page`] previews.
pub const PREVIEW_COUNT: usize = 6;

/// One theme file, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// The file stem (`"default"` for `default.toml`); what [`select`] keys by.
    pub id: String,
    /// The theme's own `name`.
    pub name: String,
    /// Up to [`PREVIEW_COUNT`] of the theme's colours, in field-name order.
    pub preview: Vec<(String, Hsla)>,
    /// Whether the active file holds exactly this theme's contents.
    pub active: bool,
}

/// Everything the themes page shows, in file-name order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub entries: Vec<Entry>,
}

/// Whether `a` and `b` name the same file (by canonical path when both exist, else as given).
fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Every `*.toml` in `dir` that parses as a [`Theme`], as [`Entry`]s. The first entry whose
/// contents are byte for byte what `active_path` holds is marked active (none when that file
/// matches no theme, e.g. after a hand edit; the `default` theme when the file is missing). `active_path` itself is left out of the
/// list. Files that are not readable or do not parse are left out, not shown broken — same
/// reasoning as a bad `config.toml` setting elsewhere: do not draw something that cannot be
/// trusted.
pub fn page(dir: &Path, active_path: &Path) -> Page {
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return Page::default();
    };
    let mut paths: Vec<PathBuf> = read_dir
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("toml"))
        .filter(|p| !same_file(p, active_path))
        .collect();
    paths.sort();

    let active_text = std::fs::read(active_path).ok();
    let nothing_applied = active_text.is_none();
    let mut marked = false;
    let mut entries = Vec::new();
    for path in paths {
        let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let Ok(text) = std::fs::read(&path) else {
            continue;
        };
        let Ok((theme, _problems)) = Theme::load(&path) else {
            continue;
        };
        let active = !marked
            && (active_text.as_deref() == Some(text.as_slice())
                || (nothing_applied && id == DEFAULT_ID));
        marked |= active;
        entries.push(Entry {
            active,
            id: id.to_string(),
            name: theme.name,
            preview: theme.colors.into_iter().take(PREVIEW_COUNT).collect(),
        });
    }
    Page { entries }
}

/// The theme that stands for "no theme applied": without an active file the client looks as
/// this one says.
const DEFAULT_ID: &str = "default";

/// Why a theme could not be picked or imported.
#[derive(Debug)]
pub enum ThemeError {
    /// `id` names no file in the themes directory (or is not a bare file stem at all).
    NotFound(String),
    Io(std::io::Error),
    /// [`import::import`] read not one colour PhoeCord knows.
    NothingImported,
}

impl fmt::Display for ThemeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ThemeError::NotFound(id) => write!(f, "no theme named {id}"),
            ThemeError::Io(e) => write!(f, "cannot read or write the theme: {e}"),
            ThemeError::NothingImported => write!(f, "nothing in that file carries over"),
        }
    }
}

impl std::error::Error for ThemeError {}

impl From<std::io::Error> for ThemeError {
    fn from(e: std::io::Error) -> Self {
        ThemeError::Io(e)
    }
}

/// Whether `id` is a bare file stem: not empty, no path separator, not `.` or `..`.
fn is_bare_id(id: &str) -> bool {
    !id.is_empty() && id != "." && id != ".." && !id.contains(['/', '\\', ':', '\0'])
}

/// Makes the theme `id` (a file in `dir`) active, by copying its exact contents onto
/// `active_path` — the file [`crate::theme::ThemeWatcher`] polls. Picking a different theme
/// later just overwrites `active_path` again; [`page`] reads which one is active back from
/// that file's contents. An `id` that is not a bare file stem (`../config`, `a/b`) is
/// [`ThemeError::NotFound`], so nothing outside `dir` is ever read.
pub fn select(dir: &Path, id: &str, active_path: &Path) -> Result<(), ThemeError> {
    if !is_bare_id(id) {
        return Err(ThemeError::NotFound(id.to_string()));
    }
    let path = dir.join(format!("{id}.toml"));
    if !path.is_file() {
        return Err(ThemeError::NotFound(id.to_string()));
    }
    let text = std::fs::read(&path)?;
    std::fs::write(active_path, text)?;
    Ok(())
}

/// File stems Windows keeps for devices, with or without an extension.
const WINDOWS_RESERVED: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// A file-stem-safe id for an imported theme's name: lower case, letters and digits of any
/// script (so a Russian name stays readable), `_` and `-` kept, everything else turned into
/// `-`; never empty (falls back to `"theme"`) and never a Windows device name (`"con"` becomes
/// `"con-theme"`).
fn slug(name: &str) -> String {
    let s: String = name
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let s = s.trim_matches('-');
    if s.is_empty() {
        "theme".to_string()
    } else if WINDOWS_RESERVED.contains(&s) {
        format!("{s}-theme")
    } else {
        s.to_string()
    }
}

/// Reads `css` as a Vencord theme ([`import::import`]) and saves it as a new file in `dir`,
/// named after `name` ([`slug`]); an id already in use gets `-2`, `-3`, … appended so an import
/// never overwrites an existing theme (the file is created with `create_new`, so not even one
/// written between the check and the write). Returns the saved id and what did not carry over
/// (unsupported variables, then ones with a value PhoeCord could not read as a colour).
pub fn import(
    dir: &Path,
    css: &str,
    name: &str,
) -> Result<(String, Vec<String>, Vec<String>), ThemeError> {
    let imported = import::import(css);
    if imported.colors.is_empty() {
        return Err(ThemeError::NothingImported);
    }
    let id = save_new(dir, name, &imported.to_toml(name))?;
    Ok((id, imported.unsupported, imported.bad))
}

/// `text` as a new theme file in `dir`, named after `name` ([`slug`]). An id already in use gets
/// `-2`, `-3`, …: an existing theme is never overwritten. Returns the id.
///
/// Public so the setup's "Save to PhoeCord" (task 3.1.3, `phoecord-installer-gui`) writes
/// straight into the themes directory this crate already watches, the same way [`import`] does.
pub fn save_new(dir: &Path, name: &str, text: &str) -> Result<String, ThemeError> {
    std::fs::create_dir_all(dir)?;
    let base = slug(name);
    let mut id = base.clone();
    let mut n = 2;
    while !create(&dir.join(format!("{id}.toml")), text)? {
        id = format!("{base}-{n}");
        n += 1;
    }
    Ok(id)
}

/// Writes `text` to a new file at `path`; `false`, and nothing written, when it exists.
fn create(path: &Path, text: &str) -> std::io::Result<bool> {
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut file) => file.write_all(text.as_bytes()).map(|()| true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

/// The themes PhoeCord ships (`themes/*.toml`), as `(id, contents)`. The loader carries them
/// because the release has no `themes/` folder (ruling, 2026-12-01).
pub const SHIPPED: &[(&str, &str)] = &[
    ("default", include_str!("../../../../themes/default.toml")),
    (
        "high-contrast",
        include_str!("../../../../themes/high-contrast.toml"),
    ),
    ("light", include_str!("../../../../themes/light.toml")),
    ("midnight", include_str!("../../../../themes/midnight.toml")),
];

/// The files the shipped themes' `[elements]` read, as `(path in the themes folder, bytes)`:
/// Midnight's `@font-face` fonts (Figtree, SIL OFL 1.1, `LICENSES/OFL-figtree.txt`; its DMs
/// button's moon, a one-glyph subset of Font Awesome 5 Free Solid, SIL OFL 1.1,
/// `LICENSES/OFL-font-awesome.txt`). An `@font-face` `url()` is looked for next to the theme
/// file and then in the themes folder, so the copy the picker puts next to `config.toml` finds
/// them here too. Written by [`seed`] and [`load_missing`] where missing or different: they are
/// PhoeCord's, not the user's to edit.
pub const SHIPPED_FILES: &[(&str, &[u8])] = &[
    (
        "fonts/Figtree-Light.ttf",
        include_bytes!("../../../../themes/fonts/Figtree-Light.ttf"),
    ),
    (
        "fonts/Figtree-LightItalic.ttf",
        include_bytes!("../../../../themes/fonts/Figtree-LightItalic.ttf"),
    ),
    (
        "fonts/Figtree-Regular.ttf",
        include_bytes!("../../../../themes/fonts/Figtree-Regular.ttf"),
    ),
    (
        "fonts/Figtree-Italic.ttf",
        include_bytes!("../../../../themes/fonts/Figtree-Italic.ttf"),
    ),
    (
        "fonts/Figtree-Medium.ttf",
        include_bytes!("../../../../themes/fonts/Figtree-Medium.ttf"),
    ),
    (
        "fonts/Figtree-MediumItalic.ttf",
        include_bytes!("../../../../themes/fonts/Figtree-MediumItalic.ttf"),
    ),
    (
        "fonts/Figtree-SemiBold.ttf",
        include_bytes!("../../../../themes/fonts/Figtree-SemiBold.ttf"),
    ),
    (
        "fonts/Figtree-SemiBoldItalic.ttf",
        include_bytes!("../../../../themes/fonts/Figtree-SemiBoldItalic.ttf"),
    ),
    (
        "fonts/Figtree-Bold.ttf",
        include_bytes!("../../../../themes/fonts/Figtree-Bold.ttf"),
    ),
    (
        "fonts/Figtree-BoldItalic.ttf",
        include_bytes!("../../../../themes/fonts/Figtree-BoldItalic.ttf"),
    ),
    (
        "fonts/Figtree-ExtraBold.ttf",
        include_bytes!("../../../../themes/fonts/Figtree-ExtraBold.ttf"),
    ),
    (
        "fonts/Figtree-ExtraBoldItalic.ttf",
        include_bytes!("../../../../themes/fonts/Figtree-ExtraBoldItalic.ttf"),
    ),
    (
        "fonts/Figtree-Black.ttf",
        include_bytes!("../../../../themes/fonts/Figtree-Black.ttf"),
    ),
    (
        "fonts/Figtree-BlackItalic.ttf",
        include_bytes!("../../../../themes/fonts/Figtree-BlackItalic.ttf"),
    ),
    (
        "fonts/MidnightMoon.ttf",
        include_bytes!("../../../../themes/fonts/MidnightMoon.ttf"),
    ),
];

/// Writes each of [`SHIPPED_FILES`] that `dir` lacks or holds other bytes for, and returns their
/// paths.
pub fn write_shipped_files(dir: &Path) -> std::io::Result<Vec<&'static str>> {
    let mut written = Vec::new();
    for (name, bytes) in SHIPPED_FILES {
        let path = dir.join(name);
        if std::fs::read(&path).is_ok_and(|disk| disk == *bytes) {
            continue;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, bytes)?;
        written.push(*name);
    }
    Ok(written)
}

/// SHA-256 (hex) of every earlier version of each [`SHIPPED`] theme, line endings as LF, taken
/// from the git history of `themes/*.toml`. An install made before the record
/// ([`RECORD_FILE`]) existed has no record of what PhoeCord wrote, so a file equal to one of
/// these counts as never edited. Append the hash of a shipped theme's new text here whenever
/// it changes again (the test `previous_hashes_cover_the_shipped_text` fails until you do).
const PREVIOUS: &[(&str, &[&str])] = &[
    (
        "default",
        &[
            "8051650cc75a6af1876e75a43d912d6c01907b845f9b66c9795dd7b289aab147",
            "4a495740377ae942339a70f41fc531e4580a8df2b1440caa666cd54c0b7395c0",
        ],
    ),
    (
        "high-contrast",
        &[
            "73876bbefa0d3dc23c5fa256553a4361e7320f84a49fed9bdc23a273c30c6bd0",
            "4f37ea0f746751780061fadac7edc0a95ae2b2b07e912362de6d2a04cbefdda3",
            "32cce3fce4341d7e8670ed45714f364782d8d74093bbe32b173f649faa3c51e9",
        ],
    ),
    (
        "light",
        &[
            "5690faba9cdf13dbb35315967bdcc1037438cb46e621c3070c65d304c3ba0cd6",
            "2fe0fc09f56e5f377cec10127e0235da0690fe5e093364a2b26d7edc6d19c35b",
            "b1c831e0cfa015b672d766e59689f5cd9ea40ecb7855faa2fbed9c412b6395f5",
        ],
    ),
    // New in the release after 1.1.1.
    (
        "midnight",
        &[
            "0ca0784d605607b276c27c9cf946e656322230b98711ce4463210f7999582658",
            "5768c5cd68a237a2f6268b7a4d70b2677187fc1c7f13e76665a3afba4c9519e0",
            "bc45715fd08f7ff218ae51067f75e8e658bbc7656f8377cd9ddfcdbf20612df1",
            "e2f74024f48ad9f1951f434622fe35491cd58a54e05f5018b471e037272973d0",
            "9772d7c0b18e2be8331d740456e1f85c9a96443717d29a3f9b023b2641f997c0",
            "2c3eb1c66725e71d01213f72343bfe322fbab806dacd796c923eda6d03221510",
            "e9ae713f93cf74e53046bfa0de74b1cb9be3866dc91ae5de86657507b052cab7",
            "1be2d9edc4aee69450fd3d16576a615d589b36033f3e05454a195ba7ade009c9",
            "5b08eb626b8b4a0ede1f743180437d8b98713ae423c595694428d0dba0cf5d16",
        ],
    ),
];

/// What PhoeCord last wrote for each shipped theme, in the themes folder. Not a `.toml`, so the
/// themes list never picks it up.
const RECORD_FILE: &str = ".shipped";

/// SHA-256 of `bytes` with CR removed (so a CRLF checkout hashes like the LF one), as hex.
fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let lf: Vec<u8> = bytes.iter().copied().filter(|b| *b != b'\r').collect();
    Sha256::digest(&lf)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// One line of the record: the hash PhoeCord last wrote (`-` when it never did, i.e. the file was
/// already hand-edited), and the shipped hash a "kept your edit" line was last logged for.
#[derive(Clone, Default, PartialEq, Debug)]
struct Written {
    hash: String,
    noted: String,
}

fn read_record(dir: &Path) -> std::collections::BTreeMap<String, Written> {
    let mut map = std::collections::BTreeMap::new();
    let Ok(text) = std::fs::read_to_string(dir.join(RECORD_FILE)) else {
        return map;
    };
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(id), Some(hash)) = (parts.next(), parts.next()) {
            map.insert(
                id.to_string(),
                Written {
                    hash: hash.to_string(),
                    noted: parts.next().unwrap_or("-").to_string(),
                },
            );
        }
    }
    map
}

fn write_record(dir: &Path, record: &std::collections::BTreeMap<String, Written>) {
    let text: String = record
        .iter()
        .map(|(id, w)| format!("{id} {} {}\n", w.hash, w.noted))
        .collect();
    let _ = std::fs::write(dir.join(RECORD_FILE), text);
}

/// Writes every [`SHIPPED`] theme that `dir` has no file for, and returns their ids. A file that
/// is there, edited or not, is left alone ([`refresh`] updates the unedited ones).
pub fn load_missing(dir: &Path) -> Result<Vec<String>, ThemeError> {
    std::fs::create_dir_all(dir)?;
    write_shipped_files(dir)?;
    let mut written = Vec::new();
    let mut record = read_record(dir);
    for (id, text) in SHIPPED {
        if create(&dir.join(format!("{id}.toml")), text)? {
            record.insert(
                (*id).to_string(),
                Written {
                    hash: digest(text.as_bytes()),
                    noted: "-".into(),
                },
            );
            written.push((*id).to_string());
        }
    }
    write_record(dir, &record);
    Ok(written)
}

/// What [`refresh`] did.
#[derive(Debug, Default, PartialEq)]
pub struct Refreshed {
    /// Shipped themes rewritten with PhoeCord's newer text (they were not edited).
    pub updated: Vec<String>,
    /// Of those, the ones the active file was copied from and refreshed too.
    pub active: Vec<String>,
    /// Shipped themes with a newer text that were left alone because the user edited them
    /// (reported once per new text).
    pub kept: Vec<String>,
}

/// Brings the shipped themes in `dir` up to date. A theme file that PhoeCord wrote and the user
/// has not touched (it equals the record, or, with no record yet, an earlier shipped text) is
/// overwritten with the current text; the active file (`active_path`) is refreshed too when it
/// is still a byte-for-byte copy of that old file. An edited file is kept. A missing file stays
/// missing (the user deleted it; [`load_missing`] brings it back on request).
pub fn refresh(dir: &Path, active_path: &Path) -> Result<Refreshed, ThemeError> {
    let mut record = read_record(dir);
    let before = record.clone();
    let mut out = Refreshed::default();
    for (id, text) in SHIPPED {
        let path = dir.join(format!("{id}.toml"));
        let Ok(disk) = std::fs::read(&path) else {
            continue;
        };
        let new_hash = digest(text.as_bytes());
        let disk_hash = digest(&disk);
        let entry = record.entry((*id).to_string()).or_default();
        if disk_hash == new_hash {
            entry.hash = new_hash;
            continue;
        }
        let unedited = if entry.hash.is_empty() {
            PREVIOUS
                .iter()
                .any(|(i, hs)| i == id && hs.contains(&disk_hash.as_str()))
        } else {
            entry.hash == disk_hash
        };
        if !unedited {
            if entry.hash.is_empty() {
                entry.hash = "-".into();
            }
            if entry.noted != new_hash {
                entry.noted = new_hash;
                out.kept.push((*id).to_string());
            }
            continue;
        }
        let active_old = std::fs::read(active_path).ok().filter(|a| *a == disk);
        std::fs::write(&path, text)?;
        if active_old.is_some() {
            std::fs::write(active_path, text)?;
            out.active.push((*id).to_string());
        }
        entry.hash = new_hash;
        entry.noted = "-".into();
        out.updated.push((*id).to_string());
    }
    if record != before {
        write_record(dir, &record);
    }
    Ok(out)
}

/// [`refresh`], one `log` line per updated theme and per kept-edited one.
pub fn refresh_logged(dir: &Path, active_path: &Path, log: &mut dyn FnMut(String)) {
    match refresh(dir, active_path) {
        Ok(r) => {
            for id in &r.updated {
                let also = if r.active.contains(id) {
                    " (the active theme too)"
                } else {
                    ""
                };
                log(format!(
                    "theme {id} updated to the new shipped version{also}"
                ));
            }
            for id in &r.kept {
                log(format!(
                    "theme {id} has a newer shipped version, kept your edited file"
                ));
            }
        }
        Err(e) => log(format!("shipped themes not refreshed ({e})")),
    }
}

/// Puts the shipped themes the folder lacks into it, without bringing back one the user deleted.
/// A folder that is not there gets all of them ([`load_missing`]). In a folder that is there, a
/// shipped theme with no file is written only when the record ([`RECORD_FILE`]) has never held
/// it: that is a built-in theme added by an update (Midnight), so it shows up without a click on
/// "Load missing themes". A theme PhoeCord wrote once and that is gone now has a record line, so
/// it stays deleted. An existing file, edited or not, is never touched ([`refresh`] updates the
/// unedited ones).
pub fn seed(dir: &Path) -> Result<Vec<String>, ThemeError> {
    if !dir.exists() {
        return load_missing(dir);
    }
    write_shipped_files(dir)?;
    let mut record = read_record(dir);
    let mut written = Vec::new();
    for (id, text) in SHIPPED {
        if record.contains_key(*id) {
            continue;
        }
        if create(&dir.join(format!("{id}.toml")), text)? {
            record.insert(
                (*id).to_string(),
                Written {
                    hash: digest(text.as_bytes()),
                    noted: "-".into(),
                },
            );
            written.push((*id).to_string());
        }
    }
    if !written.is_empty() {
        write_record(dir, &record);
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_theme(dir: &Path, filename: &str, toml: &str) {
        std::fs::write(dir.join(filename), toml).unwrap();
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("phoecord-themes-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const DEFAULT: &str =
        "name = \"Discord (default)\"\n[colors]\nbackground-base-low = \"#313338\"\n";
    const LIGHT: &str = "name = \"Discord Light\"\n[colors]\nbackground-base-low = \"#ffffff\"\n";

    #[test]
    fn page_lists_every_valid_theme_sorted_by_file_name_and_marks_the_active_one() {
        let dir = temp_dir("list");
        let active_path = temp_dir("list-active").join("theme.toml");
        write_theme(&dir, "default.toml", DEFAULT);
        write_theme(&dir, "light.toml", LIGHT);
        write_theme(&dir, "broken.toml", "not toml [[[");
        write_theme(&dir, "readme.txt", "not a theme at all");
        std::fs::write(&active_path, LIGHT).unwrap();

        let page = page(&dir, &active_path);
        let ids: Vec<&str> = page.entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["default", "light"],
            "broken.toml and readme.txt are left out"
        );

        let light = page.entries.iter().find(|e| e.id == "light").unwrap();
        assert!(light.active);
        assert_eq!(light.name, "Discord Light");
        assert_eq!(light.preview.len(), 1);

        let default = page.entries.iter().find(|e| e.id == "default").unwrap();
        assert!(!default.active);

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(active_path.parent().unwrap());
    }

    #[test]
    fn page_marks_the_default_when_there_is_no_active_file_and_none_when_it_was_hand_edited() {
        let dir = temp_dir("none-active");
        write_theme(&dir, "default.toml", DEFAULT);
        write_theme(&dir, "light.toml", LIGHT);
        let active_path = dir.join("theme.toml");

        // No active file: nothing is applied, which is the client's own look, the default's.
        let marked: Vec<String> = page(&dir, &active_path)
            .entries
            .into_iter()
            .filter(|e| e.active)
            .map(|e| e.id)
            .collect();
        assert_eq!(marked, ["default"]);

        std::fs::write(
            &active_path,
            "name = \"Mine\"\n[colors]\nbackground-base-low = \"#010101\"\n",
        )
        .unwrap();
        assert!(page(&dir, &active_path).entries.iter().all(|e| !e.active));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_active_file_inside_the_themes_directory_is_not_listed() {
        let dir = temp_dir("active-inside");
        write_theme(&dir, "default.toml", DEFAULT);
        let active_path = dir.join("theme.toml");
        select(&dir, "default", &active_path).unwrap();

        let page = page(&dir, &active_path);
        let ids: Vec<&str> = page.entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, vec!["default"]);
        assert!(page.entries[0].active);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn page_on_a_missing_directory_is_an_empty_page_not_an_error() {
        let base = temp_dir("missing");
        let dir = base.join("does-not-exist");
        assert_eq!(page(&dir, &base.join("theme.toml")), Page::default());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn select_copies_the_chosen_theme_onto_the_active_path() {
        let dir = temp_dir("select");
        let text = "name = \"Midnight\"\n[colors]\nbackground-base-low = \"#000000\"\n";
        write_theme(&dir, "midnight.toml", text);
        let active_path = dir.join("theme.toml");

        select(&dir, "midnight", &active_path).unwrap();
        assert_eq!(std::fs::read_to_string(&active_path).unwrap(), text);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn selecting_an_unknown_id_is_reported_not_silently_skipped() {
        let dir = temp_dir("select-missing");
        let active_path = dir.join("theme.toml");
        assert!(matches!(
            select(&dir, "no-such-theme", &active_path),
            Err(ThemeError::NotFound(id)) if id == "no-such-theme"
        ));
        assert!(!active_path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn select_never_reads_outside_the_themes_directory() {
        let base = temp_dir("select-escape");
        let dir = base.join("themes");
        std::fs::create_dir_all(&dir).unwrap();
        write_theme(&base, "config.toml", DEFAULT);
        let active_path = base.join("theme.toml");

        for id in ["../config", "..", "", "a/b", "a\\b"] {
            assert!(
                matches!(select(&dir, id, &active_path), Err(ThemeError::NotFound(_))),
                "{id:?} is refused"
            );
        }
        assert!(!active_path.exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn slug_keeps_non_latin_names_and_avoids_windows_device_names() {
        assert_eq!(slug("My Theme"), "my-theme");
        assert_eq!(slug("Тёмная тема"), "тёмная-тема");
        assert_eq!(slug("CON"), "con-theme");
        assert_eq!(slug("  !!  "), "theme");
    }

    #[test]
    fn import_saves_a_new_theme_file_and_reports_what_did_not_carry_over() {
        let dir = temp_dir("import");
        let css = ":root {\n  --background-primary: #202225;\n  --some-other-color: #abcdef;\n}\n";
        let (id, unsupported, bad) = import(&dir, css, "My Theme").unwrap();
        assert_eq!(id, "my-theme");
        assert!(bad.is_empty());
        assert_eq!(unsupported, vec!["--some-other-color".to_string()]);

        let saved = std::fs::read_to_string(dir.join("my-theme.toml")).unwrap();
        assert!(saved.contains("My Theme"));
        assert!(saved.contains("#202225"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn importing_twice_under_the_same_name_keeps_both_files() {
        let dir = temp_dir("import-twice");
        let css = ":root { --background-primary: #111111; }\n";
        let (first, _, _) = import(&dir, css, "Dup").unwrap();
        let (second, _, _) = import(&dir, css, "Dup").unwrap();
        assert_eq!(first, "dup");
        assert_eq!(second, "dup-2");
        assert!(dir.join("dup.toml").exists());
        assert!(dir.join("dup-2.toml").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_missing_writes_only_what_is_not_there() {
        let base = temp_dir("shipped");
        let dir = base.join("themes");
        assert_eq!(
            load_missing(&dir).unwrap(),
            ["default", "high-contrast", "light", "midnight"]
        );
        let listed = page(&dir, &base.join("theme.toml"));
        assert_eq!(
            listed.entries.len(),
            SHIPPED.len(),
            "every shipped one parses"
        );
        std::fs::write(dir.join("light.toml"), "name = \"mine\"\n").unwrap();
        std::fs::remove_file(dir.join("default.toml")).unwrap();
        assert_eq!(load_missing(&dir).unwrap(), ["default"]);
        assert_eq!(
            std::fs::read_to_string(dir.join("light.toml")).unwrap(),
            "name = \"mine\"\n",
            "an edited theme is kept"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn seed_writes_only_when_the_folder_is_missing() {
        let base = temp_dir("seed");
        let dir = base.join("themes");
        assert_eq!(seed(&dir).unwrap().len(), SHIPPED.len());
        std::fs::remove_file(dir.join("light.toml")).unwrap();
        assert!(seed(&dir).unwrap().is_empty());
        assert!(!dir.join("light.toml").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn seed_writes_the_shipped_font_files_and_puts_back_a_changed_one() {
        let base = temp_dir("seed-files");
        let dir = base.join("themes");
        seed(&dir).unwrap();
        for (name, bytes) in SHIPPED_FILES {
            assert_eq!(std::fs::read(dir.join(name)).unwrap(), *bytes, "{name}");
        }
        let moon = dir.join("fonts/MidnightMoon.ttf");
        std::fs::write(&moon, b"not a font").unwrap();
        std::fs::remove_file(dir.join("fonts/Figtree-Bold.ttf")).unwrap();
        assert_eq!(
            write_shipped_files(&dir).unwrap(),
            ["fonts/Figtree-Bold.ttf", "fonts/MidnightMoon.ttf"]
        );
        assert!(seed(&dir).unwrap().is_empty());
        assert!(write_shipped_files(&dir).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn seed_adds_a_built_in_theme_an_update_brought_and_keeps_deleted_and_edited_ones() {
        let base = temp_dir("seed-new");
        let dir = base.join("themes");
        seed(&dir).unwrap();
        // An install from before Midnight: no file and no record line for it.
        std::fs::remove_file(dir.join("midnight.toml")).unwrap();
        let mut rec = read_record(&dir);
        rec.remove("midnight");
        write_record(&dir, &rec);
        // The user deleted Light and edited Default.
        std::fs::remove_file(dir.join("light.toml")).unwrap();
        std::fs::write(dir.join("default.toml"), "name = \"mine\"\n").unwrap();
        assert_eq!(seed(&dir).unwrap(), ["midnight"]);
        assert_eq!(
            std::fs::read_to_string(dir.join("midnight.toml")).unwrap(),
            shipped("midnight")
        );
        assert!(!dir.join("light.toml").exists(), "a deleted one stays gone");
        assert_eq!(
            std::fs::read_to_string(dir.join("default.toml")).unwrap(),
            "name = \"mine\"\n"
        );
        assert!(seed(&dir).unwrap().is_empty(), "once");
        // The user then deletes Midnight: it stays deleted.
        std::fs::remove_file(dir.join("midnight.toml")).unwrap();
        assert!(seed(&dir).unwrap().is_empty());
        assert!(!dir.join("midnight.toml").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn importing_nothing_usable_is_an_error_and_writes_no_file() {
        let dir = temp_dir("import-empty");
        let css = ":root { --not-mapped: 5px; }\n";
        assert!(matches!(
            import(&dir, css, "Empty"),
            Err(ThemeError::NothingImported)
        ));
        assert!(!dir.join("empty.toml").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn shipped(id: &str) -> &'static str {
        SHIPPED.iter().find(|(i, _)| *i == id).unwrap().1
    }

    const OLD_LIGHT: &str =
        "name = \"Discord Light\"\n[colors]\nbackground-base-low = \"#ffffff\"\n";

    /// Pretends `OLD_LIGHT` is an earlier shipped text by checking through `refresh` with the
    /// record, which is how every install after the first start behaves.
    fn with_record(dir: &Path, id: &str, written: &str) {
        let mut rec = read_record(dir);
        rec.insert(
            id.to_string(),
            Written {
                hash: digest(written.as_bytes()),
                noted: "-".into(),
            },
        );
        write_record(dir, &rec);
    }

    #[test]
    fn previous_hashes_cover_the_shipped_text() {
        for (id, text) in SHIPPED {
            let hs = PREVIOUS.iter().find(|(i, _)| i == id).unwrap().1;
            assert!(
                hs.contains(&digest(text.as_bytes()).as_str()),
                "add the hash of themes/{id}.toml to PREVIOUS: {}",
                digest(text.as_bytes())
            );
        }
    }

    #[test]
    fn refresh_leaves_a_missing_theme_missing_and_load_missing_records_what_it_writes() {
        let dir = temp_dir("rf-missing");
        let active = dir.join("..").join("rf-missing-active.toml");
        assert_eq!(load_missing(&dir).unwrap().len(), SHIPPED.len());
        let rec = read_record(&dir);
        assert_eq!(rec["light"].hash, digest(shipped("light").as_bytes()));
        std::fs::remove_file(dir.join("light.toml")).unwrap();
        assert_eq!(refresh(&dir, &active).unwrap(), Refreshed::default());
        assert!(!dir.join("light.toml").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refresh_updates_an_unedited_old_version_and_syncs_the_record() {
        let dir = temp_dir("rf-old");
        let active = dir.join("active.toml");
        // PhoeCord wrote an earlier text of `light` on a previous start.
        let prev = OLD_LIGHT;
        write_theme(&dir, "light.toml", prev);
        with_record(&dir, "light", prev);
        let r = refresh(&dir, &active).unwrap();
        assert_eq!(r.updated, ["light"]);
        assert_eq!(
            std::fs::read_to_string(dir.join("light.toml")).unwrap(),
            shipped("light")
        );
        assert_eq!(
            read_record(&dir)["light"].hash,
            digest(shipped("light").as_bytes())
        );
        // A second start changes nothing.
        assert_eq!(refresh(&dir, &active).unwrap(), Refreshed::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refresh_without_a_record_updates_a_file_equal_to_any_earlier_shipped_text() {
        let dir = temp_dir("rf-legacy");
        let active = dir.join("active.toml");
        // The very first shipped Light (8156a851); its hash is in PREVIOUS.
        let first = include_str!("../../tests/data/light-first.toml");
        assert!(PREVIOUS[2].1.contains(&digest(first.as_bytes()).as_str()));
        write_theme(&dir, "light.toml", first);
        let r = refresh(&dir, &active).unwrap();
        assert_eq!(r.updated, ["light"]);
        assert_eq!(
            std::fs::read_to_string(dir.join("light.toml")).unwrap(),
            shipped("light")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refresh_keeps_an_edited_theme_and_reports_it_once() {
        let dir = temp_dir("rf-edited");
        let active = dir.join("active.toml");
        write_theme(&dir, "light.toml", "name = \"mine\"\n[colors]\n");
        let r = refresh(&dir, &active).unwrap();
        assert!(r.updated.is_empty());
        assert_eq!(r.kept, ["light"]);
        assert_eq!(
            std::fs::read_to_string(dir.join("light.toml")).unwrap(),
            "name = \"mine\"\n[colors]\n"
        );
        assert!(
            refresh(&dir, &active).unwrap().kept.is_empty(),
            "logged once"
        );
        // Also with a record: PhoeCord wrote OLD_LIGHT, the user then edited it.
        write_theme(&dir, "light.toml", "edited after the write");
        with_record(&dir, "light", OLD_LIGHT);
        assert!(refresh(&dir, &active).unwrap().updated.is_empty());
        assert_eq!(
            std::fs::read_to_string(dir.join("light.toml")).unwrap(),
            "edited after the write"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refresh_updates_the_active_theme_only_when_it_is_an_unedited_copy() {
        let dir = temp_dir("rf-active");
        let active = dir.join("active.toml");
        write_theme(&dir, "light.toml", OLD_LIGHT);
        with_record(&dir, "light", OLD_LIGHT);
        std::fs::write(&active, OLD_LIGHT).unwrap();
        let r = refresh(&dir, &active).unwrap();
        assert_eq!(r.active, ["light"]);
        assert_eq!(std::fs::read_to_string(&active).unwrap(), shipped("light"));

        // The user changed theme.toml by hand: it stays.
        write_theme(&dir, "light.toml", OLD_LIGHT);
        with_record(&dir, "light", OLD_LIGHT);
        std::fs::write(&active, "hand edited").unwrap();
        let r = refresh(&dir, &active).unwrap();
        assert_eq!(r.updated, ["light"]);
        assert!(r.active.is_empty());
        assert_eq!(std::fs::read_to_string(&active).unwrap(), "hand edited");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
