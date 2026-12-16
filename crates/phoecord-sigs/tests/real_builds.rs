//! Every desktop locator on real Phoenix executables, offline. Runs only when
//! `PHOECORD_PHOENIX_EXE` names one or more local `Discord.exe` files (separated like `PATH`), and
//! the core targets on Linux builds when `PHOECORD_PHOENIX_ELF` names `bin/discord-phoenix` files:
//! client binaries never go into the repository, so without them the tests pass without reading
//! anything.

#![cfg(all(feature = "file", desktop_locators))]

use phoecord_sigs::{
    check,
    file::BinaryFile,
    index::{Index, Isa},
};

#[test]
fn every_desktop_locator_finds_its_target_on_the_given_builds() {
    let Some(paths) = std::env::var_os("PHOECORD_PHOENIX_EXE") else {
        eprintln!("PHOECORD_PHOENIX_EXE is not set: nothing to check");
        return;
    };
    for path in std::env::split_paths(&paths) {
        let name = path.display().to_string();
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let parsed = BinaryFile::parse(&name, &data).unwrap_or_else(|e| panic!("{e}"));
        let image = parsed.image();
        let ix = Index::new(image, Isa::X86_64 { win64: true });
        let (lines, targets) = check::desktop(image, &ix);
        let missed: Vec<_> = lines
            .iter()
            .filter_map(|(n, r)| r.as_ref().err().map(|why| format!("{n}: {why}")))
            .collect();
        assert!(missed.is_empty(), "{name}: {missed:#?}");
        assert!(targets.http.is_ok() && targets.frames.is_ok(), "{name}");
    }
}

/// Linux Phoenix (task 3.4.2): the targets a full start rests on ([`Targets::core_found`]) are
/// found; some plugin locators still miss there (`docs/research/phoenix-linux.md`).
#[test]
fn the_core_targets_are_found_on_the_given_linux_builds() {
    let Some(paths) = std::env::var_os("PHOECORD_PHOENIX_ELF") else {
        eprintln!("PHOECORD_PHOENIX_ELF is not set: nothing to check");
        return;
    };
    for path in std::env::split_paths(&paths) {
        let name = path.display().to_string();
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let parsed = BinaryFile::parse(&name, &data).unwrap_or_else(|e| panic!("{e}"));
        let isa = parsed.desktop_isa();
        assert_eq!(isa, Some(Isa::X86_64 { win64: false }), "{name}");
        let image = parsed.image();
        let ix = Index::new(image, Isa::X86_64 { win64: false });
        let targets = phoecord_sigs::targets::Targets::locate(&ix);
        assert!(targets.core_found(), "{name}: {:#?}", targets.report());
    }
}

/// RadialStatus (P.85): the avatar's status byte is found next to its size byte on each given
/// build (`+0x178` before `+0x179` on 0.1.0.2498).
#[test]
fn the_avatars_status_byte_is_found_on_the_given_builds() {
    let Some(paths) = std::env::var_os("PHOECORD_PHOENIX_EXE") else {
        eprintln!("PHOECORD_PHOENIX_EXE is not set: nothing to check");
        return;
    };
    for path in std::env::split_paths(&paths) {
        let name = path.display().to_string();
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let parsed = BinaryFile::parse(&name, &data).unwrap_or_else(|e| panic!("{e}"));
        let ix = Index::new(parsed.image(), Isa::X86_64 { win64: true });
        let layout = phoecord_sigs::table::elements::avatar_layout(&ix)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        eprintln!(
            "{name}: size byte {:#x}, status byte {:x?}",
            layout.size_at, layout.status_at
        );
        assert_eq!(layout.status_at, Some(layout.size_at - 1), "{name}");
    }
}

