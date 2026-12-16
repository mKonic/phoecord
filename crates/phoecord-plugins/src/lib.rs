//! Built-in plugins, native Rust, on the unified Plugin API.
//!
//! Porting the v0 plugins (docs/ROADMAP.md, milestone 1.2): `no_track`, `silent_typing`,
//! `message_logger`, `fake_nitro` (emoji), `relationship_notifier`,
//! `unindent` and the new `clear_urls` are done. Once the WASM runtime is stable, each one moves
//! to its own WASM package and this crate shrinks to the few plugins that must stay native.

use phoecord_core::{Event, EventKind, Host, Manifest, Plugin, Verdict};

pub mod add_attachments;
pub mod always_animate;
pub mod always_expand_roles;
pub mod anonymise_file_names;
pub mod anti_rickroll;
pub mod better_activities;
pub mod better_gif_alt_text;
pub mod better_gif_picker;
pub mod better_role_context;
pub mod better_role_dot;
pub mod better_search;
pub mod better_sessions;
pub mod better_settings;
pub mod better_youtube_embeds;
pub mod bigger_stream_preview;
pub mod block_keywords;
mod bounded;
pub mod call_timer;
pub mod character_counter;
pub mod clear_urls;
pub mod client_theme;
pub mod color_sighted;
pub mod commands;
pub mod composer_select;
pub mod copy_emoji_markdown;
pub mod copy_file_contents;
pub mod copy_user_urls;
pub mod ctrl_enter_send;
pub mod custom_commands;
pub mod custom_rpc;
pub mod dearrow;
pub mod decor;
pub mod direct_file_download;
pub mod disable_call_idle;
pub mod dont_round_my_timestamps;
pub mod experiment_data;
pub mod experiments;
pub mod expression_manager;
pub mod fake_deafen;
pub mod fake_nitro;
pub mod fake_nitro_view;
pub mod fake_profile_themes;
pub mod favorite_emoji_first;
pub mod fix_codeblock_gap;
pub mod fix_embeds;
pub mod fix_images_quality;
pub mod fix_spotify_embeds;
pub mod follow_user;
pub mod force_owner_crown;
pub mod friend_invites;
pub mod full_search_context;
pub mod gif_names;
pub mod gif_paste;
pub mod gif_provider_switcher;
pub mod global_badges;
pub mod greet_sticker_picker;
pub mod header_marks;
pub mod hide_composer_buttons;
pub mod hide_media;
pub mod hide_nitro_clutter;
mod history;
pub mod i_love_spam;
pub mod image_filename;
pub mod image_link;
pub mod image_zoom;
pub mod implicit_relationships;
pub mod irc_colors;
pub mod jump_to_top;
pub mod keyword_notify;
pub mod member_count;
pub mod mention_avatars;
pub mod menu_gate;
pub mod message_click_actions;
pub mod message_latency;
pub mod message_link_embeds;
pub mod message_logger;
pub mod more_quick_reactions;
pub mod music_rich_presence;
pub mod mutual_group_dms;
pub mod names;
pub mod new_guild_settings;
pub mod no_accidental_calls;
pub mod no_animations;
pub mod no_blocked_messages;
pub mod no_f1;
pub mod no_mosaic;
pub mod no_onboarding_delay;
pub mod no_pending_count;
pub mod no_profile_themes;
pub mod no_reply_mention;
pub mod no_system_badge;
pub mod no_track;
pub mod no_typing_animation;
pub mod one_ping_per_dm;
pub mod oneko;
pub mod outside;
pub mod override_forum_defaults;
pub mod pause_invites_forever;
pub mod permission_free_will;
pub mod permissions_viewer;
pub mod petpet;
pub mod picture_in_picture;
pub mod picture_overrides;
pub mod pin_dms;
pub mod plain_folder_icon;
pub mod platform_indicators;
pub mod presence;
pub mod preview_message;
pub mod quest_master;
pub mod quick_mention;
pub mod quick_reply;
pub mod radial_status;
pub mod read_all_notifications;
pub mod relationship_notifier;
pub mod replace_google_search;
pub mod reply_timestamp;
pub mod reveal_all_spoilers;
pub mod reverse_image_search;
pub mod review_db;
pub mod rmcord;
pub mod role_color_everywhere;
pub mod role_colors;
pub mod send_and_forget;
pub mod send_timestamps;
pub mod server_info;
pub mod server_list_indicators;
pub mod settings;
pub mod shiki_codeblocks;
pub mod show_connections;
pub mod show_hidden_things;
pub mod show_me_your_name;
pub mod show_timeout_duration;
pub mod silent_delete;
pub mod silent_message_toggle;
pub mod silent_typing;
pub mod sort_friend_requests;
pub mod spoiler_mode;
pub mod spotify_controls;
pub mod spotify_share_commands;
pub mod spotify_tweaks;
pub mod state;
pub mod streamer_mode_on_stream;
pub mod text_replace;
pub mod translate;
pub mod typing_indicator;
pub mod typing_tweaks;
pub mod unindent;
pub mod unlocked_avatar_zoom;
pub mod unsuppress_embeds;
pub mod user_messages_pronouns;
pub mod user_voice_show;
pub mod usrbg;
pub mod valid_reply;
pub mod valid_user;
pub mod view_icons;
pub mod view_raw;
pub mod voice_chat_double_click;
pub mod voice_chat_utilities;
pub mod voice_download;
pub mod voice_messages;
pub mod volume_booster;
pub mod who_reacted;

#[cfg(test)]
mod archived_tests {
    use phoecord_core::archived::ARCHIVED;

    #[test]
    fn an_archived_plugin_is_not_built_in() {
        let built: Vec<String> = super::builtin()
            .iter()
            .map(|p| p.manifest().id.clone())
            .collect();
        for (id, why) in ARCHIVED {
            assert!(!built.iter().any(|b| b == id), "{id} is listed");
            assert!(
                !why.is_empty() && !why.contains(char::is_control),
                "{id}: one line"
            );
        }
    }
}

#[cfg(test)]
mod testutil;

