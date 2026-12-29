//! Custom Outlook folders: finding them, nested ones too, and deciding which need a sync.
//!
//! Graph lists folders one level at a time, so the tree is walked with one `$batch` request
//! per level. The listing carries each folder's counts, and a folder whose counts haven't
//! moved isn't synced (`db::store_custom_folders`), so a quiet mailbox with many folders costs
//! a request or two. Gmail's labels aren't folders; its accounts have none of these.

use std::collections::HashMap;

use reqwest::Method;
use serde_json::{json, Value};

use crate::db::{self, FolderChanges, ListedFolder, JUNK_ROLE};
use crate::error::{AppError, Result};
use crate::graph::{self, PREFER_IMMUTABLE};
use crate::state::AppState;

const FIELDS: &str = "$top=250&$select=id,displayName,childFolderCount,totalItemCount,unreadItemCount,isHidden";
/// Requests Graph takes in one `$batch`.
const BATCH_MAX: usize = 20;

/// Well-known folders that aren't synced as mail and aren't the user's own.
const SYSTEM_FOLDERS: &[&str] = &["drafts", "outbox", "conversationhistory", "syncissues", "scheduled"];

/// Folders whose subfolders aren't listed: a deleted folder is a subfolder of Deleted Items.
fn is_closed(role: &str) -> bool {
    matches!(role, "deleteditems" | JUNK_ROLE) || SYSTEM_FOLDERS.contains(&role)
}

/// Finds an account's custom folders and stores them. Returns what's to sync and what's gone.
pub async fn refresh(state: &AppState, account_id: i64) -> Result<FolderChanges> {
    let mut level = all_pages(state, account_id, format!("{}/me/mailFolders?{FIELDS}", graph::base())).await?;
    let mut roles = known_roles(state, account_id)?;
    // A folder not seen before may be one of Outlook's own, whatever it's called here.
    let known = state.db.with(|c| db::list_folders(c, account_id))?;
    let new = level.iter().filter_map(|f| f["id"].as_str()).any(|id| !known.iter().any(|k| k.remote_id == id));
    if new {
        note_system_folders(state, account_id).await?;
        roles = known_roles(state, account_id)?;
    }

    let mut found = Vec::new();
    // The path of the folders this level is in, by position in `level`.
    let mut paths = vec![String::new(); level.len()];
    while !level.is_empty() {
        let mut parents = Vec::new();
        for (f, parent_path) in level.iter().zip(&paths) {
            let Some(l) = listed(f, parent_path) else { continue };
            let role = roles.get(&l.remote_id).map(String::as_str);
            if role.is_some_and(is_closed) {
                continue;
            }
            if f["childFolderCount"].as_i64().unwrap_or(0) > 0 {
                let path = if parent_path.is_empty() { l.name.clone() } else { format!("{parent_path} / {}", l.name) };
                parents.push((l.remote_id.clone(), path));
            }
            if role.is_none() {
                found.push(l);
            }
        }
        (level, paths) = children(state, account_id, &parents).await?;
    }
    state.db.with(|c| db::store_custom_folders(c, account_id, &found))
}

/// A folder from Graph's listing, unless it's one to leave alone: hidden, a saved search, or
/// where snoozed mail waits.
fn listed(f: &Value, parent_path: &str) -> Option<ListedFolder> {
    let name = f["displayName"].as_str().unwrap_or_default();
    let is_search = f["@odata.type"].as_str().is_some_and(|t| t.ends_with("mailSearchFolder"));
    if f["isHidden"].as_bool() == Some(true) || is_search || name == crate::outbox::SNOOZE_FOLDER_NAME {
        return None;
    }
    Some(ListedFolder {
        remote_id: f["id"].as_str()?.into(),
        name: name.into(),
        parent_path: parent_path.into(),
        total: f["totalItemCount"].as_i64().unwrap_or(0),
        unread: f["unreadItemCount"].as_i64().unwrap_or(0),
    })
}

/// Well-known folders by server id.
fn known_roles(state: &AppState, account_id: i64) -> Result<HashMap<String, String>> {
    let folders = state.db.with(|c| db::list_folders(c, account_id))?;
    Ok(folders.into_iter().filter_map(|f| f.role.map(|r| (f.remote_id, r))).collect())
}

/// Learns which folders are Drafts, Outbox and so on. A mailbox may lack any of them.
async fn note_system_folders(state: &AppState, account_id: i64) -> Result<()> {
    let urls: Vec<String> = SYSTEM_FOLDERS.iter().map(|n| format!("/me/mailFolders/{n}?$select=id")).collect();
    let answers = batch(state, account_id, &urls).await?;
    state.db.with(|c| {
        for (role, (status, body)) in SYSTEM_FOLDERS.iter().zip(&answers) {
            match body["id"].as_str() {
                Some(id) if *status == 200 => db::note_system_folder(c, account_id, id, role)?,
                _ => {}
            }
        }
        Ok(())
    })
}