/// MentionAvatars (P.36): the markup walk, its run push with a user link (two calls on
/// 2.0.101321), its inline item push and the custom emoji URL are found, each with the arguments
/// the hooks take. Read on Stable 2.0.101321 and 2.0.101652, where all of them must be found; on another build
/// (0.1.0.2498 has the walk but no inline push it calls) a miss is printed and skipped.
#[test]
fn the_mention_avatars_targets_are_found_on_the_given_builds() {
    let builds = ["PHOECORD_PHOENIX_EXE", "PHOECORD_PHOENIX_ELF"].map(std::env::var_os);
    for path in builds.iter().flatten().flat_map(std::env::split_paths) {
        let name = path.display().to_string();
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let parsed = BinaryFile::parse(&name, &data).unwrap_or_else(|e| panic!("{e}"));
        let isa = parsed.desktop_isa().expect("desktop Phoenix build");
        let ix = Index::new(parsed.image(), isa);
        let stable = name.contains("phoenix-2.0.");
        let found = match phoecord_sigs::locate::mention_avatars::mention_avatars(&ix) {
            Ok(found) => found,
            Err(why) if !stable => {
                eprintln!("{name}: no mention avatars ({why})");
                continue;
            }
            Err(why) => panic!("{name}: {why}"),
        };
        eprintln!("{name}: mention avatars {found:x?}");
        assert!(found.user_runs >= 1, "{name}");
        let distinct = [
            found.walk,
            found.run_push,
            found.inline_push,
            found.emoji_url,
        ];
        for (i, a) in distinct.iter().enumerate() {
            assert!(!distinct[i + 1..].contains(a), "{name}: {found:x?}");
        }
    }
}

/// PlainFolderIcon (P.67): the server folder grid and what its hook calls are found with the
/// Win64 arguments the hook takes (ten, or twelve with the badge's name), a mask buffer size it
/// knows and an image layer kind. 0.1.0.2208's GPUI layouts are not found, so it is skipped there.
#[test]
fn the_server_folder_grid_is_found_on_the_given_builds() {
    let Some(paths) = std::env::var_os("PHOECORD_PHOENIX_EXE") else {
        eprintln!("PHOECORD_PHOENIX_EXE is not set: nothing to check");
        return;
    };
    for path in std::env::split_paths(&paths) {
        let name = path.display().to_string();
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let parsed = BinaryFile::parse(&name, &data).unwrap_or_else(|e| panic!("{e}"));
        let ix = Index::new(parsed.image(), Isa::X86_64 { win64: true });
        let gpui = phoecord_sigs::locate::gpui::gpui(&ix);
        if let Err(why) =
            gpui.and_then(|g| phoecord_sigs::locate::gpui_layout::gpui_layouts(&ix, &g))
        {
            eprintln!("{name}: no GPUI layouts ({why}), no folder grid");
            continue;
        }
        let found = phoecord_sigs::locate::folder_icon::checked(&ix)
            .unwrap_or_else(|why| panic!("{name}: {why}"));
        eprintln!("{name}: folder grid {found:x?}");
        let args = if found.takes_name { 12 } else { 10 };
        assert_eq!(found.args, Some(args), "{name}");
        assert_eq!(found.layout.source, 0x20, "{name}");
        assert!(found.layout.image != 0, "{name}");
    }
}

/// NoSystemBadge (P.64): the `ITaskbarList3::SetOverlayIcon` wrapper and the tray picture picker
/// with its unread state are found on Discord 2.0.x (read on Stable 2.0.101652). 0.1.0.2498 has the
/// wrapper but picks the tray picture inline in its tray update, so its miss there is printed; a
/// picker found without the wrapper fails.
#[test]
fn the_system_badge_hooks_are_found_on_the_given_builds() {
    let Some(paths) = std::env::var_os("PHOECORD_PHOENIX_EXE") else {
        eprintln!("PHOECORD_PHOENIX_EXE is not set: nothing to check");
        return;
    };
    for path in std::env::split_paths(&paths) {
        let name = path.display().to_string();
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let parsed = BinaryFile::parse(&name, &data).unwrap_or_else(|e| panic!("{e}"));
        let ix = Index::new(parsed.image(), Isa::X86_64 { win64: true });
        let overlay = phoecord_sigs::locate::system_badge::taskbar_overlay(&ix);
        let tray = phoecord_sigs::locate::system_badge::tray_icon(&ix);
        eprintln!("{name}: taskbar overlay {overlay:x?}, tray icon {tray:x?}");
        if let Ok(t) = &tray {
            assert!(
                overlay.is_ok(),
                "{name}: a tray picker without the overlay wrapper"
            );
            assert_ne!(t.unread, t.plain, "{name}");
        }
    }
}