/// The built-in plugins' own strings as `(plugin id, language, Fluent text)`: one file per plugin
/// and language, `crates/phoecord-plugins/i18n/<lang>/<plugin id>.ftl`. A plugin without a file
/// has no strings of its own. `scripts/check_i18n.py` checks `ru` (and `pl`) against `en`.
pub const I18N: &[(&str, &str, &str)] = &[
    (
        "permissions_viewer",
        "en",
        include_str!("../i18n/en/permissions_viewer.ftl"),
    ),
    (
        "permissions_viewer",
        "ru",
        include_str!("../i18n/ru/permissions_viewer.ftl"),
    ),
    (
        "permissions_viewer",
        "pl",
        include_str!("../i18n/pl/permissions_viewer.ftl"),
    ),
    (
        "better_sessions",
        "en",
        include_str!("../i18n/en/better_sessions.ftl"),
    ),
    (
        "better_sessions",
        "ru",
        include_str!("../i18n/ru/better_sessions.ftl"),
    ),
    (
        "better_sessions",
        "pl",
        include_str!("../i18n/pl/better_sessions.ftl"),
    ),
    ("commands", "en", include_str!("../i18n/en/commands.ftl")),
    ("commands", "ru", include_str!("../i18n/ru/commands.ftl")),
    ("commands", "pl", include_str!("../i18n/pl/commands.ftl")),
    (
        "custom_commands",
        "en",
        include_str!("../i18n/en/custom_commands.ftl"),
    ),
    (
        "custom_commands",
        "ru",
        include_str!("../i18n/ru/custom_commands.ftl"),
    ),
    (
        "custom_commands",
        "pl",
        include_str!("../i18n/pl/custom_commands.ftl"),
    ),
    (
        "custom_rpc",
        "en",
        include_str!("../i18n/en/custom_rpc.ftl"),
    ),
    (
        "custom_rpc",
        "ru",
        include_str!("../i18n/ru/custom_rpc.ftl"),
    ),
    (
        "custom_rpc",
        "pl",
        include_str!("../i18n/pl/custom_rpc.ftl"),
    ),
    (
        "follow_user",
        "en",
        include_str!("../i18n/en/follow_user.ftl"),
    ),
    (
        "follow_user",
        "ru",
        include_str!("../i18n/ru/follow_user.ftl"),
    ),
    (
        "follow_user",
        "pl",
        include_str!("../i18n/pl/follow_user.ftl"),
    ),
    (
        "friend_invites",
        "en",
        include_str!("../i18n/en/friend_invites.ftl"),
    ),
    (
        "friend_invites",
        "ru",
        include_str!("../i18n/ru/friend_invites.ftl"),
    ),
    (
        "friend_invites",
        "pl",
        include_str!("../i18n/pl/friend_invites.ftl"),
    ),
    (
        "pause_invites_forever",
        "en",
        include_str!("../i18n/en/pause_invites_forever.ftl"),
    ),
    (
        "pause_invites_forever",
        "ru",
        include_str!("../i18n/ru/pause_invites_forever.ftl"),
    ),
    (
        "pause_invites_forever",
        "pl",
        include_str!("../i18n/pl/pause_invites_forever.ftl"),
    ),
    ("petpet", "en", include_str!("../i18n/en/petpet.ftl")),
    ("petpet", "ru", include_str!("../i18n/ru/petpet.ftl")),
    ("petpet", "pl", include_str!("../i18n/pl/petpet.ftl")),
    (
        "quest_master",
        "en",
        include_str!("../i18n/en/quest_master.ftl"),
    ),
    (
        "quest_master",
        "ru",
        include_str!("../i18n/ru/quest_master.ftl"),
    ),
    (
        "quest_master",
        "pl",
        include_str!("../i18n/pl/quest_master.ftl"),
    ),
    (
        "relationship_notifier",
        "en",
        include_str!("../i18n/en/relationship_notifier.ftl"),
    ),
    (
        "relationship_notifier",
        "ru",
        include_str!("../i18n/ru/relationship_notifier.ftl"),
    ),
    (
        "relationship_notifier",
        "pl",
        include_str!("../i18n/pl/relationship_notifier.ftl"),
    ),
    ("review_db", "en", include_str!("../i18n/en/review_db.ftl")),
    ("review_db", "ru", include_str!("../i18n/ru/review_db.ftl")),
    ("review_db", "pl", include_str!("../i18n/pl/review_db.ftl")),
    ("rmcord", "en", include_str!("../i18n/en/rmcord.ftl")),
    ("rmcord", "ru", include_str!("../i18n/ru/rmcord.ftl")),
    ("rmcord", "pl", include_str!("../i18n/pl/rmcord.ftl")),
    (
        "server_info",
        "en",
        include_str!("../i18n/en/server_info.ftl"),
    ),
    (
        "server_info",
        "ru",
        include_str!("../i18n/ru/server_info.ftl"),
    ),
    (
        "silent_delete",
        "en",
        include_str!("../i18n/en/silent_delete.ftl"),
    ),
    (
        "silent_delete",
        "ru",
        include_str!("../i18n/ru/silent_delete.ftl"),
    ),
    (
        "silent_delete",
        "pl",
        include_str!("../i18n/pl/silent_delete.ftl"),
    ),
    (
        "spotify_share_commands",
        "en",
        include_str!("../i18n/en/spotify_share_commands.ftl"),
    ),
    (
        "spotify_share_commands",
        "ru",
        include_str!("../i18n/ru/spotify_share_commands.ftl"),
    ),
    (
        "spotify_share_commands",
        "pl",
        include_str!("../i18n/pl/spotify_share_commands.ftl"),
    ),
    ("translate", "en", include_str!("../i18n/en/translate.ftl")),
    ("translate", "ru", include_str!("../i18n/ru/translate.ftl")),
    ("translate", "pl", include_str!("../i18n/pl/translate.ftl")),
    (
        "unsuppress_embeds",
        "en",
        include_str!("../i18n/en/unsuppress_embeds.ftl"),
    ),
    (
        "unsuppress_embeds",
        "ru",
        include_str!("../i18n/ru/unsuppress_embeds.ftl"),
    ),
    (
        "unsuppress_embeds",
        "pl",
        include_str!("../i18n/pl/unsuppress_embeds.ftl"),
    ),
    (
        "view_icons",
        "en",
        include_str!("../i18n/en/view_icons.ftl"),
    ),
    (
        "view_icons",
        "ru",
        include_str!("../i18n/ru/view_icons.ftl"),
    ),
    (
        "view_icons",
        "pl",
        include_str!("../i18n/pl/view_icons.ftl"),
    ),
    (
        "better_role_dot",
        "en",
        include_str!("../i18n/en/better_role_dot.ftl"),
    ),
    (
        "better_role_dot",
        "ru",
        include_str!("../i18n/ru/better_role_dot.ftl"),
    ),
    (
        "better_role_dot",
        "pl",
        include_str!("../i18n/pl/better_role_dot.ftl"),
    ),
    (
        "copy_user_urls",
        "en",
        include_str!("../i18n/en/copy_user_urls.ftl"),
    ),
    (
        "copy_user_urls",
        "ru",
        include_str!("../i18n/ru/copy_user_urls.ftl"),
    ),
    (
        "copy_user_urls",
        "pl",
        include_str!("../i18n/pl/copy_user_urls.ftl"),
    ),
    (
        "image_zoom",
        "en",
        include_str!("../i18n/en/image_zoom.ftl"),
    ),
    (
        "image_zoom",
        "ru",
        include_str!("../i18n/ru/image_zoom.ftl"),
    ),
    (
        "image_zoom",
        "pl",
        include_str!("../i18n/pl/image_zoom.ftl"),
    ),
    (
        "picture_in_picture",
        "en",
        include_str!("../i18n/en/picture_in_picture.ftl"),
    ),
    (
        "picture_in_picture",
        "ru",
        include_str!("../i18n/ru/picture_in_picture.ftl"),
    ),
    (
        "picture_in_picture",
        "pl",
        include_str!("../i18n/pl/picture_in_picture.ftl"),
    ),
    (
        "image_filename",
        "en",
        include_str!("../i18n/en/image_filename.ftl"),
    ),
    (
        "image_filename",
        "ru",
        include_str!("../i18n/ru/image_filename.ftl"),
    ),
    (
        "image_filename",
        "pl",
        include_str!("../i18n/pl/image_filename.ftl"),
    ),
    (
        "reveal_all_spoilers",
        "en",
        include_str!("../i18n/en/reveal_all_spoilers.ftl"),
    ),
    (
        "reveal_all_spoilers",
        "ru",
        include_str!("../i18n/ru/reveal_all_spoilers.ftl"),
    ),
    (
        "reveal_all_spoilers",
        "pl",
        include_str!("../i18n/pl/reveal_all_spoilers.ftl"),
    ),
    (
        "copy_emoji_markdown",
        "en",
        include_str!("../i18n/en/copy_emoji_markdown.ftl"),
    ),
    (
        "copy_emoji_markdown",
        "ru",
        include_str!("../i18n/ru/copy_emoji_markdown.ftl"),
    ),
    (
        "copy_emoji_markdown",
        "pl",
        include_str!("../i18n/pl/copy_emoji_markdown.ftl"),
    ),
    (
        "add_attachments",
        "en",
        include_str!("../i18n/en/add_attachments.ftl"),
    ),
    (
        "add_attachments",
        "ru",
        include_str!("../i18n/ru/add_attachments.ftl"),
    ),
    (
        "add_attachments",
        "pl",
        include_str!("../i18n/pl/add_attachments.ftl"),
    ),
    (
        "copy_file_contents",
        "en",
        include_str!("../i18n/en/copy_file_contents.ftl"),
    ),
    (
        "copy_file_contents",
        "ru",
        include_str!("../i18n/ru/copy_file_contents.ftl"),
    ),
    (
        "copy_file_contents",
        "pl",
        include_str!("../i18n/pl/copy_file_contents.ftl"),
    ),
    (
        "one_ping_per_dm",
        "en",
        include_str!("../i18n/en/one_ping_per_dm.ftl"),
    ),
    (
        "one_ping_per_dm",
        "ru",
        include_str!("../i18n/ru/one_ping_per_dm.ftl"),
    ),
    (
        "one_ping_per_dm",
        "pl",
        include_str!("../i18n/pl/one_ping_per_dm.ftl"),
    ),
    (
        "sort_friend_requests",
        "en",
        include_str!("../i18n/en/sort_friend_requests.ftl"),
    ),
    (
        "sort_friend_requests",
        "ru",
        include_str!("../i18n/ru/sort_friend_requests.ftl"),
    ),
    (
        "sort_friend_requests",
        "pl",
        include_str!("../i18n/pl/sort_friend_requests.ftl"),
    ),
    (
        "preview_message",
        "en",
        include_str!("../i18n/en/preview_message.ftl"),
    ),
    (
        "preview_message",
        "ru",
        include_str!("../i18n/ru/preview_message.ftl"),
    ),
    (
        "preview_message",
        "pl",
        include_str!("../i18n/pl/preview_message.ftl"),
    ),
    (
        "jump_to_top",
        "en",
        include_str!("../i18n/en/jump_to_top.ftl"),
    ),
    (
        "jump_to_top",
        "ru",
        include_str!("../i18n/ru/jump_to_top.ftl"),
    ),
    (
        "jump_to_top",
        "pl",
        include_str!("../i18n/pl/jump_to_top.ftl"),
    ),
    (
        "permission_free_will",
        "en",
        concat!(
            include_str!("../i18n/en/permission_free_will.ftl"),
            "\n",
            include_str!("../i18n/en/permissions_viewer.ftl"),
        ),
    ),
    (
        "permission_free_will",
        "ru",
        concat!(
            include_str!("../i18n/ru/permission_free_will.ftl"),
            "\n",
            include_str!("../i18n/ru/permissions_viewer.ftl"),
        ),
    ),
    (
        "permission_free_will",
        "pl",
        concat!(
            include_str!("../i18n/pl/permission_free_will.ftl"),
            "\n",
            include_str!("../i18n/pl/permissions_viewer.ftl"),
        ),
    ),
    (
        "full_search_context",
        "en",
        include_str!("../i18n/en/full_search_context.ftl"),
    ),
    (
        "full_search_context",
        "ru",
        include_str!("../i18n/ru/full_search_context.ftl"),
    ),
    (
        "full_search_context",
        "pl",
        include_str!("../i18n/pl/full_search_context.ftl"),
    ),
    (
        "hide_media",
        "en",
        include_str!("../i18n/en/hide_media.ftl"),
    ),
    (
        "hide_media",
        "ru",
        include_str!("../i18n/ru/hide_media.ftl"),
    ),
    (
        "hide_media",
        "pl",
        include_str!("../i18n/pl/hide_media.ftl"),
    ),
    (
        "replace_google_search",
        "en",
        include_str!("../i18n/en/replace_google_search.ftl"),
    ),
    (
        "replace_google_search",
        "ru",
        include_str!("../i18n/ru/replace_google_search.ftl"),
    ),
    (
        "replace_google_search",
        "pl",
        include_str!("../i18n/pl/replace_google_search.ftl"),
    ),
    (
        "direct_file_download",
        "en",
        include_str!("../i18n/en/direct_file_download.ftl"),
    ),
    (
        "direct_file_download",
        "ru",
        include_str!("../i18n/ru/direct_file_download.ftl"),
    ),
    (
        "direct_file_download",
        "pl",
        include_str!("../i18n/pl/direct_file_download.ftl"),
    ),
    (
        "reverse_image_search",
        "en",
        include_str!("../i18n/en/reverse_image_search.ftl"),
    ),
    (
        "reverse_image_search",
        "ru",
        include_str!("../i18n/ru/reverse_image_search.ftl"),
    ),
    (
        "reverse_image_search",
        "pl",
        include_str!("../i18n/pl/reverse_image_search.ftl"),
    ),
    (
        "better_role_context",
        "en",
        include_str!("../i18n/en/better_role_context.ftl"),
    ),
    (
        "better_role_context",
        "ru",
        include_str!("../i18n/ru/better_role_context.ftl"),
    ),
    ("view_raw", "en", include_str!("../i18n/en/view_raw.ftl")),
    ("view_raw", "ru", include_str!("../i18n/ru/view_raw.ftl")),
    ("view_raw", "pl", include_str!("../i18n/pl/view_raw.ftl")),
    (
        "voice_chat_utilities",
        "en",
        include_str!("../i18n/en/voice_chat_utilities.ftl"),
    ),
    (
        "voice_chat_utilities",
        "ru",
        include_str!("../i18n/ru/voice_chat_utilities.ftl"),
    ),
    (
        "voice_chat_utilities",
        "pl",
        include_str!("../i18n/pl/voice_chat_utilities.ftl"),
    ),
    (
        "message_click_actions",
        "en",
        include_str!("../i18n/en/message_click_actions.ftl"),
    ),
    (
        "message_click_actions",
        "ru",
        include_str!("../i18n/ru/message_click_actions.ftl"),
    ),
    (
        "message_click_actions",
        "pl",
        include_str!("../i18n/pl/message_click_actions.ftl"),
    ),
    (
        "shiki_codeblocks",
        "en",
        include_str!("../i18n/en/shiki_codeblocks.ftl"),
    ),
    (
        "shiki_codeblocks",
        "ru",
        include_str!("../i18n/ru/shiki_codeblocks.ftl"),
    ),
    (
        "shiki_codeblocks",
        "pl",
        include_str!("../i18n/pl/shiki_codeblocks.ftl"),
    ),
    (
        "show_connections",
        "en",
        include_str!("../i18n/en/show_connections.ftl"),
    ),
    (
        "show_connections",
        "ru",
        include_str!("../i18n/ru/show_connections.ftl"),
    ),
    (
        "show_connections",
        "pl",
        include_str!("../i18n/pl/show_connections.ftl"),
    ),
    (
        "show_timeout_duration",
        "en",
        include_str!("../i18n/en/show_timeout_duration.ftl"),
    ),
    (
        "show_timeout_duration",
        "ru",
        include_str!("../i18n/ru/show_timeout_duration.ftl"),
    ),
    (
        "show_timeout_duration",
        "pl",
        include_str!("../i18n/pl/show_timeout_duration.ftl"),
    ),
    (
        "user_messages_pronouns",
        "en",
        include_str!("../i18n/en/user_messages_pronouns.ftl"),
    ),
    (
        "user_messages_pronouns",
        "ru",
        include_str!("../i18n/ru/user_messages_pronouns.ftl"),
    ),
    (
        "user_messages_pronouns",
        "pl",
        include_str!("../i18n/pl/user_messages_pronouns.ftl"),
    ),
    ("pin_dms", "en", include_str!("../i18n/en/pin_dms.ftl")),
    ("pin_dms", "ru", include_str!("../i18n/ru/pin_dms.ftl")),
    ("pin_dms", "pl", include_str!("../i18n/pl/pin_dms.ftl")),
    (
        "call_timer",
        "en",
        include_str!("../i18n/en/call_timer.ftl"),
    ),
    (
        "call_timer",
        "ru",
        include_str!("../i18n/ru/call_timer.ftl"),
    ),
    (
        "call_timer",
        "pl",
        include_str!("../i18n/pl/call_timer.ftl"),
    ),
    (
        "bigger_stream_preview",
        "en",
        include_str!("../i18n/en/bigger_stream_preview.ftl"),
    ),
    (
        "bigger_stream_preview",
        "ru",
        include_str!("../i18n/ru/bigger_stream_preview.ftl"),
    ),
    (
        "bigger_stream_preview",
        "pl",
        include_str!("../i18n/pl/bigger_stream_preview.ftl"),
    ),
    (
        "show_me_your_name",
        "en",
        include_str!("../i18n/en/show_me_your_name.ftl"),
    ),
    (
        "show_me_your_name",
        "ru",
        include_str!("../i18n/ru/show_me_your_name.ftl"),
    ),
    (
        "show_me_your_name",
        "pl",
        include_str!("../i18n/pl/show_me_your_name.ftl"),
    ),
    (
        "unlocked_avatar_zoom",
        "en",
        include_str!("../i18n/en/unlocked_avatar_zoom.ftl"),
    ),
    (
        "unlocked_avatar_zoom",
        "ru",
        include_str!("../i18n/ru/unlocked_avatar_zoom.ftl"),
    ),
    (
        "unlocked_avatar_zoom",
        "pl",
        include_str!("../i18n/pl/unlocked_avatar_zoom.ftl"),
    ),
    (
        "volume_booster",
        "en",
        include_str!("../i18n/en/volume_booster.ftl"),
    ),
    (
        "volume_booster",
        "ru",
        include_str!("../i18n/ru/volume_booster.ftl"),
    ),
    (
        "volume_booster",
        "pl",
        include_str!("../i18n/pl/volume_booster.ftl"),
    ),
    (
        "voice_download",
        "en",
        include_str!("../i18n/en/voice_download.ftl"),
    ),
    (
        "voice_download",
        "ru",
        include_str!("../i18n/ru/voice_download.ftl"),
    ),
    (
        "voice_download",
        "pl",
        include_str!("../i18n/pl/voice_download.ftl"),
    ),
    (
        "voice_messages",
        "en",
        include_str!("../i18n/en/voice_messages.ftl"),
    ),
    (
        "voice_messages",
        "ru",
        include_str!("../i18n/ru/voice_messages.ftl"),
    ),
    (
        "voice_messages",
        "pl",
        include_str!("../i18n/pl/voice_messages.ftl"),
    ),
    (
        "anonymise_file_names",
        "en",
        include_str!("../i18n/en/anonymise_file_names.ftl"),
    ),
    (
        "anonymise_file_names",
        "ru",
        include_str!("../i18n/ru/anonymise_file_names.ftl"),
    ),
    (
        "anonymise_file_names",
        "pl",
        include_str!("../i18n/pl/anonymise_file_names.ftl"),
    ),
    (
        "anti_rickroll",
        "en",
        include_str!("../i18n/en/anti_rickroll.ftl"),
    ),
    (
        "anti_rickroll",
        "ru",
        include_str!("../i18n/ru/anti_rickroll.ftl"),
    ),
    (
        "anti_rickroll",
        "pl",
        include_str!("../i18n/pl/anti_rickroll.ftl"),
    ),
    (
        "better_activities",
        "en",
        include_str!("../i18n/en/better_activities.ftl"),
    ),
    (
        "better_activities",
        "ru",
        include_str!("../i18n/ru/better_activities.ftl"),
    ),
    (
        "better_activities",
        "pl",
        include_str!("../i18n/pl/better_activities.ftl"),
    ),
    (
        "clear_urls",
        "en",
        include_str!("../i18n/en/clear_urls.ftl"),
    ),
    (
        "clear_urls",
        "ru",
        include_str!("../i18n/ru/clear_urls.ftl"),
    ),
    (
        "clear_urls",
        "pl",
        include_str!("../i18n/pl/clear_urls.ftl"),
    ),
    (
        "expression_manager",
        "en",
        include_str!("../i18n/en/expression_manager.ftl"),
    ),
    (
        "expression_manager",
        "ru",
        include_str!("../i18n/ru/expression_manager.ftl"),
    ),
    (
        "expression_manager",
        "pl",
        include_str!("../i18n/pl/expression_manager.ftl"),
    ),
    (
        "quick_mention",
        "en",
        include_str!("../i18n/en/quick_mention.ftl"),
    ),
    (
        "quick_mention",
        "ru",
        include_str!("../i18n/ru/quick_mention.ftl"),
    ),
    (
        "quick_mention",
        "pl",
        include_str!("../i18n/pl/quick_mention.ftl"),
    ),
    (
        "quick_reply",
        "en",
        include_str!("../i18n/en/quick_reply.ftl"),
    ),
    (
        "quick_reply",
        "ru",
        include_str!("../i18n/ru/quick_reply.ftl"),
    ),
    (
        "quick_reply",
        "pl",
        include_str!("../i18n/pl/quick_reply.ftl"),
    ),
    (
        "irc_colors",
        "en",
        include_str!("../i18n/en/irc_colors.ftl"),
    ),
    (
        "irc_colors",
        "ru",
        include_str!("../i18n/ru/irc_colors.ftl"),
    ),
    (
        "irc_colors",
        "pl",
        include_str!("../i18n/pl/irc_colors.ftl"),
    ),
    (
        "role_color_everywhere",
        "en",
        include_str!("../i18n/en/role_color_everywhere.ftl"),
    ),
    (
        "role_color_everywhere",
        "ru",
        include_str!("../i18n/ru/role_color_everywhere.ftl"),
    ),
    (
        "role_color_everywhere",
        "pl",
        include_str!("../i18n/pl/role_color_everywhere.ftl"),
    ),
    (
        "typing_tweaks",
        "en",
        include_str!("../i18n/en/typing_tweaks.ftl"),
    ),
    (
        "typing_tweaks",
        "ru",
        include_str!("../i18n/ru/typing_tweaks.ftl"),
    ),
    (
        "typing_tweaks",
        "pl",
        include_str!("../i18n/pl/typing_tweaks.ftl"),
    ),
    // P.40: NoTypingAnimation's plain typing line says it in TypingTweaks' words.
    (
        "no_typing_animation",
        "en",
        include_str!("../i18n/en/typing_tweaks.ftl"),
    ),
    (
        "no_typing_animation",
        "ru",
        include_str!("../i18n/ru/typing_tweaks.ftl"),
    ),
    (
        "no_typing_animation",
        "pl",
        include_str!("../i18n/pl/typing_tweaks.ftl"),
    ),
    (
        "typing_indicator",
        "en",
        include_str!("../i18n/en/typing_indicator.ftl"),
    ),
    (
        "typing_indicator",
        "ru",
        include_str!("../i18n/ru/typing_indicator.ftl"),
    ),
    (
        "typing_indicator",
        "pl",
        include_str!("../i18n/pl/typing_indicator.ftl"),
    ),
    ("dearrow", "en", include_str!("../i18n/en/dearrow.ftl")),
    ("dearrow", "ru", include_str!("../i18n/ru/dearrow.ftl")),
    ("dearrow", "pl", include_str!("../i18n/pl/dearrow.ftl")),
    (
        "experiments",
        "en",
        include_str!("../i18n/en/experiments.ftl"),
    ),
    (
        "experiments",
        "ru",
        include_str!("../i18n/ru/experiments.ftl"),
    ),
    (
        "experiments",
        "pl",
        include_str!("../i18n/pl/experiments.ftl"),
    ),
    (
        "fake_deafen",
        "en",
        include_str!("../i18n/en/fake_deafen.ftl"),
    ),
    (
        "fake_deafen",
        "ru",
        include_str!("../i18n/ru/fake_deafen.ftl"),
    ),
    (
        "fake_deafen",
        "pl",
        include_str!("../i18n/pl/fake_deafen.ftl"),
    ),
    (
        "show_hidden_things",
        "en",
        include_str!("../i18n/en/show_hidden_things.ftl"),
    ),
    (
        "show_hidden_things",
        "ru",
        include_str!("../i18n/ru/show_hidden_things.ftl"),
    ),
    (
        "show_hidden_things",
        "pl",
        include_str!("../i18n/pl/show_hidden_things.ftl"),
    ),
    (
        "fake_nitro",
        "en",
        include_str!("../i18n/en/fake_nitro.ftl"),
    ),
    (
        "fake_nitro",
        "ru",
        include_str!("../i18n/ru/fake_nitro.ftl"),
    ),
    (
        "fake_nitro",
        "pl",
        include_str!("../i18n/pl/fake_nitro.ftl"),
    ),
    (
        "fake_profile_themes",
        "en",
        include_str!("../i18n/en/fake_profile_themes.ftl"),
    ),
    (
        "fake_profile_themes",
        "ru",
        include_str!("../i18n/ru/fake_profile_themes.ftl"),
    ),
    (
        "fake_profile_themes",
        "pl",
        include_str!("../i18n/pl/fake_profile_themes.ftl"),
    ),
    (
        "fix_images_quality",
        "en",
        include_str!("../i18n/en/fix_images_quality.ftl"),
    ),
    (
        "fix_images_quality",
        "ru",
        include_str!("../i18n/ru/fix_images_quality.ftl"),
    ),
    (
        "fix_images_quality",
        "pl",
        include_str!("../i18n/pl/fix_images_quality.ftl"),
    ),
    ("gif_names", "en", include_str!("../i18n/en/gif_names.ftl")),
    ("gif_names", "ru", include_str!("../i18n/ru/gif_names.ftl")),
    ("gif_names", "pl", include_str!("../i18n/pl/gif_names.ftl")),
    (
        "server_list_indicators",
        "en",
        include_str!("../i18n/en/server_list_indicators.ftl"),
    ),
    (
        "server_list_indicators",
        "ru",
        include_str!("../i18n/ru/server_list_indicators.ftl"),
    ),
    (
        "server_list_indicators",
        "pl",
        include_str!("../i18n/pl/server_list_indicators.ftl"),
    ),
    (
        "gif_provider_switcher",
        "en",
        include_str!("../i18n/en/gif_provider_switcher.ftl"),
    ),
    (
        "gif_provider_switcher",
        "ru",
        include_str!("../i18n/ru/gif_provider_switcher.ftl"),
    ),
    (
        "gif_provider_switcher",
        "pl",
        include_str!("../i18n/pl/gif_provider_switcher.ftl"),
    ),
    (
        "greet_sticker_picker",
        "en",
        include_str!("../i18n/en/greet_sticker_picker.ftl"),
    ),
    (
        "greet_sticker_picker",
        "ru",
        include_str!("../i18n/ru/greet_sticker_picker.ftl"),
    ),
    (
        "greet_sticker_picker",
        "pl",
        include_str!("../i18n/pl/greet_sticker_picker.ftl"),
    ),
    (
        "implicit_relationships",
        "en",
        include_str!("../i18n/en/implicit_relationships.ftl"),
    ),
    (
        "implicit_relationships",
        "ru",
        include_str!("../i18n/ru/implicit_relationships.ftl"),
    ),
    (
        "implicit_relationships",
        "pl",
        include_str!("../i18n/pl/implicit_relationships.ftl"),
    ),
    (
        "user_voice_show",
        "en",
        include_str!("../i18n/en/user_voice_show.ftl"),
    ),
    (
        "user_voice_show",
        "ru",
        include_str!("../i18n/ru/user_voice_show.ftl"),
    ),
    (
        "user_voice_show",
        "pl",
        include_str!("../i18n/pl/user_voice_show.ftl"),
    ),
    (
        "message_latency",
        "en",
        include_str!("../i18n/en/message_latency.ftl"),
    ),
    (
        "message_latency",
        "ru",
        include_str!("../i18n/ru/message_latency.ftl"),
    ),
    (
        "message_latency",
        "pl",
        include_str!("../i18n/pl/message_latency.ftl"),
    ),
    (
        "message_link_embeds",
        "en",
        include_str!("../i18n/en/message_link_embeds.ftl"),
    ),
    (
        "message_link_embeds",
        "ru",
        include_str!("../i18n/ru/message_link_embeds.ftl"),
    ),
    (
        "message_link_embeds",
        "pl",
        include_str!("../i18n/pl/message_link_embeds.ftl"),
    ),
    (
        "message_logger",
        "en",
        include_str!("../i18n/en/message_logger.ftl"),
    ),
    (
        "message_logger",
        "ru",
        include_str!("../i18n/ru/message_logger.ftl"),
    ),
    (
        "message_logger",
        "pl",
        include_str!("../i18n/pl/message_logger.ftl"),
    ),
    (
        "music_rich_presence",
        "en",
        include_str!("../i18n/en/music_rich_presence.ftl"),
    ),
    (
        "music_rich_presence",
        "ru",
        include_str!("../i18n/ru/music_rich_presence.ftl"),
    ),
    (
        "music_rich_presence",
        "pl",
        include_str!("../i18n/pl/music_rich_presence.ftl"),
    ),
    (
        "new_guild_settings",
        "en",
        include_str!("../i18n/en/new_guild_settings.ftl"),
    ),
    (
        "new_guild_settings",
        "ru",
        include_str!("../i18n/ru/new_guild_settings.ftl"),
    ),
    (
        "new_guild_settings",
        "pl",
        include_str!("../i18n/pl/new_guild_settings.ftl"),
    ),
    (
        "no_blocked_messages",
        "en",
        include_str!("../i18n/en/no_blocked_messages.ftl"),
    ),
    (
        "no_blocked_messages",
        "ru",
        include_str!("../i18n/ru/no_blocked_messages.ftl"),
    ),
    (
        "no_blocked_messages",
        "pl",
        include_str!("../i18n/pl/no_blocked_messages.ftl"),
    ),
    (
        "no_reply_mention",
        "en",
        include_str!("../i18n/en/no_reply_mention.ftl"),
    ),
    (
        "no_reply_mention",
        "ru",
        include_str!("../i18n/ru/no_reply_mention.ftl"),
    ),
    (
        "no_reply_mention",
        "pl",
        include_str!("../i18n/pl/no_reply_mention.ftl"),
    ),
    (
        "override_forum_defaults",
        "en",
        include_str!("../i18n/en/override_forum_defaults.ftl"),
    ),
    (
        "override_forum_defaults",
        "ru",
        include_str!("../i18n/ru/override_forum_defaults.ftl"),
    ),
    (
        "override_forum_defaults",
        "pl",
        include_str!("../i18n/pl/override_forum_defaults.ftl"),
    ),
    (
        "read_all_notifications_button",
        "en",
        include_str!("../i18n/en/read_all_notifications_button.ftl"),
    ),
    (
        "read_all_notifications_button",
        "ru",
        include_str!("../i18n/ru/read_all_notifications_button.ftl"),
    ),
    (
        "read_all_notifications_button",
        "pl",
        include_str!("../i18n/pl/read_all_notifications_button.ftl"),
    ),
    (
        "send_timestamps",
        "en",
        include_str!("../i18n/en/send_timestamps.ftl"),
    ),
    (
        "send_timestamps",
        "ru",
        include_str!("../i18n/ru/send_timestamps.ftl"),
    ),
    (
        "send_timestamps",
        "pl",
        include_str!("../i18n/pl/send_timestamps.ftl"),
    ),
    (
        "silent_message_toggle",
        "en",
        include_str!("../i18n/en/silent_message_toggle.ftl"),
    ),
    (
        "silent_message_toggle",
        "ru",
        include_str!("../i18n/ru/silent_message_toggle.ftl"),
    ),
    (
        "silent_message_toggle",
        "pl",
        include_str!("../i18n/pl/silent_message_toggle.ftl"),
    ),
    (
        "silent_typing",
        "en",
        include_str!("../i18n/en/silent_typing.ftl"),
    ),
    (
        "silent_typing",
        "ru",
        include_str!("../i18n/ru/silent_typing.ftl"),
    ),
    (
        "silent_typing",
        "pl",
        include_str!("../i18n/pl/silent_typing.ftl"),
    ),
    (
        "valid_reply",
        "en",
        include_str!("../i18n/en/valid_reply.ftl"),
    ),
    (
        "valid_reply",
        "ru",
        include_str!("../i18n/ru/valid_reply.ftl"),
    ),
    (
        "valid_reply",
        "pl",
        include_str!("../i18n/pl/valid_reply.ftl"),
    ),
    (
        "valid_user",
        "en",
        include_str!("../i18n/en/valid_user.ftl"),
    ),
    (
        "valid_user",
        "ru",
        include_str!("../i18n/ru/valid_user.ftl"),
    ),
    (
        "valid_user",
        "pl",
        include_str!("../i18n/pl/valid_user.ftl"),
    ),
    (
        "block_keywords",
        "en",
        include_str!("../i18n/en/block_keywords.ftl"),
    ),
    (
        "block_keywords",
        "ru",
        include_str!("../i18n/ru/block_keywords.ftl"),
    ),
    (
        "block_keywords",
        "pl",
        include_str!("../i18n/pl/block_keywords.ftl"),
    ),
    (
        "fix_embeds",
        "en",
        include_str!("../i18n/en/fix_embeds.ftl"),
    ),
    (
        "fix_embeds",
        "ru",
        include_str!("../i18n/ru/fix_embeds.ftl"),
    ),
    (
        "fix_embeds",
        "pl",
        include_str!("../i18n/pl/fix_embeds.ftl"),
    ),
    (
        "spoiler_mode",
        "en",
        include_str!("../i18n/en/spoiler_mode.ftl"),
    ),
    (
        "spoiler_mode",
        "ru",
        include_str!("../i18n/ru/spoiler_mode.ftl"),
    ),
    (
        "spoiler_mode",
        "pl",
        include_str!("../i18n/pl/spoiler_mode.ftl"),
    ),
    (
        "keyword_notify",
        "en",
        include_str!("../i18n/en/keyword_notify.ftl"),
    ),
    (
        "keyword_notify",
        "ru",
        include_str!("../i18n/ru/keyword_notify.ftl"),
    ),
    (
        "keyword_notify",
        "pl",
        include_str!("../i18n/pl/keyword_notify.ftl"),
    ),
    ("usrbg", "en", include_str!("../i18n/en/usrbg.ftl")),
    ("usrbg", "ru", include_str!("../i18n/ru/usrbg.ftl")),
    ("usrbg", "pl", include_str!("../i18n/pl/usrbg.ftl")),
    (
        "global_badges",
        "en",
        include_str!("../i18n/en/global_badges.ftl"),
    ),
    (
        "global_badges",
        "ru",
        include_str!("../i18n/ru/global_badges.ftl"),
    ),
    (
        "global_badges",
        "pl",
        include_str!("../i18n/pl/global_badges.ftl"),
    ),
    (
        "spotify_tweaks",
        "en",
        include_str!("../i18n/en/spotify_tweaks.ftl"),
    ),
    (
        "spotify_tweaks",
        "ru",
        include_str!("../i18n/ru/spotify_tweaks.ftl"),
    ),
    (
        "spotify_tweaks",
        "pl",
        include_str!("../i18n/pl/spotify_tweaks.ftl"),
    ),
    (
        "no_animations",
        "en",
        include_str!("../i18n/en/no_animations.ftl"),
    ),
    (
        "no_animations",
        "ru",
        include_str!("../i18n/ru/no_animations.ftl"),
    ),
    (
        "no_animations",
        "pl",
        include_str!("../i18n/pl/no_animations.ftl"),
    ),
    (
        "better_settings",
        "en",
        include_str!("../i18n/en/better_settings.ftl"),
    ),
    (
        "better_settings",
        "ru",
        include_str!("../i18n/ru/better_settings.ftl"),
    ),
    (
        "better_settings",
        "pl",
        include_str!("../i18n/pl/better_settings.ftl"),
    ),
    (
        "fix_spotify_embeds",
        "en",
        include_str!("../i18n/en/fix_spotify_embeds.ftl"),
    ),
    (
        "fix_spotify_embeds",
        "ru",
        include_str!("../i18n/ru/fix_spotify_embeds.ftl"),
    ),
    (
        "fix_spotify_embeds",
        "pl",
        include_str!("../i18n/pl/fix_spotify_embeds.ftl"),
    ),
    (
        "better_youtube_embeds",
        "en",
        include_str!("../i18n/en/better_youtube_embeds.ftl"),
    ),
    (
        "better_youtube_embeds",
        "ru",
        include_str!("../i18n/ru/better_youtube_embeds.ftl"),
    ),
    (
        "better_youtube_embeds",
        "pl",
        include_str!("../i18n/pl/better_youtube_embeds.ftl"),
    ),
    (
        "voice_chat_double_click",
        "en",
        include_str!("../i18n/en/voice_chat_double_click.ftl"),
    ),
    (
        "voice_chat_double_click",
        "ru",
        include_str!("../i18n/ru/voice_chat_double_click.ftl"),
    ),
    (
        "voice_chat_double_click",
        "pl",
        include_str!("../i18n/pl/voice_chat_double_click.ftl"),
    ),
    (
        "no_pending_count",
        "en",
        include_str!("../i18n/en/no_pending_count.ftl"),
    ),
    (
        "no_pending_count",
        "ru",
        include_str!("../i18n/ru/no_pending_count.ftl"),
    ),
    (
        "no_pending_count",
        "pl",
        include_str!("../i18n/pl/no_pending_count.ftl"),
    ),
    (
        "disable_call_idle",
        "en",
        include_str!("../i18n/en/disable_call_idle.ftl"),
    ),
    (
        "disable_call_idle",
        "ru",
        include_str!("../i18n/ru/disable_call_idle.ftl"),
    ),
    (
        "disable_call_idle",
        "pl",
        include_str!("../i18n/pl/disable_call_idle.ftl"),
    ),
    (
        "more_quick_reactions",
        "en",
        include_str!("../i18n/en/more_quick_reactions.ftl"),
    ),
    (
        "more_quick_reactions",
        "ru",
        include_str!("../i18n/ru/more_quick_reactions.ftl"),
    ),
    (
        "more_quick_reactions",
        "pl",
        include_str!("../i18n/pl/more_quick_reactions.ftl"),
    ),
    (
        "client_theme",
        "en",
        include_str!("../i18n/en/client_theme.ftl"),
    ),
    (
        "client_theme",
        "ru",
        include_str!("../i18n/ru/client_theme.ftl"),
    ),
    (
        "client_theme",
        "pl",
        include_str!("../i18n/pl/client_theme.ftl"),
    ),
    ("no_mosaic", "en", include_str!("../i18n/en/no_mosaic.ftl")),
    ("no_mosaic", "ru", include_str!("../i18n/ru/no_mosaic.ftl")),
    ("no_mosaic", "pl", include_str!("../i18n/pl/no_mosaic.ftl")),
    (
        "hide_composer_buttons",
        "en",
        include_str!("../i18n/en/hide_composer_buttons.ftl"),
    ),
    (
        "hide_composer_buttons",
        "ru",
        include_str!("../i18n/ru/hide_composer_buttons.ftl"),
    ),
    (
        "hide_composer_buttons",
        "pl",
        include_str!("../i18n/pl/hide_composer_buttons.ftl"),
    ),
    (
        "hide_nitro_clutter",
        "en",
        include_str!("../i18n/en/hide_nitro_clutter.ftl"),
    ),
    (
        "hide_nitro_clutter",
        "ru",
        include_str!("../i18n/ru/hide_nitro_clutter.ftl"),
    ),
    (
        "hide_nitro_clutter",
        "pl",
        include_str!("../i18n/pl/hide_nitro_clutter.ftl"),
    ),
    (
        "character_counter",
        "en",
        include_str!("../i18n/en/character_counter.ftl"),
    ),
    (
        "character_counter",
        "ru",
        include_str!("../i18n/ru/character_counter.ftl"),
    ),
    (
        "character_counter",
        "pl",
        include_str!("../i18n/pl/character_counter.ftl"),
    ),
    (
        "composer_select",
        "en",
        include_str!("../i18n/en/composer_select.ftl"),
    ),
    (
        "composer_select",
        "ru",
        include_str!("../i18n/ru/composer_select.ftl"),
    ),
    (
        "composer_select",
        "pl",
        include_str!("../i18n/pl/composer_select.ftl"),
    ),
];

