//! Drafts: what's in the composer, saved as it's typed. Closing the composer keeps the
//! message here (the Drafts view reopens it), and so does a crash; sending or discarding
//! removes it. Each draft is kept in step with the account's own drafts (draft_sync.rs):
//! local edits are pushed, the server's are pulled, and the last save wins.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::draft_files::{self, DraftFile};
use crate::error::Result;
use crate::outbox::DraftKind;

/// The composer's state, as the composer holds it (addresses as typed).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct DraftDoc {
    pub kind: DraftKind,
    pub reference_message_id: Option<i64>,
    pub conversation_id: Option<String>,
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: String,
    pub html: String,
    pub attachments: Vec<DraftFile>,
    pub dropped_attachments: Vec<String>,
    /// Remind me then if nobody has replied (UTC RFC 3339).
    pub remind_at: Option<String>,
    /// Started in Outlook or Gmail: sent through the server's copy, which keeps its
    /// threading (PeetMail doesn't know which message it answers).
    pub imported: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SavedDraft {
    pub id: i64,
    pub account_id: i64,
    /// When it was last saved (UTC).
    pub updated_at: String,
    /// Higher the later it was saved.
    #[serde(skip)]
    pub seq: i64,
    pub draft: DraftDoc,
}

/// What's known about the server's copy, needed to push the draft back without changing the rest.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RemoteMeta {
    /// Threading of a Gmail draft started elsewhere.
    pub thread_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Option<String>,
    /// Outlook's attachments. None: from before they were noted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<ServerFiles>,
}

/// The attachments of Outlook's draft that are this draft's (they came in with it, or went up
/// from here), and the others seen there, by their ids there. Only its own are ever taken out:
/// anything else was put there by Outlook, and PeetMail may not be able to show it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ServerFiles {
    pub ids: Vec<String>,
    /// Outlook's own, as last seen. One that isn't here either was added since.
    pub others: Vec<String>,
    /// One on its way up. Its answer can get lost, and then its id isn't known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sending: Option<Sending>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Sending {
    pub name: String,
    /// What was there before it.
    pub before: Vec<String>,
    /// A digest of its bytes: someone can add another of that name in Outlook just then.
    pub digest: String,
}

impl ServerFiles {
    pub fn has(&self, id: &str) -> bool {
        self.ids.iter().any(|i| i == id)
    }

    /// The digest of the one whose upload lost its answer, if the attachment `id` can be it.
    pub fn maybe_sent(&self, id: &str, name: &str) -> Option<&str> {
        let s = self.sending.as_ref()?;
        (s.name == name && !self.has(id) && !s.before.iter().any(|b| b == id)).then_some(s.digest.as_str())
    }
}

/// A draft with its sync state.
#[derive(Debug, Clone, PartialEq)]
pub struct DraftRow {
    pub id: i64,
    pub account_id: i64,
    pub seq: i64,
    pub remote_id: Option<String>,
    pub remote_version: Option<String>,
    pub dirty: bool,
    pub hidden: bool,
    pub meta: RemoteMeta,
    pub doc: DraftDoc,
}

impl DraftRow {
    /// Something is attached to it in Outlook that would go along, and that PeetMail can't show.
    /// A reply or a forward from here is made anew as it goes, from the original.
    pub fn has_more_there(&self) -> bool {
        (self.doc.imported || self.doc.kind == DraftKind::New) && self.meta.files.as_ref().is_some_and(|f| !f.others.is_empty())
    }
}

const NEXT_SEQ: &str = "(SELECT COALESCE(MAX(seq), 0) + 1 FROM drafts)";

/// A saved draft, and the server copy it left behind if it moved to another account.
#[derive(Debug, PartialEq)]
pub struct Saved {
    pub id: i64,
    /// (account, server id) of a copy in the account it used to be in: delete it there.
    pub moved_from: Option<(i64, String)>,
}