/// VoiceChatDoubleClick (P.74): one join function with the channel id at argument 1 on Phoenix
/// 2.0.x. The RVAs are printed (`--nocapture`) for the live check.
#[test]
fn the_voice_join_is_found_on_the_given_builds() {
    let Some(paths) = std::env::var_os("PHOECORD_PHOENIX_EXE") else {
        eprintln!("PHOECORD_PHOENIX_EXE is not set: nothing to check");
        return;
    };
    for path in std::env::split_paths(&paths) {
        let name = path.display().to_string();
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let parsed = BinaryFile::parse(&name, &data).unwrap_or_else(|e| panic!("{e}"));
        let ix = Index::new(parsed.image(), Isa::X86_64 { win64: true });
        let found = phoecord_sigs::locate::voice_join::voice_join(&ix)
            .unwrap_or_else(|why| panic!("{name}: {why}"));
        eprintln!("{name}: voice join {found:x?}");
        assert_eq!(found.channel_arg, 1, "{name}");
        assert!(
            !found.joins.is_empty() && found.joins.len() <= 4,
            "{name}: {found:x?}"
        );
    }
}

/// ColorSighted (P.59): the status mark's geometry function is found exactly once on each given
/// build, and its two patches rewrite `mov ebx, r8d` and `test r8b, r8b`.
#[test]
fn the_status_shape_patches_are_found_on_the_given_builds() {
    let Some(paths) = std::env::var_os("PHOECORD_PHOENIX_EXE") else {
        eprintln!("PHOECORD_PHOENIX_EXE is not set: nothing to check");
        return;
    };
    for path in std::env::split_paths(&paths) {
        let name = path.display().to_string();
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let parsed = BinaryFile::parse(&name, &data).unwrap_or_else(|e| panic!("{e}"));
        let image = parsed.image();
        let ix = Index::new(image, Isa::X86_64 { win64: true });
        let (_, targets) = check::desktop(image, &ix);
        let [kept, tested] = targets
            .tweaks
            .status_shape
            .unwrap_or_else(|e| panic!("{name}: status_shape: {e}"));
        eprintln!(
            "{name}: status_shape at {:#x} and {:#x}",
            kept.site, tested.site
        );
        assert_eq!(kept.shipped(), [0x44, 0x89, 0xC3], "{name}");
        assert_eq!(kept.patched(), [0x31, 0xDB, 0x90], "{name}");
        assert_eq!(tested.shipped(), [0x45, 0x84, 0xC0], "{name}");
        assert_eq!(tested.patched(), [0x45, 0x31, 0xC0], "{name}");
        assert_eq!(tested.site, kept.site + 6, "{name}");
    }
}

/// The roles section's builder (P.58) is found on every given build, once: the one function
/// loading "Collapse Roles" on a build whose toggle is whole, the toggle's caller's caller on a
/// build that splits it off (Stable 2.0.101321, whose builder reads 13 arguments), and never the
/// toggle itself. It never reads more arguments than the view wrap passes on.
#[test]
fn the_profile_roles_builder_is_found_on_the_given_builds() {
    let Some(paths) = std::env::var_os("PHOECORD_PHOENIX_EXE") else {
        eprintln!("PHOECORD_PHOENIX_EXE is not set: nothing to check");
        return;
    };
    for path in std::env::split_paths(&paths) {
        let name = path.display().to_string();
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let parsed = BinaryFile::parse(&name, &data).unwrap_or_else(|e| panic!("{e}"));
        let ix = Index::new(parsed.image(), Isa::X86_64 { win64: true });
        let found = phoecord_sigs::locate::profile_roles::roles_section(&ix)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let builder = ix.func(found).unwrap();
        assert!(
            phoecord_sigs::locate::stack_arity(&ix, &builder)
                .is_none_or(|args| args <= phoecord_sigs::locate::profile_roles::VIEW_WRAP_ARGS),
            "{name}: {found:#x} reads more arguments than the view wrap passes on"
        );
        let toggle = ix.literal(b"Collapse Roles").one("toggle").unwrap();
        assert_ne!(found, toggle.start, "{name}: the toggle is not the builder");
        // The builder is a whole function that reaches the toggle through its callees.
        assert!(
            ix.func(found).is_ok_and(|f| f.size() >= 0x400),
            "{name}: {found:#x} is too small to be the builder"
        );
    }
}