/// Hand [`I18N`] to the host's plugin strings, which answer `Host::t`.
pub fn register_strings(strings: &phoecord_i18n::PluginStrings) {
    for (id, lang, ftl) in I18N {
        strings.set(id, lang, ftl);
    }
}

/// Every built-in plugin, in default run order.
/// The built-in plugins the loader may run as an observer (task 2.4.28), by id.
///
/// On a proxy launch the proxy owns the wire and runs the whole chain; the loader, inside the
/// client, only gets a read-only copy of each dispatch the client decodes, to fill the state its
/// on-screen parts read. That copy is already what the proxy's chain produced, so a plugin may
/// run in it only if all it does with a dispatch is record state for the loader's UI: no wire
/// rewrite, nothing sent, nothing written, no network. Each one below was read for that:
///
/// - `character_counter`: the account's Nitro tier (the composer's limit).
/// - `call_timer`: when the user's own voice call began (the timer above the account panel).
/// - `typing_indicator`: who is typing (the typing line).
/// - `typing_tweaks`: the typing line's options, and the names model it shares.
/// - `no_typing_animation`: the plain typing line's words, and the names model when
///   `typing_tweaks` is off (P.40).
/// - `platform_indicators`: each user's status and platform (the dots on member rows).
/// - `radial_status`: each user's status, into the same model when `platform_indicators` is off
///   (the ring around avatars, P.85).
/// - `user_voice_show`: who is in which voice channel (the voice rows).
/// - `server_list_indicators`: the unread and mention counts of the server list.
/// - `force_owner_crown`: feeds the names model (its crown is drawn by the loader).
/// - `role_color_everywhere`: feeds the names model and keeps its settings (the role colours the
///   loader draws, P.57).
/// - `better_role_dot`: feeds the names model (the role colours of the dots under a profile's roles, P.58).
/// - `reply_timestamp`: when a replied-to message was sent (the reply row).
/// - `shiki_codeblocks`: the code blocks of each message (the highlight).
/// - `show_timeout_duration`: each member's timeout end (the timeout line).
/// - `user_messages_pronouns`: pronouns seen in messages (the line above a message).
/// - `show_me_your_name`: feeds the names model with the real nicknames. Behind the proxy the
///   client sees the lines the proxy's copy wrote, so the observer's copy (`builtin_observer`)
///   recovers the real nickname from each such line and rewrites nothing.
/// - `pin_dms`: the pinned direct messages, read once from `kv.json` on `READY` (the list order).
/// - `mutual_group_dms`: your group DMs and their members (the profile's mutual groups, P.2).
/// - `show_hidden_things`: members' timeouts and moderator view fields (the timeout mark in the
///   member list, the profile's moderator view, P.3).
///
/// - `better_activities`: each member's activities (the member list's activity icons and the
///   profile's activities, P.70); its application icon lookups need the network, which the
///   observer has not, so there they get the default icon.
///
/// Left out on purpose:
/// - `message_logger`: the proxy rewrites `MESSAGE_DELETE` into a marked `MESSAGE_UPDATE`, so a
///   second copy in the loader would read that update as an edit and corrupt its history.
/// - `spotify_controls`: the player card's track, from your sessions in `SESSIONS_REPLACE` (#544).
///   Its buttons call Spotify, which the observer cannot: on a proxy launch the loader sends the
///   click to the proxy's copy of the plugin (`ipc::modal_event`), so the observer's copy never
///   gets a `player_action` and never reaches the network.
///
/// Left out on purpose:
/// - Everything else whose loader UI acts through a click (the in-process transport only):
///   `quick_reply`, `message_click_actions`, `spoiler_mode`, `silent_message_toggle`,
///   `permissions_viewer`, `view_icons`, `show_connections`.
/// - `streamer_mode_on_stream`: it records nothing and acts through `Host::set_streamer_mode`,
///   which no host offers yet (P.73); it joins here once the loader's host flips the switch.
/// - Everything that needs the network (`translate`, `usrbg`, `decor`, ...) and every plugin that
///   rewrites, drops or sends.
pub const OBSERVER_PLUGINS: &[&str] = &[
    "call_timer",
    "character_counter",
    "typing_indicator",
    "typing_tweaks",
    "no_typing_animation",
    "radial_status",
    "platform_indicators",
    "user_voice_show",
    "server_list_indicators",
    "force_owner_crown",
    "role_color_everywhere",
    "irc_colors",
    "better_role_dot",
    "show_me_your_name",
    "reply_timestamp",
    "shiki_codeblocks",
    "show_timeout_duration",
    "user_messages_pronouns",
    "pin_dms",
    "mutual_group_dms",
    "show_hidden_things",
    "better_activities",
    "streamer_mode_on_stream",
    "spotify_controls",
    "mention_avatars",
];