/// Saves a local edit: updates `id` if it's still there, else adds a new draft. Marks it
/// as changed here, so the next push sends it. A draft moved to another account (From
/// changed) gets a new server copy there; the old one is returned to delete.
///
/// One started elsewhere stays that, and in its conversation: a send that was taken back
/// comes from a composer that doesn't know.
pub fn save(conn: &Connection, id: Option<i64>, account_id: i64, doc: &DraftDoc) -> Result<Saved> {
    let mut data = serde_json::to_string(doc)?;
    if let Some(id) = id {
        let before: Option<(i64, Option<String>, String)> = conn
            .query_row("SELECT account_id, remote_id, data FROM drafts WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        if let Some((old_account, old_remote, old_data)) = before {
            let moved = old_account != account_id;
            let old: DraftDoc = serde_json::from_str(&old_data).unwrap_or_default();
            if old.imported && !moved {
                let conversation_id = doc.conversation_id.clone().or(old.conversation_id);
                data = serde_json::to_string(&DraftDoc { imported: true, conversation_id, ..doc.clone() })?;
            }
            // NEXT_SEQ is a constant subquery; the values are all bound.
            conn.execute(
                &format!(
                    "UPDATE drafts SET account_id = ?2, data = ?3, dirty = 1, hidden = 0, seq = {NEXT_SEQ},
                       remote_id = CASE WHEN ?4 THEN NULL ELSE remote_id END,
                       remote_version = CASE WHEN ?4 THEN NULL ELSE remote_version END,
                       remote_meta = CASE WHEN ?4 THEN NULL ELSE remote_meta END,
                       updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?1"
                ),
                params![id, account_id, data, moved],
            )?;
            let moved_from = old_remote.filter(|_| moved).map(|r| (old_account, r));
            return Ok(Saved { id, moved_from });
        }
    }
    let id = conn.query_row(
        &format!("INSERT INTO drafts (account_id, data, seq, dirty) VALUES (?1, ?2, {NEXT_SEQ}, 1) RETURNING id"),
        params![account_id, data],
        |r| r.get(0),
    )?;
    Ok(Saved { id, moved_from: None })
}

/// What happened to a draft's attachments elsewhere since the composer last knew them (`had`):
/// the files a pull brought in that it doesn't show (`mine`: what it does), and the ones it shows
/// that a pull took out. A composer that hasn't heard of it yet mustn't undo it. (Pictures go
/// with the text.)
pub fn files_since(conn: &Connection, id: i64, account_id: i64, had: &[i64], mine: &[DraftFile]) -> Result<(Vec<DraftFile>, Vec<DraftFile>)> {
    let Some(row) = get(conn, id)?.filter(|r| r.account_id == account_id) else { return Ok(Default::default()) };
    let has = |list: &[DraftFile], id: i64| list.iter().any(|f| f.id == id);
    let mut came = row.doc.attachments;
    let mut went = mine.to_vec();
    went.retain(|f| f.content_id.is_none() && had.contains(&f.id) && !has(&came, f.id));
    came.retain(|f| f.content_id.is_none() && !had.contains(&f.id) && !has(mine, f.id));
    Ok((came, went))
}

/// For a draft with nothing left in its composer, which `had` these files: if one was attached
/// elsewhere since, the draft is left with that. Returns its account then.
pub fn keep_for_files(conn: &Connection, id: i64, had: &[i64]) -> Result<Option<i64>> {
    let Some(row) = get(conn, id)? else { return Ok(None) };
    let (came, _) = files_since(conn, id, row.account_id, had, &[])?;
    if came.is_empty() {
        return Ok(None);
    }
    save(conn, Some(id), row.account_id, &DraftDoc { attachments: came, ..row.doc })?;
    Ok(Some(row.account_id))
}

/// Removes a draft deleted on the server, unless it was changed here (or is being sent)
/// since the caller looked: then the local copy is the later save. Returns whether it went.
/// Its files stay until the next start (`purge_orphans`): it can be open in the composer.
pub fn delete_if_unchanged(conn: &Connection, id: i64) -> Result<bool> {
    Ok(conn.execute("DELETE FROM drafts WHERE id = ?1 AND dirty = 0 AND hidden = 0", [id])? > 0)
}