/// The member list's platform icons on Discord 2.0.x: wherever a build's rows are UI nodes, the
/// node SVG leaf is found with them (0.1.0.2498's rows are GPUI views and are skipped).
#[test]
fn the_member_nodes_have_their_icon_leaf_on_the_given_builds() {
    let Some(paths) = std::env::var_os("PHOECORD_PHOENIX_EXE") else {
        eprintln!("PHOECORD_PHOENIX_EXE is not set: nothing to check");
        return;
    };
    for path in std::env::split_paths(&paths) {
        let name = path.display().to_string();
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let parsed = BinaryFile::parse(&name, &data).unwrap_or_else(|e| panic!("{e}"));
        let ix = Index::new(parsed.image(), Isa::X86_64 { win64: true });
        let Ok(nodes) = phoecord_sigs::table::views::member_nodes(&ix, &|at| at) else {
            eprintln!("{name}: the member rows are not UI nodes");
            continue;
        };
        let svg = nodes
            .svg
            .unwrap_or_else(|| panic!("{name}: no node SVG leaf"));
        eprintln!("{name}: {svg:x?}");
        assert!(svg.color + 8 <= svg.size && svg.size <= 0x100, "{name}");
    }
}

/// IrcColors and the header marks on Discord 2.0.x: wherever a build's message headers are UI
/// nodes, each name call is a `call rel32` (what the hook points elsewhere), and the text
/// functions and a name colour producer are found with them.
#[test]
fn the_header_nodes_are_found_on_the_given_builds() {
    let Some(paths) = std::env::var_os("PHOECORD_PHOENIX_EXE") else {
        eprintln!("PHOECORD_PHOENIX_EXE is not set: nothing to check");
        return;
    };
    for path in std::env::split_paths(&paths) {
        let name = path.display().to_string();
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let parsed = BinaryFile::parse(&name, &data).unwrap_or_else(|e| panic!("{e}"));
        let image = parsed.image();
        let ix = Index::new(image, Isa::X86_64 { win64: true });
        let Ok(nodes) = phoecord_sigs::table::views::header_nodes(&ix, &|at| at) else {
            eprintln!("{name}: the message headers are not UI nodes");
            continue;
        };
        eprintln!("{name}: {nodes:x?}");
        assert!(!nodes.sites.is_empty(), "{name}: no name call");
        for &site in &nodes.sites {
            let code = image
                .read(site, 5)
                .unwrap_or_else(|| panic!("{name}: {site:#x}"));
            assert_eq!(code[0], 0xE8, "{name}: {site:#x} is not a call rel32");
            let rel = i32::from_le_bytes(code[1..5].try_into().unwrap());
            let target = (site + 5).wrapping_add_signed(rel as isize);
            assert_eq!(
                target, nodes.child_node,
                "{name}: {site:#x} calls {target:#x}"
            );
        }
        assert!(nodes.text.is_some(), "{name}: no text functions");
        assert!(
            !nodes.name_color.is_empty(),
            "{name}: no name colour producer"
        );
    }
}

/// IrcColors on Discord 2.0.x: the message serializer names where a message keeps its id and its
/// author, and the author's `User` its id (Stable 2.0.101321 and 2.0.101652: `id` +0x1e8,
/// `guild_id` +0, `author` +0x1d0, the user +0x10 into it, its id +0x28).
#[test]
fn the_message_author_is_found_on_the_given_builds() {
    let Some(paths) = std::env::var_os("PHOECORD_PHOENIX_EXE") else {
        eprintln!("PHOECORD_PHOENIX_EXE is not set: nothing to check");
        return;
    };
    for path in std::env::split_paths(&paths) {
        let name = path.display().to_string();
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let parsed = BinaryFile::parse(&name, &data).unwrap_or_else(|e| panic!("{e}"));
        let ix = Index::new(parsed.image(), Isa::X86_64 { win64: true });
        let found = phoecord_sigs::locate::message_author::message_author(&ix)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        eprintln!("{name}: {found:x?}");
        assert!(found.user <= 0x40, "{name}");
        assert_ne!(found.author, found.message_id, "{name}");
    }
}