/// The folders inside `parents` (id, path), each with the path it's in.
async fn children(state: &AppState, account_id: i64, parents: &[(String, String)]) -> Result<(Vec<Value>, Vec<String>)> {
    let (mut folders, mut paths) = (Vec::new(), Vec::new());
    for chunk in parents.chunks(BATCH_MAX) {
        let urls: Vec<String> = chunk.iter().map(|(id, _)| format!("/me/mailFolders/{id}/childFolders?{FIELDS}")).collect();
        for ((_, path), (status, body)) in chunk.iter().zip(batch(state, account_id, &urls).await?) {
            match status {
                200 => {}
                // Deleted since its parent was listed.
                404 => continue,
                // An incomplete list would look like folders had been deleted.
                _ => return Err(AppError::Graph { status, message: "couldn't list folders".into() }),
            }
            let mut inside = body["value"].as_array().cloned().unwrap_or_default();
            if let Some(next) = body["@odata.nextLink"].as_str() {
                inside.extend(all_pages(state, account_id, next.to_string()).await?);
            }
            paths.extend(std::iter::repeat_n(path.clone(), inside.len()));
            folders.extend(inside);
        }
    }
    Ok((folders, paths))
}

async fn all_pages(state: &AppState, account_id: i64, first: String) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    let mut next = Some(first);
    while let Some(url) = next {
        let page = crate::mail::graph_call(state, account_id, Method::GET, &url, None, &[PREFER_IMMUTABLE]).await?;
        out.extend(page["value"].as_array().cloned().unwrap_or_default());
        next = page["@odata.nextLink"].as_str().map(String::from);
    }
    Ok(out)
}