fn row_from(r: &rusqlite::Row) -> rusqlite::Result<(DraftRow, String)> {
    let meta: Option<String> = r.get(7)?;
    Ok((
        DraftRow {
            id: r.get(0)?,
            account_id: r.get(1)?,
            seq: r.get(2)?,
            remote_id: r.get(3)?,
            remote_version: r.get(4)?,
            dirty: r.get(5)?,
            hidden: r.get(6)?,
            meta: meta.and_then(|m| serde_json::from_str(&m).ok()).unwrap_or_default(),
            doc: DraftDoc::default(),
        },
        r.get(8)?,
    ))
}

const ROW_COLS: &str = "id, account_id, seq, remote_id, remote_version, dirty, hidden, remote_meta, data";

fn parse((mut row, data): (DraftRow, String)) -> Option<DraftRow> {
    match serde_json::from_str(&data) {
        Ok(doc) => {
            row.doc = doc;
            Some(row)
        }
        Err(e) => {
            log::warn!("draft {} can't be read: {e}", row.id);
            None
        }
    }
}

pub fn get(conn: &Connection, id: i64) -> Result<Option<DraftRow>> {
    let row = conn.query_row(&format!("SELECT {ROW_COLS} FROM drafts WHERE id = ?1"), [id], row_from).optional()?;
    Ok(row.and_then(parse))
}

/// Every draft of an account that has a server copy.
pub fn with_remote(conn: &Connection, account_id: i64) -> Result<Vec<DraftRow>> {
    let mut stmt = conn.prepare(&format!("SELECT {ROW_COLS} FROM drafts WHERE account_id = ?1 AND remote_id IS NOT NULL"))?;
    let rows = stmt.query_map([account_id], row_from)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?.into_iter().filter_map(parse).collect())
}

/// Drafts to list, most recently edited first (not ones being sent).
pub fn list(conn: &Connection) -> Result<Vec<SavedDraft>> {
    let mut stmt = conn.prepare("SELECT id, account_id, updated_at, data, seq FROM drafts WHERE hidden = 0 ORDER BY seq DESC")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, i64>(4)?)))?;
    let mut out = Vec::new();
    for row in rows {
        let (id, account_id, updated_at, data, seq) = row?;
        match serde_json::from_str(&data) {
            Ok(draft) => out.push(SavedDraft { id, account_id, updated_at, seq, draft }),
            Err(e) => log::warn!("draft {id} can't be read: {e}"),
        }
    }
    Ok(out)
}