/// HideNitroClutter: each row above the DM list has one slot, and both quest card views one
/// render, on each given Linux build.
#[test]
fn the_home_rows_and_the_quest_card_are_found_on_the_given_linux_builds() {
    let Some(paths) = std::env::var_os("PHOECORD_PHOENIX_ELF") else {
        eprintln!("PHOECORD_PHOENIX_ELF is not set: nothing to check");
        return;
    };
    for path in std::env::split_paths(&paths) {
        let name = path.display().to_string();
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let parsed = BinaryFile::parse(&name, &data).unwrap_or_else(|e| panic!("{e}"));
        let ix = Index::new(parsed.image(), Isa::X86_64 { win64: false });
        let targets = phoecord_sigs::targets::Targets::locate(&ix);
        let t = &targets.tweaks;
        for (row, found) in [
            ("nitro", &t.nav_nitro),
            ("shop", &t.nav_shop),
            ("quests", &t.nav_quests),
            ("icymi", &t.nav_icymi),
        ] {
            eprintln!("{name}: {row} {found:x?}");
            assert!(found.is_ok(), "{name}: {row}: {found:?}");
        }
        for view in ["quest_bar_render", "quest_bar_bounty_render"] {
            let found = targets
                .view_renders
                .iter()
                .find(|(n, _)| n == view)
                .map(|(_, f)| f.clone());
            eprintln!("{name}: {view} {found:x?}");
            assert!(matches!(found, Some(Ok(_))), "{name}: {view}: {found:?}");
        }
    }
}

/// The element ID recorder (`hooks::element_ids`, from Sunbird's element rules): GPUI's container
/// layout and the window's ID stack are found on each given Windows build, with an ID stack of
/// `ElementId`-sized entries, both `ElementId` name variants, and the `ElementId` inside the
/// `Div`'s `Interactivity`. Read on Stable 2.0.101321; on another build a miss is printed and
/// skipped unless it is a 2.0.x one.
#[test]
fn the_element_layout_is_found_on_the_given_builds() {
    let Some(paths) = std::env::var_os("PHOECORD_PHOENIX_EXE") else {
        eprintln!("PHOECORD_PHOENIX_EXE is not set: nothing to check");
        return;
    };
    for path in std::env::split_paths(&paths) {
        let name = path.display().to_string();
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let parsed = BinaryFile::parse(&name, &data).unwrap_or_else(|e| panic!("{e}"));
        let ix = Index::new(parsed.image(), Isa::X86_64 { win64: true });
        element_ids_on(&name, &ix, name.contains("phoenix-2.0."));
    }
}

/// [`the_element_layout_is_found_on_the_given_builds`] on Linux builds (System V).
#[test]
fn the_element_layout_is_found_on_the_given_linux_builds() {
    let Some(paths) = std::env::var_os("PHOECORD_PHOENIX_ELF") else {
        eprintln!("PHOECORD_PHOENIX_ELF is not set: nothing to check");
        return;
    };
    for path in std::env::split_paths(&paths) {
        let name = path.display().to_string();
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let parsed = BinaryFile::parse(&name, &data).unwrap_or_else(|e| panic!("{e}"));
        let ix = Index::new(parsed.image(), Isa::X86_64 { win64: false });
        element_ids_on(&name, &ix, true);
    }
}

