//! Settings sync (docs/SYNC.md): settings that follow you between devices through a
//! self-hosted server, end-to-end encrypted.
//!
//! This file says which settings sync. Every settings key is either synced or local;
//! `db::set_setting` refuses (in debug builds) one that is neither, and a test scans the
//! source for keys, so each new setting gets a deliberate choice.

pub mod accounts;
#[cfg(desktop)]
pub mod bridge;
pub mod client;
pub mod commands;
pub mod crypto;
pub mod engine;
pub mod hlc;
pub mod store;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Follows you to your other devices.
    Synced,
    /// Belongs to this device: screen-dependent layout, cache sizes, consent, sync cursors.
    Local,
}

const SYNCED: &[&str] = &[
    "hide_empty_splits",
    "week_starts_on",
    "undo_send_secs",
    "after_triage",
    "notify",
    "notify_folders",
    "notify_chat",
    "theme",
    "appearance",
];

/// One setting per entry (see `items.rs`).
const SYNCED_PREFIXES: &[&str] = &["split:", "snippet:", "signature:", "account:", "shared_mailbox:", "blocked_sender:", "blocked_in:", "image_sender:", "muted:", "theme:"];

const LOCAL: &[&str] = &[
    "cache_days",
    "body_cache_mb",
    "show_right_pane",
    "right_pane_width",
    "right_pane_tab",
    "layout",
    "list_width",
    "message_zoom",
    "close_to_tray",
    // Off where another calendar app already reminds you, which is about that device.
    "event_reminders",
    // How this system writes times (the page tells Rust).
    "hour12",
    // How often a phone checks in the background is that phone's business.
    "check_mail",
    "privacy_notice_seen",
    "changelog_seen",
    "crash_reports",
    "usage_data",
    "install_id",
    "update_channel",
    "update_automatic",
    "update_metered",
    "restarted_to_update",
    "fake_autostart",
    "fake_default_mail",
    // Whether agents may use PeetMail is about the PC they run on (agent/access.rs).
    "agent_access",
    "agent_changes",
    "agent_program",
    // What the window was last painted with: a copy, for the next start (themes.rs).
    "window_background",
    // Row ids are this database's own (migration 0022).
    "message_id_floor",
    "account_id_floor",
    "folder_id_floor",
    // How often this database's mail was fetched afresh (db::save_delta_link).
    "resyncs",
    // Changing the user's own OAuth app signs out the accounts that use it, so a change made
    // on one device mustn't arrive on another unannounced. Local until that's handled.
    "ms_client_id",
    "google_client_id",
    "google_client_secret",
    // Settings sync's own state (store.rs).
    "settings_sync_node",
    "settings_sync_server",
    "settings_sync_cursor",
    "settings_sync_caught_up",
    "settings_sync_secret",
];

/// Per-account bookkeeping. Account ids are this device's own, so these could never sync.
/// `db::delete_account` drops an account's.
pub const LOCAL_PREFIXES: &[&str] = &["gmail_history:", "gmail_snooze_label:", "gmail_all_folders:", "gmail_spam:", "gmail_labels:", "notified_through_id:", "snooze_folder:", "settings_sync_link:", "account_dismissed:", "agent_mail:", "agent_chat:", "agent_chat:teams:"];

/// Which settings this version syncs. A version that syncs more has to look again at what the
/// server sent before (store::cursor).
pub fn synced_kinds() -> String {
    [SYNCED, SYNCED_PREFIXES].concat().join(",")
}

pub fn scope(key: &str) -> Option<Scope> {
    if SYNCED.contains(&key) || SYNCED_PREFIXES.iter().any(|p| key.starts_with(p)) {
        Some(Scope::Synced)
    } else if LOCAL.contains(&key) || LOCAL_PREFIXES.iter().any(|p| key.starts_with(p)) {
        Some(Scope::Local)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_key_is_both_synced_and_local() {
        for k in SYNCED {
            assert!(!LOCAL.contains(k) && !LOCAL_PREFIXES.iter().any(|p| k.starts_with(p)), "{k} is in both lists");
        }
        for p in SYNCED_PREFIXES {
            assert!(!LOCAL_PREFIXES.iter().any(|l| l.starts_with(p) || p.starts_with(l)), "{p} overlaps a local prefix");
        }
    }

    #[test]
    fn classifies_entries_and_bookkeeping() {
        assert_eq!(scope("split:other"), Some(Scope::Synced));
        assert_eq!(scope("signature:priya@fabrikam.io"), Some(Scope::Synced));
        assert_eq!(scope("gmail_history:3"), Some(Scope::Local));
        assert_eq!(scope("list_width"), Some(Scope::Local));
        assert_eq!(scope("splits"), None, "the old single-list key is gone");
    }

    /// Settings keys found in the source: `KEY_*` constants, string literals passed to the
    /// settings functions, and `format!("prefix:{…}")` keys built for them, outside tests.
    /// Each must be classified above.
    #[test]
    fn every_settings_key_in_the_source_is_classified() {
        let constant = regex::Regex::new(r#"const KEY_[A-Z_]+: &str = "([^"]+)""#).unwrap();
        let literal = regex::Regex::new(r#"(?:get|set|delete)_setting\(\s*[&\w]+,\s*"([^"]+)""#).unwrap();
        let built = regex::Regex::new(r#"format!\("([a-z_]+:)\{"#).unwrap();
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let this = src.join("sync").join("mod.rs");
        let mut files = Vec::new();
        let mut dirs = vec![src];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") && path != this {
                    files.push(path);
                }
            }
        }
        let mut found = Vec::new();
        for path in files {
            let text = std::fs::read_to_string(&path).unwrap();
            // Test modules (at the end of each file) use made-up and retired keys on purpose;
            // set_setting's debug assertion still checks what they write.
            let lines: Vec<&str> = text.lines().take_while(|l| l.trim() != "#[cfg(test)]").collect();
            for (i, line) in lines.iter().enumerate() {
                for c in constant.captures_iter(line).chain(literal.captures_iter(line)) {
                    found.push((path.clone(), c[1].to_string(), false));
                }
                // A key builder: `let key = format!(...)` or the body of a `fn …_key(`.
                let keyish = line.contains("key") || i.checked_sub(1).is_some_and(|p| lines[p].contains("_key("));
                if keyish {
                    for c in built.captures_iter(line) {
                        found.push((path.clone(), c[1].to_string(), true));
                    }
                }
            }
        }
        assert!(found.iter().any(|(_, k, _)| k == "cache_days"), "the scan found nothing; did the source layout change?");
        assert!(found.iter().any(|(_, k, prefix)| *prefix && k == "gmail_history:"), "the scan missed the key builders");
        // `KEY_*` constants that aren't settings keys.
        const NOT_SETTINGS: &[&str] = &["token.key"]; // secure.rs: the Linux key file's name
        for (path, key, prefix) in found.into_iter().filter(|(_, k, _)| !NOT_SETTINGS.contains(&k.as_str())) {
            let ok = if prefix {
                SYNCED_PREFIXES.contains(&key.as_str()) || LOCAL_PREFIXES.contains(&key.as_str())
            } else {
                scope(&key).is_some()
            };
            assert!(ok, "setting {key:?} in {} isn't classified in sync/mod.rs", path.display());
        }
    }
}