/// Several GETs in one request: each one's status and body, in the order asked.
async fn batch(state: &AppState, account_id: i64, urls: &[String]) -> Result<Vec<(u16, Value)>> {
    let requests: Vec<Value> = urls
        .iter()
        .enumerate()
        .map(|(i, url)| json!({ "id": i.to_string(), "method": "GET", "url": url, "headers": { "Prefer": PREFER_IMMUTABLE } }))
        .collect();
    let body = json!({ "requests": requests });
    let res = crate::mail::graph_call(state, account_id, Method::POST, &format!("{}/$batch", graph::base()), Some(&body), &[]).await?;
    let answers = res["responses"].as_array().cloned().unwrap_or_default();
    // They come back in any order.
    Ok((0..urls.len())
        .map(|i| {
            let id = i.to_string();
            match answers.iter().find(|a| a["id"].as_str() == Some(&id)) {
                Some(a) => (a["status"].as_u64().unwrap_or(500) as u16, a["body"].clone()),
                None => (500, Value::Null),
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Db, MessageUpsert};
    use rusqlite::Connection;

    fn folder(id: &str, total: i64, unread: i64) -> ListedFolder {
        ListedFolder { remote_id: id.into(), name: id.to_uppercase(), parent_path: String::new(), total, unread }
    }

    fn due(ch: &FolderChanges) -> Vec<&str> {
        ch.due.iter().map(|(f, _, _)| f.remote_id.as_str()).collect()
    }

    /// Syncs what's due, as mail.rs does.
    fn sync(c: &Connection, ch: &FolderChanges) {
        for (f, total, unread) in &ch.due {
            db::set_delta_link(c, f.id, Some("link")).unwrap();
            db::set_seen_counts(c, f.id, *total, *unread).unwrap();
        }
    }

    #[test]
    fn leaves_out_hidden_folders_saved_searches_and_the_snooze_folder() {
        let f = |extra: Value| {
            let mut v = json!({ "id": "x", "displayName": "Clients", "isHidden": false, "totalItemCount": 3, "unreadItemCount": 1 });
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            listed(&v, "Inbox")
        };
        assert_eq!(f(json!({})), Some(ListedFolder { remote_id: "x".into(), name: "Clients".into(), parent_path: "Inbox".into(), total: 3, unread: 1 }));
        assert_eq!(f(json!({ "isHidden": true })), None);
        assert_eq!(f(json!({ "@odata.type": "#microsoft.graph.mailSearchFolder" })), None);
        assert_eq!(f(json!({ "displayName": "PeetMail Snoozed" })), None);
    }

    #[test]
    fn syncs_a_folder_only_when_its_counts_move_or_its_been_a_while() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            let first = db::store_custom_folders(c, a, &[folder("a", 5, 1), folder("empty", 0, 0)])?;
            assert!(first.changed);
            assert_eq!(due(&first), vec!["a"], "an empty folder has nothing to fetch");
            sync(c, &first);

            let quiet = db::store_custom_folders(c, a, &[folder("a", 5, 1), folder("empty", 0, 0)])?;
            assert!(due(&quiet).is_empty() && !quiet.changed && quiet.gone.is_empty());
            assert_eq!(due(&db::store_custom_folders(c, a, &[folder("a", 5, 0), folder("empty", 1, 1)])?), vec!["a", "empty"]);

            // A flag set in Outlook doesn't show in the counts.
            c.execute("UPDATE folders SET last_synced_at = '2020-01-01T00:00:00Z' WHERE remote_id = 'a'", [])?;
            assert_eq!(due(&db::store_custom_folders(c, a, &[folder("a", 5, 1), folder("empty", 0, 0)])?), vec!["a"]);

            // A wider mail window needs a fresh start.
            db::set_delta_link(c, first.due[0].0.id, None)?;
            assert_eq!(due(&db::store_custom_folders(c, a, &[folder("a", 5, 1), folder("empty", 0, 0)])?), vec!["a"]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn only_a_few_folders_a_time_are_synced_for_being_old() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            let all: Vec<ListedFolder> = (0..40).map(|i| folder(&format!("f{i:02}"), 1, 0)).collect();
            let first = db::store_custom_folders(c, a, &all)?;
            assert_eq!(first.due.len(), 40);
            sync(c, &first);
            c.execute("UPDATE folders SET last_synced_at = '2020-01-01T00:00:00Z'", [])?;
            assert_eq!(db::store_custom_folders(c, a, &all)?.due.len(), 10);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_moved_message_keeps_its_row_and_a_removed_one_goes() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            let inbox = db::insert_folder(c, a, "INBOX", "inbox", "Inbox")?.id;
            let ch = db::store_custom_folders(c, a, &[folder("a", 1, 1), folder("b", 1, 1)])?;
            let (fa, fb) = (ch.due[0].0.id, ch.due[1].0.id);
            let put = |c: &Connection, f: i64, id: &str| {
                db::upsert_message(c, a, f, &MessageUpsert { remote_id: id.into(), received_at: Some("2026-10-01T10:00:00Z".into()), ..Default::default() }).unwrap()
            };
            let ids = |c: &Connection| -> Vec<(String, i64)> {
                let mut s = c.prepare("SELECT remote_id, folder_id FROM messages ORDER BY id").unwrap();
                s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|r| r.unwrap()).collect()
            };
            for m in ["filed", "deleted", "back"] {
                put(c, inbox, m);
            }
            put(c, fb, "in-b");
            let row: i64 = c.query_row("SELECT id FROM messages WHERE remote_id = 'filed'", [], |r| r.get(0))?;

            // Filed in Outlook: the inbox says removed, then the folder has it.
            for m in ["filed", "deleted", "back"] {
                db::note_removed(c, inbox, m)?;
            }
            put(c, fa, "filed");
            put(c, inbox, "back");
            db::forget_removed(c, inbox, "back")?;
            // Folder b is gone from the server.
            assert_eq!(db::store_custom_folders(c, a, &[folder("a", 1, 1)])?.gone, vec![fb]);
            assert!(db::finish_removals(c, a, &[fb])?);
            assert_eq!(ids(c), vec![("filed".to_string(), fa), ("back".to_string(), inbox)]);
            assert_eq!(c.query_row("SELECT id FROM messages WHERE remote_id = 'filed'", [], |r| r.get::<_, i64>(0))?, row);
            assert!(!db::finish_removals(c, a, &[inbox])?, "a well-known folder is never dropped");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_folder_picked_as_the_archive_becomes_it_with_its_mail() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            let custom = db::store_custom_folders(c, a, &[folder("arc", 1, 0)])?.due[0].0.id;
            db::upsert_message(c, a, custom, &MessageUpsert { remote_id: "m".into(), received_at: Some("2026-10-01T10:00:00Z".into()), ..Default::default() })?;
            let placeholder = db::ensure_local_folder(c, a, "archive", "Archive")?;
            let archive = db::resolve_placeholder(c, placeholder.id, "arc", "Archive")?;
            assert_eq!(archive.id, placeholder.id);
            assert!(db::custom_folders(c, a)?.is_empty());
            assert_eq!(c.query_row("SELECT folder_id FROM messages", [], |r| r.get::<_, i64>(0))?, placeholder.id);
            Ok(())
        })
        .unwrap();
    }
}