fn element_ids_on(name: &str, ix: &Index<'_>, must: bool) {
    let found = match phoecord_sigs::locate::elements::element_ids(ix) {
        Ok(found) => found,
        Err(why) if !must => {
            eprintln!("{name}: no element layout ({why})");
            return;
        }
        Err(why) => panic!("{name}: {why}"),
    };
    eprintln!("{name}: element ids {found:x?}");
    let layout = found.layout;
    let stack = layout.id_stack;
    assert!(
        stack.inline > 1 && stack.entry % 8 == 0,
        "{name}: {stack:x?}"
    );
    assert_eq!(
        stack.capacity,
        stack.data + stack.inline * stack.entry,
        "{name}"
    );
    let [(name_tag, name_at), (named_tag, named_at)] = layout.names;
    assert_ne!(name_tag, named_tag, "{name}");
    for at in [name_at, named_at] {
        assert!(at + 24 <= stack.entry, "{name}: a name at {at:#x}");
    }
    assert_ne!(layout.div_layout, layout.children_layout, "{name}");
}

/// Element rules (from Sunbird's): everything they hook and write is found on each given Windows
/// build, the optional parts too, and `add_fonts`. Read on Stable 2.0.101321; on another build a
/// miss is printed and skipped unless it is a 2.0.x one.
#[test]
fn the_element_rules_targets_are_found_on_the_given_builds() {
    let Some(paths) = std::env::var_os("PHOECORD_PHOENIX_EXE") else {
        eprintln!("PHOECORD_PHOENIX_EXE is not set: nothing to check");
        return;
    };
    for path in std::env::split_paths(&paths) {
        let name = path.display().to_string();
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let parsed = BinaryFile::parse(&name, &data).unwrap_or_else(|e| panic!("{e}"));
        let ix = Index::new(parsed.image(), Isa::X86_64 { win64: true });
        element_rules_on(&name, &ix, name.contains("phoenix-2.0."));
    }
}

/// [`the_element_rules_targets_are_found_on_the_given_builds`] on Linux builds (System V).
#[test]
fn the_element_rules_targets_are_found_on_the_given_linux_builds() {
    let Some(paths) = std::env::var_os("PHOECORD_PHOENIX_ELF") else {
        eprintln!("PHOECORD_PHOENIX_ELF is not set: nothing to check");
        return;
    };
    for path in std::env::split_paths(&paths) {
        let name = path.display().to_string();
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let parsed = BinaryFile::parse(&name, &data).unwrap_or_else(|e| panic!("{e}"));
        let ix = Index::new(parsed.image(), Isa::X86_64 { win64: false });
        element_rules_on(&name, &ix, true);
    }
}

/// The element rules' redraw of cached views: GPUI's inlined `Window::refresh` (its
/// `refreshing` flag, the invalidator and `set_dirty`) is found on each given Windows build. Read
/// on Stable 2.0.101321 (`set_dirty` `0x149b74780` at its image base, invalidator `+0x37a8`,
/// refreshing `+0x4146`); on another build a miss is printed and skipped unless it is a 2.0.x one.
#[test]
fn the_window_refresh_is_found_on_the_given_builds() {
    let Some(paths) = std::env::var_os("PHOECORD_PHOENIX_EXE") else {
        eprintln!("PHOECORD_PHOENIX_EXE is not set: nothing to check");
        return;
    };
    for path in std::env::split_paths(&paths) {
        let name = path.display().to_string();
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let parsed = BinaryFile::parse(&name, &data).unwrap_or_else(|e| panic!("{e}"));
        let ix = Index::new(parsed.image(), Isa::X86_64 { win64: true });
        let found = match phoecord_sigs::locate::frames::window_refresh(&ix) {
            Ok(found) => found,
            Err(why) if !name.contains("phoenix-2.0.") => {
                eprintln!("{name}: no window refresh ({why})");
                continue;
            }
            Err(why) => panic!("{name}: {why}"),
        };
        eprintln!("{name}: window refresh {found:x?}");
        assert!(ix.image.is_code(found.set_dirty), "{name}");
        assert_ne!(found.invalidator, found.refreshing, "{name}");
        if name.contains("phoenix-2.0.101321") {
            assert_eq!(
                (found.invalidator, found.refreshing),
                (0x37a8, 0x4146),
                "{name}"
            );
        }
    }
}