/// Observer plugins that declare fetch hosts but reach them only on a click, which on a proxy
/// launch goes to the proxy's copy (and the observer's host has no network at all).
#[cfg(test)]
const OBSERVER_FETCH_ON_CLICK: &[&str] = &["spotify_controls"];

pub fn builtin() -> Vec<Box<dyn Plugin>> {
    build(false)
}

/// [`builtin`] for the loader's observer behind a proxy (task 2.4.28): the same plugins, but
/// ShowMeYourName undoes its own nicknames in what the client sees instead of writing them.
pub fn builtin_observer() -> Vec<Box<dyn Plugin>> {
    build(true)
}

fn build(observer: bool) -> Vec<Box<dyn Plugin>> {
    let silent = silent_message_toggle::SilentMessageToggle::with_armed(
        silent_message_toggle::shared_armed(),
    );
    let silent_command = silent.command();
    let spoiler_mode = spoiler_mode::SpoilerMode::with_armed(spoiler_mode::shared_armed());
    let spoiler_mode_command = spoiler_mode.command();
    let gif_names = gif_names::GifNames::new();
    let gif_names_command = gif_names.command();
    // Stage 1.2.16 / 1.2.18 data parts (off by default); the ones with a `/phoecord` command
    // share their state with it.
    let message_link_embeds = message_link_embeds::MessageLinkEmbeds::new();
    let message_link_embeds_command = message_link_embeds.command();
    let new_guild_settings = new_guild_settings::NewGuildSettings::new();
    let new_guild_settings_command = new_guild_settings.command();
    let pause_invites_forever = pause_invites_forever::PauseInvitesForever::new();
    let pause_invites_forever_command = pause_invites_forever.command();
    let read_all_notifications = read_all_notifications::ReadAllNotificationsButton::new();
    let read_all_notifications_command = read_all_notifications.command();
    let platform_indicators = platform_indicators::PlatformIndicators::with_model(
        platform_indicators::shared_presences(),
    );
    let platform_indicators_command = platform_indicators.command();
    let typing_indicator = typing_indicator::TypingIndicator::builtin();
    let typing_indicator_command = typing_indicator.command();
    let user_voice_show = user_voice_show::UserVoiceShow::builtin();
    let user_voice_show_command = user_voice_show.command();
    let keyword_notify = keyword_notify::KeywordNotify::new();
    let keyword_notify_command = keyword_notify.command();
    let member_count = member_count::MemberCount::builtin();
    let member_count_command = member_count.command();
    let better_sessions = better_sessions::BetterSessions::new();
    let better_sessions_command = better_sessions.command();
    let implicit_relationships = implicit_relationships::ImplicitRelationships::new();
    let implicit_relationships_command = implicit_relationships.command();
    let mutual_group_dms =
        mutual_group_dms::MutualGroupDms::with_model(mutual_group_dms::shared_groups());
    let mutual_group_dms_command = mutual_group_dms.command();
    let who_reacted = who_reacted::WhoReacted::new();
    let who_reacted_command = who_reacted.command();
    let message_latency = message_latency::MessageLatency::builtin();
    let message_latency_command = message_latency.command();
    let show_hidden_things =
        show_hidden_things::ShowHiddenThings::with_model(show_hidden_things::shared_hidden());
    let show_hidden_things_command = show_hidden_things.command();
    let experiments = experiments::Experiments::new();
    let experiments_command = experiments.command();
    // Shared so each plugin's history filter (`GET /channels/{id}/messages`) sees the other's,
    // combined in `history::refill` (follow-up of PR #295, ruling 2026-12-05).
    let block_keywords_state = std::sync::Arc::<std::sync::Mutex<block_keywords::State>>::default();
    let no_blocked_messages_state =
        std::sync::Arc::<std::sync::Mutex<no_blocked_messages::State>>::default();
    let block_keywords = block_keywords::BlockKeywords::with_store(
        block_keywords_state.clone(),
        no_blocked_messages_state.clone(),
    );
    let no_blocked_messages = no_blocked_messages::NoBlockedMessages::with_store(
        no_blocked_messages_state,
        block_keywords_state,
    );
    let fake_deafen = fake_deafen::FakeDeafen::new();
    let fake_deafen_command = fake_deafen.command();
    let follow_user = follow_user::FollowUser::new();
    let follow_user_commands = follow_user.commands();
    let anti_rickroll = anti_rickroll::AntiRickroll::new();
    let anti_rickroll_command = anti_rickroll.command();
    let voice_chat_utilities = voice_chat_utilities::VoiceChatUtilities::new();
    let voice_chat_utilities_command = voice_chat_utilities.command();
    let rmcord = rmcord::Rmcord::new();
    let rmcord_command = rmcord.command();
    let silent_delete = silent_delete::SilentDelete::new();
    let silent_delete_commands = silent_delete.commands();
    let quest_master = quest_master::QuestMaster::new();
    let quest_master_command = quest_master.command();
    // Stage 1.2.12 commands (off by default).
    let petpet = petpet::Petpet::new();
    let petpet_command = petpet.command();
    let custom_commands = custom_commands::CustomCommands::new();
    let custom_commands_commands = custom_commands.commands();
    let spotify_share_commands = spotify_share_commands::SpotifyShareCommands::new();
    let spotify_share_commands_commands = spotify_share_commands.commands();
    let server_info = server_info::ServerInfo::new();
    let server_info_command = server_info.command();
    let view_raw = view_raw::ViewRaw::new();
    let view_raw_command = view_raw.command();
    let unsuppress_embeds = unsuppress_embeds::UnsuppressEmbeds::new();
    let unsuppress_embeds_command = unsuppress_embeds.command();
    let friend_invites = friend_invites::FriendInvites::new();
    let friend_invites_commands = friend_invites.commands();
    // Stage 1.2.13 presence plugins (off by default).
    let music_rich_presence = music_rich_presence::MusicRichPresence::new();
    let custom_rpc = custom_rpc::CustomRpc::new();
    // Stage 1.2.17 plugins (off by default).
    let voice_messages = voice_messages::VoiceMessages::new();
    let voice_messages_command = voice_messages.command();
    let review_db = review_db::ReviewDb::new();
    let review_db_command = review_db.command();
    let translate = translate::Translate::with_model(translate::shared_translations());
    let translate_commands = translate.commands();
    let plugins: Vec<Box<dyn Plugin>> = vec![
        Box::new(no_track::NoTrack::new()),
        Box::new(dearrow::Dearrow::new()),
        Box::new(fix_images_quality::FixImagesQuality::new()),
        Box::new(gif_provider_switcher::GifProviderSwitcher::new()),
        Box::new(greet_sticker_picker::GreetStickerPicker::new()),
        Box::new(silent_typing::SilentTyping::with_on(
            silent_typing::shared_on(),
        )),
        Box::new(clear_urls::ClearUrls::new()),
        Box::new(fix_embeds::FixEmbeds::new()),
        Box::new(unindent::Unindent::new()),
        Box::new(relationship_notifier::RelationshipNotifier::new()),
        Box::new(gif_paste::GifPaste::new()),
        Box::new(ctrl_enter_send::CtrlEnterSend::new()),
        Box::new(composer_select::ComposerSelect::new()),
        Box::new(fake_nitro::FakeNitro::with_view(
            fake_nitro_view::shared_view(),
        )),
        Box::new(message_logger::MessageLogger::with_marks(
            message_logger::shared_marks(),
        )),
        Box::new(i_love_spam::ILoveSpam::new()),
        Box::new(no_blocked_messages),
        Box::new(block_keywords),
        Box::new(fake_profile_themes::FakeProfileThemes::new()),
        // After fake_profile_themes: with both on, it removes the fake colours of everyone else too.
        Box::new(no_profile_themes::NoProfileThemes::new()),
        // Before no_reply_mention, which then sees QuickReply's reply and may still decide.
        Box::new(quick_reply::QuickReply::new()),
        Box::new(no_reply_mention::NoReplyMention::new()),
        Box::new(text_replace::TextReplace::new()),
        Box::new(send_timestamps::SendTimestamps::new()),
        Box::new(anonymise_file_names::AnonymiseFileNames::new()),
        // After AnonymiseFileNames, so the SPOILER_ prefix stays on the new name.
        Box::new(spoiler_mode),
        Box::new(gif_names),
        Box::new(server_list_indicators::ServerListIndicators::new()),
        Box::new(silent),
        Box::new(valid_user::ValidUser::new()),
        Box::new(valid_reply::ValidReply::new()),
        Box::new(message_link_embeds),
        Box::new(new_guild_settings),
        Box::new(override_forum_defaults::OverrideForumDefaults::new()),
        Box::new(pause_invites_forever),
        Box::new(read_all_notifications),
        Box::new(platform_indicators),
        Box::new(view_icons::ViewIcons::with_model(view_icons::shared_icons())),
        // Task 2.4.14 context-menu plugins (off by default).
        Box::new(copy_user_urls::CopyUserUrls::new()),
        Box::new(reverse_image_search::ReverseImageSearch::new()),
        Box::new(image_zoom::ImageZoom::new()),
        Box::new(picture_in_picture::PictureInPicture::new()),
        Box::new(better_role_context::BetterRoleContext::new()),
        Box::new(image_filename::ImageFilename::new()),
        Box::new(hide_media::HideMedia::new()),
        Box::new(reveal_all_spoilers::RevealAllSpoilers::new()),
        Box::new(copy_emoji_markdown::CopyEmojiMarkdown::new()),
        Box::new(copy_file_contents::CopyFileContents::new()),
        Box::new(quick_mention::QuickMention::new()),
        Box::new(radial_status::RadialStatus::new()),
        Box::new(add_attachments::AddAttachments::new()),
        Box::new(one_ping_per_dm::OnePingPerDm::new()),
        Box::new(sort_friend_requests::SortFriendRequests::new()),
        Box::new(preview_message::PreviewMessage::new()),
        Box::new(better_search::BetterSearch::new()),
        Box::new(jump_to_top::JumpToTop::new()),
        Box::new(permission_free_will::PermissionFreeWill::new()),
        Box::new(full_search_context::FullSearchContext::new()),
        Box::new(better_gif_alt_text::BetterGifAltText::new()),
        Box::new(better_gif_picker::BetterGifPicker::new()),
        Box::new(replace_google_search::ReplaceGoogleSearch::new()),
        Box::new(direct_file_download::DirectFileDownload::new()),
        Box::new(always_animate::AlwaysAnimate::new()),
        Box::new(permissions_viewer::PermissionsViewer::with_model(
            permissions_viewer::shared_permissions(),
        )),
        Box::new(typing_indicator),
        Box::new(user_voice_show),
        Box::new(member_count),
        Box::new(keyword_notify),
        Box::new(better_sessions),
        Box::new(implicit_relationships),
        Box::new(mutual_group_dms),
        Box::new(who_reacted),
        Box::new(message_latency),
        Box::new(show_hidden_things),
        Box::new(experiments),
        Box::new(expression_manager::ExpressionManager::new()),
        Box::new(typing_tweaks::TypingTweaks::new()),
        Box::new(no_typing_animation::NoTypingAnimation::new()),
        Box::new(fake_deafen),
        Box::new(follow_user),
        Box::new(anti_rickroll),
        Box::new(global_badges::GlobalBadges::new()),
        // Task 3.2.7: community pictures through the picture URL hook (2.3.8).
        Box::new(usrbg::Usrbg::new()),
        Box::new(decor::Decor::new()),
        Box::new(voice_chat_utilities),
        Box::new(rmcord),
        Box::new(silent_delete),
        Box::new(hide_composer_buttons::HideComposerButtons::new()),
        Box::new(hide_nitro_clutter::HideNitroClutter::new()),
        Box::new(client_theme::ClientTheme::new()),
        Box::new(fix_codeblock_gap::FixCodeblockGap::new()),
        Box::new(image_link::ImageLink::new()),
        Box::new(no_mosaic::NoMosaic::new()),
        Box::new(plain_folder_icon::PlainFolderIcon::new()),
        Box::new(no_system_badge::NoSystemBadge::new()),
        Box::new(mention_avatars::MentionAvatars::new()),
        Box::new(no_accidental_calls::NoAccidentalCalls::new()),
        Box::new(send_and_forget::SendAndForget::new()),
        Box::new(no_onboarding_delay::NoOnboardingDelay::new()),
        Box::new(color_sighted::ColorSighted::new()),
        Box::new(dont_round_my_timestamps::DontRoundMyTimestamps::new()),
        Box::new(better_activities::BetterActivities::new()),
        Box::new(oneko::Oneko::new()),
        Box::new(always_expand_roles::AlwaysExpandRoles::new()),
        Box::new(better_role_dot::BetterRoleDot::new()),
        Box::new(no_f1::NoF1::new()),
        Box::new(disable_call_idle::DisableCallIdle::new()),
        Box::new(streamer_mode_on_stream::StreamerModeOnStream::new()),
        Box::new(no_animations::NoAnimations::new()),
        Box::new(better_settings::BetterSettings::new()),
        Box::new(voice_chat_double_click::VoiceChatDoubleClick::new()),
        Box::new(fix_spotify_embeds::FixSpotifyEmbeds::new()),
        Box::new(better_youtube_embeds::BetterYouTubeEmbeds::new()),
        Box::new(unlocked_avatar_zoom::UnlockedAvatarZoom::new()),
        Box::new(no_pending_count::NoPendingCount::new()),
        Box::new(more_quick_reactions::MoreQuickReactions::new()),
        Box::new(spotify_tweaks::SpotifyTweaks::new()),
        Box::new(quest_master),
        Box::new(voice_messages),
        Box::new(volume_booster::VolumeBooster::new()),
        Box::new(voice_download::VoiceDownload::new()),
        // Task 2.4.13: what a message's row shows (the loader's row hook reads the notes).
        Box::new(message_click_actions::MessageClickActions::new()),
        Box::new(reply_timestamp::ReplyTimestamp::with_store(
            reply_timestamp::shared_replies(),
        )),
        Box::new(shiki_codeblocks::ShikiCodeblocks::with_store(
            shiki_codeblocks::shared_code(),
        )),
        Box::new(show_connections::ShowConnections::with_model(
            show_connections::shared_options(),
        )),
        Box::new(show_timeout_duration::ShowTimeoutDuration::with_store(
            show_timeout_duration::shared_timeouts(),
        )),
        Box::new(user_messages_pronouns::UserMessagesPronouns::with_store(
            user_messages_pronouns::shared_pronouns(),
        )),
        // 2.3.19: the list plugins; the loader's list hooks read the pins.
        Box::new(pin_dms::PinDms::with_model(pin_dms::shared_pins())),
        Box::new(favorite_emoji_first::FavoriteEmojiFirst::new()),
        // 2.3.13: the name plugins share one model, which the loader's name surfaces read.
        Box::new(if observer {
            show_me_your_name::ShowMeYourName::observer()
        } else {
            show_me_your_name::ShowMeYourName::new()
        }),
        Box::new(force_owner_crown::ForceOwnerCrown::new()),
        Box::new(role_color_everywhere::RoleColorEverywhere::new()),
        Box::new(irc_colors::IrcColors::new()),
        Box::new(call_timer::CallTimer::with_call(call_timer::shared_call())),
        Box::new(character_counter::CharacterCounter::new()),
        Box::new(spotify_controls::SpotifyControls::with_player(
            spotify_controls::shared_player(),
        )),
        Box::new(bigger_stream_preview::BiggerStreamPreview::new()),
        Box::new(review_db),
        Box::new(translate),
        Box::new(friend_invites),
        Box::new(unsuppress_embeds),
        Box::new(custom_rpc),
        Box::new(music_rich_presence),
        // Their `/phoecord` commands answer with what the plugin computed in the chain
        // (`kept_answer`), so they must run there too.
        Box::new(petpet),
        Box::new(server_info),
        Box::new(view_raw),
        Box::new(spotify_share_commands),
        Box::new(custom_commands),
    ];
    // The settings tab's description of each plugin's settings (2.4.2, item e).
    // Archived plugins are left out: not listed, no menu entries, no hooks (`is_enabled`).
    let mut plugins: Vec<Box<dyn Plugin>> = plugins
        .into_iter()
        .filter(|p| phoecord_core::archived::reason(&p.manifest().id).is_none())
        .map(with_settings)
        .collect();
    // `/phoecord plugins` lists everything above and the commands plugin itself. Register more
    // `/phoecord` subcommands here with `Commands::with`.
    let commands = commands::Commands::empty();
    let mut infos: Vec<_> = plugins
        .iter()
        .map(|p| commands::PluginInfo::of(p.as_ref()))
        .collect();
    infos.push(commands::PluginInfo::of(&commands));
    let mut commands = commands::Commands::new(infos)
        .with(silent_command)
        .with(spoiler_mode_command)
        .with(gif_names_command)
        .with(message_link_embeds_command)
        .with(new_guild_settings_command)
        .with(pause_invites_forever_command)
        .with(read_all_notifications_command)
        .with(platform_indicators_command)
        .with(typing_indicator_command)
        .with(user_voice_show_command)
        .with(member_count_command)
        .with(keyword_notify_command)
        .with(better_sessions_command)
        .with(implicit_relationships_command)
        .with(mutual_group_dms_command)
        .with(who_reacted_command)
        .with(message_latency_command)
        .with(show_hidden_things_command)
        .with(experiments_command)
        .with(fake_deafen_command)
        .with(anti_rickroll_command)
        .with(voice_chat_utilities_command)
        .with(rmcord_command)
        .with(quest_master_command);
    for c in silent_delete_commands {
        commands = commands.with(c);
    }
    for c in follow_user_commands {
        commands = commands.with(c);
    }
    commands = commands.with(unsuppress_embeds_command);
    commands = commands.with(view_raw_command);
    commands = commands.with(server_info_command);
    for c in spotify_share_commands_commands {
        commands = commands.with(c);
    }
    for c in custom_commands_commands {
        commands = commands.with(c);
    }
    commands = commands.with(petpet_command);
    for c in friend_invites_commands {
        commands = commands.with(c);
    }
    for c in translate_commands {
        commands = commands.with(c);
    }
    commands = commands.with(review_db_command);
    commands = commands.with(voice_messages_command);
    plugins.push(Box::new(commands));
    plugins
}