/// Removes a draft, and its files if nothing else has them: the composer can have saved it again
/// as another one. `keep_files`: its attachments now belong to something else (a send).
/// Returns its account and server id, if it had a server copy (to delete there too).
pub fn delete(conn: &Connection, id: i64, keep_files: bool) -> Result<Option<(i64, String)>> {
    let row: Option<(i64, Option<String>, String)> = conn
        .query_row("DELETE FROM drafts WHERE id = ?1 RETURNING account_id, remote_id, data", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?;
    let Some((account_id, remote_id, data)) = row else { return Ok(None) };
    if !keep_files {
        let doc: DraftDoc = serde_json::from_str(&data).unwrap_or_default();
        draft_files::purge_these(conn, &doc.attachments.iter().map(|f| f.id).collect::<Vec<_>>())?;
    }
    Ok(remote_id.map(|r| (account_id, r)))
}

/// Brings back a draft that was discarded, under the number it had (those are never used again).
/// `seq`: what it was then, so that it's later now whatever else has gone. `remote`: its copy on
/// the server, if that's still there: id and version.
#[cfg(desktop)]
pub fn put_back(conn: &Connection, id: i64, account_id: i64, seq: i64, doc: &DraftDoc, remote: Option<(&str, Option<&str>)>, meta: &RemoteMeta) -> Result<()> {
    conn.execute(
        &format!("INSERT INTO drafts (id, account_id, data, seq, remote_id, remote_version, remote_meta, dirty) VALUES (?1, ?2, ?3, MAX({NEXT_SEQ}, ?7 + 1), ?4, ?5, ?6, 1)"),
        params![id, account_id, serde_json::to_string(doc)?, remote.map(|r| r.0), remote.and_then(|r| r.1), serde_json::to_string(meta)?, seq],
    )?;
    Ok(())
}

/// A push of `row` landed: the server's copy is `remote_id` at `version` (None: it has
/// something that hasn't come in, so the next pull looks). Still changed here if it was edited
/// again while the push was on its way (`seq` moved on). False if the draft is gone, or has
/// moved to another account: then the copy isn't its own.
pub fn mark_pushed(conn: &Connection, row: &DraftRow, remote_id: &str, version: Option<&str>) -> Result<bool> {
    let marked = conn.execute(
        "UPDATE drafts SET remote_id = ?4, remote_version = ?5, dirty = CASE WHEN seq = ?3 THEN 0 ELSE dirty END WHERE id = ?1 AND account_id = ?2",
        params![row.id, row.account_id, row.seq, remote_id, version],
    )?;
    Ok(marked > 0)
}

/// What a draft from before its attachments were noted has for a version (migration 31): the one
/// it had, marked so it's brought in again.
pub fn unnoted(version: &str) -> String {
    format!("?{version}")
}

/// Notes the server's copy while a push is still filling it. (Not once the draft has moved to
/// another account.)
pub fn note_remote(conn: &Connection, id: i64, account_id: i64, remote_id: &str, meta: &RemoteMeta) -> Result<()> {
    conn.execute(
        "UPDATE drafts SET remote_id = ?3, remote_meta = ?4 WHERE id = ?1 AND account_id = ?2",
        params![id, account_id, remote_id, serde_json::to_string(meta)?],
    )?;
    Ok(())
}

/// Makes a draft one of its own, no longer the server's `remote_id` (if it was): that one
/// comes in as another draft.
pub fn detach(conn: &Connection, id: i64, remote_id: &str) -> Result<()> {
    conn.execute(
        "UPDATE drafts SET remote_id = NULL, remote_version = NULL, remote_meta = NULL, dirty = 1 WHERE id = ?1 AND remote_id = ?2",
        params![id, remote_id],
    )?;
    Ok(())
}

/// A pulled draft has something the server's copy doesn't: it goes up.
pub fn set_dirty(conn: &Connection, id: i64) -> Result<()> {
    conn.execute("UPDATE drafts SET dirty = 1 WHERE id = ?1", [id])?;
    Ok(())
}

/// Drafts changed here that haven't reached the server, as (account, id): left by a push
/// that failed for good, or saved before drafts synced. Pushed again at startup.
pub fn unpushed(conn: &Connection) -> Result<Vec<(i64, i64)>> {
    let mut stmt = conn.prepare("SELECT account_id, id FROM drafts WHERE dirty = 1 AND hidden = 0")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Out of the list while it's being sent, or back in it.
pub fn set_hidden(conn: &Connection, id: i64, hidden: bool) -> Result<()> {
    conn.execute("UPDATE drafts SET hidden = ?2 WHERE id = ?1", params![id, hidden])?;
    Ok(())
}

/// The server's version of a draft, pulled: replaces what's here, or adds it if it's new.
/// Checked again here, in the same write: a draft changed here (or being sent) since the
/// pull looked keeps its local version (the later save), and None is returned. Files the new
/// version no longer has stay until the next start, as in `delete_if_unchanged`. `was`: the draft
/// it was when the pull looked. Without that one it was discarded or sent since, and isn't new.
pub fn apply_remote(conn: &Connection, account_id: i64, was: Option<i64>, remote_id: &str, version: &str, meta: &RemoteMeta, doc: &DraftDoc) -> Result<Option<i64>> {
    let data = serde_json::to_string(doc)?;
    let meta = serde_json::to_string(meta)?;
    let existing: Option<(i64, bool, bool)> = conn
        .query_row(
            "SELECT id, dirty, hidden FROM drafts WHERE account_id = ?1 AND remote_id = ?2",
            params![account_id, remote_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    match existing {
        Some((_, dirty, hidden)) if dirty || hidden => Ok(None),
        Some((id, ..)) => {
            conn.execute(
                &format!(
                    "UPDATE drafts SET data = ?2, remote_version = ?3, remote_meta = ?4, dirty = 0, seq = {NEXT_SEQ},
                       updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?1"
                ),
                params![id, data, version, meta],
            )?;
            Ok(Some(id))
        }
        None if was.is_some() => Ok(None),
        None => Ok(Some(conn.query_row(
            &format!(
                "INSERT INTO drafts (account_id, data, seq, remote_id, remote_version, remote_meta, dirty)
                 VALUES (?1, ?2, {NEXT_SEQ}, ?3, ?4, ?5, 0) RETURNING id"
            ),
            params![account_id, data, remote_id, version, meta],
            |r| r.get(0),
        )?)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{self, Db};

    fn doc(subject: &str) -> DraftDoc {
        DraftDoc { to: "priya@fabrikam.io".into(), subject: subject.into(), body: "Hi".into(), ..Default::default() }
    }

    #[test]
    fn drafts_are_saved_updated_and_listed_newest_first() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            let first = save(c, None, a, &doc("one"))?.id;
            let second = save(c, None, a, &doc("two"))?.id;
            assert_eq!(save(c, Some(first), a, &doc("one, edited"))?.id, first, "an update keeps its id");
            let list = list(c)?;
            assert_eq!(list.iter().map(|d| (d.id, d.draft.subject.as_str())).collect::<Vec<_>>(), vec![(first, "one, edited"), (second, "two")]);
            // Saving a draft that was deleted meanwhile starts a new one, never reusing the id.
            delete(c, second, false)?;
            let again = save(c, Some(second), a, &doc("two"))?.id;
            assert_ne!(again, second);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn discarding_frees_the_files_and_sending_keeps_them() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            let f1 = draft_files::add(c, "a.txt", "text/plain", b"a")?;
            let f2 = draft_files::add(c, "b.txt", "text/plain", b"b")?;
            let discarded = save(c, None, a, &DraftDoc { attachments: vec![f1.clone()], ..doc("x") })?.id;
            let sent = save(c, None, a, &DraftDoc { attachments: vec![f2.clone()], ..doc("y") })?.id;
            // A saved draft's files survive the startup clean-up.
            assert_eq!(draft_files::purge_orphans(c)?, 0);
            delete(c, discarded, false)?;
            delete(c, sent, true)?;
            assert!(draft_files::data(c, f1.id)?.is_none());
            assert!(draft_files::data(c, f2.id)?.is_some());
            assert!(list(c)?.is_empty());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn an_upload_that_lost_its_answer_is_one_that_wasnt_there_before() {
        let mut files = ServerFiles { ids: vec!["A1".into()], ..Default::default() };
        assert!(files.has("A1") && !files.has("O1"));
        assert_eq!(files.maybe_sent("A2", "plan.pdf"), None);
        files.sending = Some(Sending { name: "plan.pdf".into(), before: vec!["A1".into(), "O1".into()], digest: "d".into() });
        assert_eq!(files.maybe_sent("A2", "plan.pdf"), Some("d"));
        for (id, name) in [("A1", "plan.pdf"), ("O1", "plan.pdf"), ("O2", "notes.txt")] {
            assert_eq!(files.maybe_sent(id, name), None);
        }
    }

    #[test]
    fn a_push_that_lands_after_the_draft_moved_to_another_account_isnt_its_copy() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "google", "b@x.com", None, b"t")?.id;
            let b = db::upsert_account(c, "microsoft", "b@y.com", None, b"t")?.id;
            let id = save(c, None, a, &doc("x"))?.id;
            let pushing = get(c, id)?.unwrap();
            save(c, Some(id), b, &doc("x"))?;
            assert!(!mark_pushed(c, &pushing, "R1", Some("v1"))?);
            let row = get(c, id)?.unwrap();
            assert_eq!((row.remote_id, row.dirty), (None, true), "it still has to go up in the other one");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn what_a_pull_did_to_the_files_of_an_open_draft_is_known_to_its_next_save() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            let (kept, went, came) = (draft_files::add(c, "a", "", b"a")?, draft_files::add(c, "b", "", b"b")?, draft_files::add(c, "c", "", b"c")?);
            let picture = draft_files::add_with(c, "p.png", "image/png", b"p", Some("p@x"))?;
            let id = save(c, None, a, &DraftDoc { attachments: vec![kept.clone(), came.clone(), picture], ..doc("x") })?.id;
            let had = [kept.id, went.id];
            let nothing = (vec![], vec![]);
            assert_eq!(files_since(c, id, a, &had, &[kept.clone(), went.clone()])?, (vec![came.clone()], vec![went.clone()]));
            assert_eq!(files_since(c, id, a, &had, &[])?, (vec![came.clone()], vec![]), "both taken out here");
            assert_eq!(files_since(c, id, a, &had, &[kept.clone(), came.clone()])?, nothing, "shown already");
            assert_eq!(files_since(c, id, a, &[kept.id, came.id], std::slice::from_ref(&kept))?, nothing, "taken out here");
            assert_eq!(files_since(c, id, a + 1, &[], &[])?, nothing, "moved to another account");
            // Emptied here: it's left with what came.
            assert_eq!(keep_for_files(c, id, &had)?, Some(a));
            let left = get(c, id)?.unwrap();
            assert_eq!((left.doc.attachments, left.dirty), (vec![came.clone()], true));
            assert_eq!(keep_for_files(c, id, &[came.id])?, None);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_draft_started_elsewhere_stays_one_when_its_send_is_taken_back() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            let b = db::upsert_account(c, "microsoft", "b@y.com", None, b"t")?.id;
            let theirs = DraftDoc { imported: true, conversation_id: Some("c1".into()), ..doc("from Outlook") };
            let id = apply_remote(c, a, None, "R1", "v1", &RemoteMeta::default(), &theirs)?.unwrap();
            save(c, Some(id), a, &doc("edited after Undo"))?;
            let now = get(c, id)?.unwrap().doc;
            assert_eq!((now.imported, now.conversation_id.as_deref(), now.subject.as_str()), (true, Some("c1"), "edited after Undo"));
            save(c, Some(id), b, &doc("moved"))?;
            assert!(!get(c, id)?.unwrap().doc.imported, "a new draft in the other account");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn drafts_go_with_their_account() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            save(c, None, a, &doc("x"))?;
            db::delete_account(c, a)?;
            assert!(list(c)?.is_empty());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_push_clears_the_change_unless_it_was_edited_again_meanwhile() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            let id = save(c, None, a, &doc("x"))?.id;
            let pushing = get(c, id)?.unwrap();
            assert!(pushing.dirty);
            assert!(mark_pushed(c, &pushing, "R1", Some("v1"))?);
            let pushed = get(c, id)?.unwrap();
            assert_eq!((pushed.remote_id.as_deref(), pushed.remote_version.as_deref(), pushed.dirty), (Some("R1"), Some("v1"), false));

            let pushing = get(c, id)?.unwrap();
            save(c, Some(id), a, &doc("x, typed while pushing"))?;
            assert!(mark_pushed(c, &pushing, "R1", Some("v2"))?);
            assert!(get(c, id)?.unwrap().dirty, "the newer edit still has to go up");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_draft_let_go_of_leaves_the_servers_to_come_in_by_itself() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            let meta = RemoteMeta::default();
            let id = apply_remote(c, a, None, "R1", "v1", &meta, &DraftDoc { imported: true, ..doc("from Outlook") })?.unwrap();
            detach(c, id, "R2")?;
            assert_eq!(get(c, id)?.unwrap().remote_id.as_deref(), Some("R1"), "another one's");
            detach(c, id, "R1")?;
            let row = get(c, id)?.unwrap();
            assert_eq!((row.remote_id, row.dirty), (None, true));
            assert_ne!(apply_remote(c, a, None, "R1", "v2", &meta, &doc("edited in Outlook"))?, Some(id));
            assert_eq!(list(c)?.len(), 2);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn pulled_versions_replace_the_draft_and_its_files() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            let old = draft_files::add(c, "old.txt", "text/plain", b"o")?;
            let new = draft_files::add(c, "new.txt", "text/plain", b"n")?;
            let meta = RemoteMeta::default();
            let id = apply_remote(c, a, None, "R1", "v1", &meta, &DraftDoc { attachments: vec![old.clone()], imported: true, ..doc("from Outlook") })?.unwrap();
            let row = get(c, id)?.unwrap();
            assert!(!row.dirty && row.doc.imported);
            assert_eq!(apply_remote(c, a, None, "R1", "v2", &meta, &DraftDoc { attachments: vec![new.clone()], imported: true, ..doc("edited in Outlook") })?, Some(id));
            let row = get(c, id)?.unwrap();
            assert_eq!((row.doc.subject.as_str(), row.remote_version.as_deref()), ("edited in Outlook", Some("v2")));
            assert!(draft_files::data(c, old.id)?.is_some(), "an open composer may still have it");
            draft_files::purge_orphans(c)?;
            assert!(draft_files::data(c, old.id)?.is_none(), "the replaced file goes");
            assert_eq!(with_remote(c, a)?.len(), 1);
            // Being sent: hidden from the list, back when the send is taken back.
            set_hidden(c, id, true)?;
            assert!(list(c)?.is_empty());
            set_hidden(c, id, false)?;
            assert_eq!(list(c)?.len(), 1);
            assert_eq!(delete(c, id, false)?, Some((a, "R1".to_string())));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_pull_never_overwrites_or_deletes_a_draft_edited_here_meanwhile() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            let meta = RemoteMeta::default();
            let id = apply_remote(c, a, None, "R1", "v1", &meta, &doc("server"))?.unwrap();
            // Edited here after the pull read the row, before it wrote.
            save(c, Some(id), a, &doc("typed here"))?;
            assert_eq!(apply_remote(c, a, None, "R1", "v2", &meta, &doc("server, newer"))?, None);
            assert_eq!(get(c, id)?.unwrap().doc.subject, "typed here");
            assert!(!delete_if_unchanged(c, id)?, "deleted on the server, but edited here since: kept");
            assert!(get(c, id)?.is_some());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_draft_moved_to_another_account_starts_a_new_server_copy_there() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let work = db::upsert_account(c, "microsoft", "b@work.com", None, b"t")?.id;
            let home = db::upsert_account(c, "google", "b@gmail.com", None, b"t")?.id;
            let id = save(c, None, work, &doc("x"))?.id;
            assert!(mark_pushed(c, &get(c, id)?.unwrap(), "R-work", Some("v1"))?);
            assert_eq!(save(c, Some(id), work, &doc("x, edited"))?.moved_from, None);
            let saved = save(c, Some(id), home, &doc("x, from home"))?;
            assert_eq!(saved.moved_from, Some((work, "R-work".to_string())));
            let row = get(c, id)?.unwrap();
            assert_eq!((row.account_id, row.remote_id, row.dirty), (home, None, true));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_draft_discarded_while_its_newer_version_was_fetched_stays_discarded() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "google", "b@x.com", None, b"t")?.id;
            let id = apply_remote(c, a, None, "R1", "v1", &RemoteMeta::default(), &doc("one"))?;
            delete(c, id.unwrap(), true)?;
            assert_eq!(apply_remote(c, a, id, "R1", "v2", &RemoteMeta::default(), &doc("two"))?, None);
            assert!(list(c)?.is_empty());
            Ok(())
        })
        .unwrap();
    }
}