fn element_rules_on(name: &str, ix: &Index<'_>, must: bool) {
    use phoecord_sigs::locate::{add_fonts, elements::element_rules};
    let found = match element_rules(ix) {
        Ok(found) => found,
        Err(why) if !must => {
            eprintln!("{name}: no element rules ({why})");
            return;
        }
        Err(why) => panic!("{name}: {why}"),
    };
    eprintln!("{name}: element rules {found:#x?}");
    let fonts = add_fonts(ix);
    eprintln!("{name}: add_fonts {fonts:x?}");
    if !must {
        return;
    }
    assert!(fonts.is_ok(), "{name}: {fonts:?}");
    let styles = found.styles;
    assert_ne!(styles.style, styles.hover, "{name}");
    assert!(
        styles.style.max(styles.hover) + 8 <= found.div.interactivity_size,
        "{name}"
    );
    assert_eq!(found.div.base_style, styles.style, "{name}");
    for (part, ok) in [
        ("svg", found.svg.as_ref().err()),
        ("nodes", found.nodes.as_ref().err()),
        ("paints", found.paints.as_ref().err()),
    ] {
        assert!(ok.is_none(), "{name}: {part}: {ok:?}");
    }
    let code = found.code();
    let mut starts = code.iter().map(|&(_, at)| at).collect::<Vec<_>>();
    starts.sort_unstable();
    starts.dedup();
    assert_eq!(starts.len(), code.len(), "{name}: {code:x?}");
}

/// The element ID recorder's bounds (layout bounds): GPUI's `TaffyLayoutEngine::layout_bounds`
/// is the one function that can panic in GPUI's `taffy.rs` and calls itself (`0x149d83c50` on
/// Stable 2.0.101321, image base `0x140000000`).
#[test]
fn the_layout_bounds_are_found_on_the_given_builds() {
    let Some(paths) = std::env::var_os("PHOECORD_PHOENIX_EXE") else {
        eprintln!("PHOECORD_PHOENIX_EXE is not set: nothing to check");
        return;
    };
    for path in std::env::split_paths(&paths) {
        let name = path.display().to_string();
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let parsed = BinaryFile::parse(&name, &data).unwrap_or_else(|e| panic!("{e}"));
        let ix = Index::new(parsed.image(), Isa::X86_64 { win64: true });
        let found = phoecord_sigs::locate::elements::layout_bounds(&ix)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        eprintln!("{name}: layout bounds {found:#x}");
    }
}

/// Task 2.4.34: the context menus' hook sites on each given build. Where the builders inline
/// `Vec<MenuItem>::push` (Stable 2.0.101652) the message menu still decodes, with its push the
/// grow of a full Vec, and the user and channel menus' rows passes and the channel menu's anchor
/// are found; 2.0.101321 finds them too.
#[test]
fn the_context_menus_hook_sites_are_found_on_the_given_builds() {
    let Some(paths) = std::env::var_os("PHOECORD_PHOENIX_EXE") else {
        eprintln!("PHOECORD_PHOENIX_EXE is not set: nothing to check");
        return;
    };
    for path in std::env::split_paths(&paths) {
        let name = path.display().to_string();
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let parsed = BinaryFile::parse(&name, &data).unwrap_or_else(|e| panic!("{e}"));
        let ix = Index::new(parsed.image(), Isa::X86_64 { win64: true });
        let menu = phoecord_sigs::locate::menu::message_context_menu(&ix)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        eprintln!(
            "{name}: records {:#x}, push {:#x} (grows: {})",
            menu.layout.size, menu.vec_push, menu.push_grows
        );
        phoecord_sigs::table::menus::build_call(&ix, menu.build_fn)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let names = phoecord_sigs::table::menus::target_names(&ix, &|a| a);
        for wanted in ["user_menu_rows", "channel_menu_rows", "channel_menu_anchor"] {
            let (_, found) = names
                .iter()
                .find(|(n, _)| n == wanted)
                .unwrap_or_else(|| panic!("{name}: {wanted} not reported"));
            assert!(found.is_ok(), "{name}: {wanted}: {found:?}");
        }
    }
}