/// `plugin` with [`settings::specs`] in its manifest; a plugin with none is returned as it is.
fn with_settings(plugin: Box<dyn Plugin>) -> Box<dyn Plugin> {
    let specs = settings::specs(&plugin.manifest().id);
    if specs.is_empty() {
        return plugin;
    }
    let mut manifest = plugin.manifest().clone();
    manifest.settings = specs;
    Box::new(WithSettings {
        inner: plugin,
        manifest,
    })
}

/// A built-in plugin whose manifest carries its settings specs; everything else is the plugin's.
struct WithSettings {
    inner: Box<dyn Plugin>,
    manifest: Manifest,
}

impl Plugin for WithSettings {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }
    fn wants(&self, event: &EventKind) -> bool {
        self.inner.wants(event)
    }
    fn wants_gateway(&self) -> bool {
        self.inner.wants_gateway()
    }
    fn on_event(&self, host: &mut dyn Host, event: Event<'_>) -> Verdict {
        self.inner.on_event(host, event)
    }
}

#[cfg(test)]
mod tests {
    /// Every built-in entry of a context menu names one of the client's icons (issue #497), so
    /// none shows the icon of the native entry its record is copied from. The names are icons of
    /// Phoenix 2.0.101321 (`icons/<Name>.svg`); the loader shows none for a name a build lacks.
    #[test]
    fn every_context_menu_entry_has_a_client_icon() {
        use phoecord_core::MenuKind;
        const CLIENT_ICONS: &[&str] = &[
            "AngleBrackets",
            "ArrowLargeUp",
            "CircleInformation",
            "Clock",
            "Copy",
            "Download",
            "Embed",
            "Eye",
            "EyeSlash",
            "HeadphonesSlash",
            "Image",
            "ImageSparkle",
            "ImageText",
            "Language",
            "Link",
            "MagnifyingGlass",
            "MagnifyingGlassPlus",
            "Pause",
            "Pin",
            "PinUprightSlash",
            "Reaction",
            "ScreenStream",
            "Shield",
            "ShieldLock",
            "Star",
            "Tag",
            "Trash",
            "UserArrowDiagonalBottomRight",
            "UserCircle",
            "UserSquare",
            "WindowLaunch",
            "WindowTop",
            "Wrench",
        ];
        let menus = [
            MenuKind::Message,
            MenuKind::User,
            MenuKind::Channel,
            MenuKind::Server,
        ];
        for p in super::builtin() {
            let m = p.manifest();
            for e in m.menu.iter().filter(|e| menus.contains(&e.menu)) {
                let icon = e.icon.as_deref();
                assert!(
                    icon.is_some_and(|i| CLIENT_ICONS.contains(&i)),
                    "{}/{}: icon {icon:?}",
                    m.id,
                    e.id
                );
            }
        }
    }

