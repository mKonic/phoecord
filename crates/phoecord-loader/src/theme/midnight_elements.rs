//! The built-in Midnight theme's `[elements]` (`themes/midnight.toml`): it reads with no problem,
//! and every selector in it matches an element path recorded on a live client.
//!
//! The paths are `midnight/element-paths.txt`: those of the element ID recording made on Stable
//! 2.0.101321 (`phoecord theme elements dump`, 2026-12-16) that the theme's selectors match, one
//! per line, the names from the window's root down joined by ` > ` (`div` a container without an
//! ID, a component's type name as recorded). A recorded path is a container's; each of its
//! leading parts is one of the container's ancestors, so a selector may match a part too.
//! `PHOECORD_ELEMENT_IDS=<element-ids.json> PHOECORD_REGEN_MIDNIGHT=1 cargo test` writes the file
//! again from a whole recording.

use super::Theme;
use super::elements::rules::Rule;
use super::elements::selector::{Level, Target};

const MIDNIGHT_TOML: &str = include_str!("../../../../themes/midnight.toml");
const PATHS: &str = include_str!("midnight/element-paths.txt");

/// One recorded name as a level of a path. The recorder writes a container without an ID as
/// `div`, or `div:nth-child(n)` where it knows the place (the count is not recorded, so it is
/// taken as `n`: `:nth-last-child` is not held to it).
fn level(name: &str) -> Level<'_> {
    let nth = name
        .strip_prefix("div:nth-child(")
        .and_then(|rest| rest.strip_suffix(')'))
        .and_then(|n| n.parse::<u32>().ok());
    if let Some(n) = nth {
        return Level {
            place: Some((n, n)),
            ..Level::EMPTY
        };
    }
    match name {
        "div" => Level::EMPTY,
        _ => Level {
            name: name.as_bytes(),
            place: None,
            target: Target::Div,
            // A component pushes its type name, a container its ID.
            container: !name.contains("::"),
        },
    }
}

/// What a path ends in where a rule ending in `target` is matched, past the container.
fn ending(target: Target) -> Option<Level<'static>> {
    let found = match target {
        Target::Div => return None,
        Target::Before | Target::After => Target::Box,
        other => other,
    };
    Some(Level {
        name: &[],
        place: None,
        target: found,
        container: false,
    })
}

/// Whether `rule` matches `path` or one of its leading parts.
fn matches(rule: &Rule, path: &[&str]) -> bool {
    let levels: Vec<Level<'_>> = path.iter().map(|name| level(name)).collect();
    let end = ending(rule.target());
    (1..=levels.len()).any(|len| {
        let mut at = levels[..len].to_vec();
        at.extend(end);
        rule.selector.matches(&at)
    })
}

fn theme() -> Theme {
    let (theme, problems) = Theme::from_toml(MIDNIGHT_TOML, "midnight").expect("midnight.toml");
    assert!(problems.is_empty(), "{problems:?}");
    theme
}

fn paths(text: &str) -> Vec<Vec<&str>> {
    text.lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| line.split(" > ").collect())
        .collect()
}

#[test]
fn midnight_elements_read_with_no_problem() {
    let theme = theme();
    let elements = theme.elements.expect("an [elements] table");
    assert!(elements.problems.is_empty(), "{:?}", elements.problems);
    assert!(
        elements.dark.rules.len() > 60,
        "{}",
        elements.dark.rules.len()
    );
    // Figtree in every weight Midnight loads, standing for Discord's main family, and the moon.
    assert_eq!(elements.faces.len(), 15);
    assert_eq!(elements.faces[0].family, "gg sans");
    assert!(
        elements
            .faces
            .iter()
            .any(|face| face.family == "Midnight Moon")
    );
}

#[test]
fn every_midnight_selector_matches_a_recorded_path() {
    let theme = theme();
    let elements = theme.elements.expect("an [elements] table");
    let recorded = paths(PATHS);
    assert!(!recorded.is_empty());
    let unmatched: Vec<String> = elements
        .dark
        .rules
        .iter()
        .filter(|rule| !recorded.iter().any(|path| matches(rule, path)))
        .map(|rule| format!("{:?}", rule.selector))
        .collect();
    assert!(unmatched.is_empty(), "no recorded path for {unmatched:#?}");
}

#[test]
fn a_path_matches_through_its_ancestors_and_endings() {
    let theme = Theme::from_toml(
        "[elements]\ncss = '''\n#a > div:not([id]) { gap: 1px; }\n#b::after { content: \"\"; }\n\
         #b svg { display: none; }\n#c { gap: 1px; }\n'''\n",
        "t",
    )
    .unwrap()
    .0;
    let rules = &theme.elements.unwrap().dark.rules;
    let path = ["root", "a", "div", "b"];
    assert!(matches(&rules[0], &path), "an ancestor of the path");
    assert!(matches(&rules[1], &path), "::after under #b");
    assert!(matches(&rules[2], &path), "an icon under #b");
    assert!(!matches(&rules[3], &path));
    assert!(matches(&rules[3], &["x", "mana::Avatar", "c"]));
}

/// Writes `midnight/element-paths.txt` from the recording `PHOECORD_ELEMENT_IDS` names, when
/// `PHOECORD_REGEN_MIDNIGHT` is set: for each rule, the shortest recorded path it matches.
#[test]
fn regenerate_the_recorded_paths_when_asked() {
    let (Some(_), Some(json)) = (
        std::env::var_os("PHOECORD_REGEN_MIDNIGHT"),
        std::env::var_os("PHOECORD_ELEMENT_IDS"),
    ) else {
        return;
    };
    let text = std::fs::read_to_string(json).expect("the recording");
    let dump: serde_json::Value = serde_json::from_str(&text).expect("JSON");
    let build = dump["build"].as_str().unwrap_or("?").to_owned();
    let mut all: Vec<Vec<String>> = dump["elements"]
        .as_array()
        .expect("elements")
        .iter()
        .filter_map(|e| {
            e["path"].as_array().map(|p| {
                p.iter()
                    .filter_map(|n| n.as_str().map(str::to_owned))
                    .collect()
            })
        })
        .collect();
    all.sort_by_key(|p: &Vec<String>| (p.len(), p.join(" > ")));
    let theme = theme();
    let elements = theme.elements.expect("an [elements] table");
    let mut kept: Vec<String> = Vec::new();
    for rule in &elements.dark.rules {
        let found = all.iter().find(|path| {
            let path: Vec<&str> = path.iter().map(String::as_str).collect();
            matches(rule, &path)
        });
        if let Some(path) = found {
            let line = path.join(" > ");
            if !kept.contains(&line) {
                kept.push(line);
            }
        }
    }
    kept.sort();
    let out = format!(
        "# Element paths recorded on Discord Phoenix Stable {build} (phoecord theme elements dump,\n\
         # 2026-12-16) that themes/midnight.toml's selectors match; see theme/midnight_elements.rs.\n{}\n",
        kept.join("\n")
    );
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/theme/midnight/element-paths.txt"
    );
    std::fs::write(path, out).unwrap();
}