    /// The buttons that were text pills (the chat bar's and the server list's) are icons of the
    /// client now: each of these plugins names one that exists in Phoenix 2.0.101321.
    #[test]
    fn the_plugin_buttons_that_were_pills_name_a_client_icon() {
        use phoecord_core::MenuKind;
        const ICONS: &[(&str, MenuKind, &str)] = &[
            ("spoiler_mode", MenuKind::ChatBar, "EyeSlash"),
            ("preview_message", MenuKind::ChatBar, "Eye"),
            ("jump_to_top", MenuKind::ChatBar, "ArrowLargeUp"),
            ("sort_friend_requests", MenuKind::ServerList, "UserCircle"),
        ];
        let plugins = super::builtin();
        for (id, kind, icon) in ICONS {
            let p = plugins
                .iter()
                .find(|p| p.manifest().id == *id)
                .unwrap_or_else(|| panic!("{id}"));
            let entry = p
                .manifest()
                .menu
                .iter()
                .find(|e| e.menu == *kind)
                .unwrap_or_else(|| panic!("{id} has no {kind:?} entry"));
            assert_eq!(entry.icon.as_deref(), Some(*icon), "{id}");
        }
    }

    /// The observer's allowlist names real built-in plugins, leaves MessageLogger out (the proxy
    /// rewrites its delete), and holds nothing that reaches the network.
    #[test]
    fn the_observer_allowlist_is_sound() {
        let plugins = super::builtin();
        for id in super::OBSERVER_PLUGINS {
            if phoecord_core::archived::reason(id).is_some() {
                continue;
            }
            let p = plugins
                .iter()
                .find(|p| p.manifest().id == *id)
                .unwrap_or_else(|| panic!("{id} is not a built-in plugin"));
            assert!(
                p.manifest().fetch.is_empty() || super::OBSERVER_FETCH_ON_CLICK.contains(id),
                "{id} declares fetch hosts"
            );
        }
        let mut ids = super::OBSERVER_PLUGINS.to_vec();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), super::OBSERVER_PLUGINS.len(), "an id twice");
        let all: Vec<String> = super::builtin()
            .iter()
            .map(|p| p.manifest().id.clone())
            .collect();
        let obs: Vec<String> = super::builtin_observer()
            .iter()
            .map(|p| p.manifest().id.clone())
            .collect();
        assert_eq!(all, obs, "the observer's set is the same plugins");
        for out in ["message_logger", "translate"] {
            assert!(!super::OBSERVER_PLUGINS.contains(&out), "{out} is in it");
        }
    }

    /// A plugin that wants a gateway dispatch must say it wants the gateway: the proxy decodes
    /// the gateway only when an enabled plugin does, so otherwise it never sees the dispatch
    /// whenever it is the only such plugin on (PermissionsViewer on a fresh config had no
    /// servers at all).
    #[test]
    fn plugins_that_want_a_dispatch_want_the_gateway() {
        const DISPATCHES: &[&str] = &[
            "READY",
            "READY_SUPPLEMENTAL",
            "SESSIONS_REPLACE",
            "CALL_CREATE",
            "CALL_DELETE",
            "CHANNEL_CREATE",
            "CHANNEL_UPDATE",
            "CHANNEL_DELETE",
            "CHANNEL_RECIPIENT_ADD",
            "CHANNEL_RECIPIENT_REMOVE",
            "GUILD_CREATE",
            "GUILD_UPDATE",
            "GUILD_DELETE",
            "GUILD_EMOJIS_UPDATE",
            "GUILD_STICKERS_UPDATE",
            "GUILD_JOIN_REQUEST_UPDATE",
            "GUILD_MEMBER_ADD",
            "GUILD_MEMBER_UPDATE",
            "GUILD_MEMBER_REMOVE",
            "GUILD_MEMBER_LIST_UPDATE",
            "GUILD_MEMBERS_CHUNK",
            "GUILD_ROLE_CREATE",
            "GUILD_ROLE_UPDATE",
            "GUILD_ROLE_DELETE",
            "MESSAGE_CREATE",
            "MESSAGE_UPDATE",
            "MESSAGE_DELETE",
            "MESSAGE_DELETE_BULK",
            "MESSAGE_ACK",
            "MESSAGE_REACTION_ADD",
            "MESSAGE_REACTION_REMOVE",
            "MESSAGE_REACTION_REMOVE_ALL",
            "MESSAGE_REACTION_REMOVE_EMOJI",
            "PRESENCE_UPDATE",
            "PRESENCES_REPLACE",
            "RELATIONSHIP_ADD",
            "RELATIONSHIP_UPDATE",
            "RELATIONSHIP_REMOVE",
            "STREAM_CREATE",
            "STREAM_UPDATE",
            "STREAM_DELETE",
            "THREAD_CREATE",
            "THREAD_UPDATE",
            "THREAD_DELETE",
            "THREAD_LIST_SYNC",
            "THREAD_MEMBERS_UPDATE",
            "TYPING_START",
            "USER_UPDATE",
            "USER_GUILD_SETTINGS_UPDATE",
            "USER_SETTINGS_PROTO_UPDATE",
            "VOICE_STATE_UPDATE",
            "VOICE_STATE_UPDATE_BATCH",
        ];
        let mut deaf = Vec::new();
        for p in super::builtin() {
            if p.wants_gateway() {
                continue;
            }
            let wanted: Vec<&str> = DISPATCHES
                .iter()
                .copied()
                .filter(|&name| p.wants(&phoecord_core::EventKind::Dispatch { name }))
                .collect();
            if !wanted.is_empty() {
                deaf.push(format!("{} ({})", p.manifest().id, wanted.join(", ")));
            }
        }
        assert!(
            deaf.is_empty(),
            "want dispatches but not the gateway: {}",
            deaf.join("; ")
        );
    }

    #[test]
    fn ids_are_unique() {
        let mut ids: Vec<_> = super::builtin()
            .iter()
            .map(|p| p.manifest().id.clone())
            .collect();
        let n = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), n);
    }

    /// Every spec is well-formed, names a key its plugin's code reads, and has its label in both
    /// languages; every plugin `settings::specs` knows is a built-in one.
    #[test]
    fn settings_specs_are_sound() {
        let plugins = super::builtin();
        let ids: Vec<String> = plugins.iter().map(|p| p.manifest().id.clone()).collect();
        let mut seen = 0;
        for p in &plugins {
            let m = p.manifest();
            for spec in &m.settings {
                seen += 1;
                assert_eq!(spec.problem(), None, "{}: {spec:?}", m.id);
                for lang in ["en", "ru"] {
                    let ftl = super::I18N
                        .iter()
                        .find(|(id, l, _)| *id == m.id && *l == lang)
                        .map(|(_, _, t)| *t)
                        .unwrap_or_else(|| panic!("{} has no {lang} bundle", m.id));
                    assert!(
                        ftl.lines()
                            .any(|l| l.starts_with(&format!("{} =", spec.label))),
                        "{}: {lang} lacks {}",
                        m.id,
                        spec.label
                    );
                }
            }
            let keys: Vec<&str> = m.settings.iter().map(|s| s.key.as_str()).collect();
            let mut dedup = keys.clone();
            dedup.sort_unstable();
            dedup.dedup();
            assert_eq!(dedup.len(), keys.len(), "{}: a key twice", m.id);
        }
        assert!(seen > 100, "only {seen} settings");
        for id in &ids {
            let _ = super::settings::specs(id);
        }
        let archived = |id: &str| {
            phoecord_core::archived::ARCHIVED
                .iter()
                .any(|(a, _)| *a == id)
        };
        for known in super::settings::KNOWN.iter().filter(|k| !archived(k)) {
            assert!(
                ids.iter().any(|i| i == known),
                "{known} is not a built-in plugin"
            );
        }
    }

    /// A plugin whose `/phoecord` command is a `kept_answer` computes the answer in the chain;
    /// left out of `builtin()`, its command only ever says "did not run".
    #[test]
    fn plugins_behind_kept_answers_run_in_the_chain() {
        let ids: Vec<String> = super::builtin()
            .iter()
            .map(|p| p.manifest().id.clone())
            .collect();
        let src = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).unwrap();
        let mut checked = 0;
        for entry in src.flatten() {
            let path = entry.path();
            let text = if path.is_dir() {
                std::fs::read_to_string(path.join("mod.rs")).unwrap_or_default()
            } else {
                std::fs::read_to_string(&path).unwrap_or_default()
            };
            if !text.contains("kept_answer(")
                || path.ends_with("commands.rs")
                || path.ends_with("lib.rs")
            {
                continue;
            }
            let id = text
                .lines()
                .find_map(|l| l.trim().strip_prefix("const PLUGIN_ID: &str = \""))
                .and_then(|r| r.strip_suffix("\";"))
                .unwrap_or_else(|| panic!("{} has no PLUGIN_ID", path.display()));
            if phoecord_core::archived::ARCHIVED
                .iter()
                .any(|(a, _)| *a == id)
            {
                continue;
            }
            assert!(ids.iter().any(|i| i == id), "{id} is not in builtin()");
            checked += 1;
        }
        assert!(checked >= 5, "only {checked} plugins checked");
    }
}
