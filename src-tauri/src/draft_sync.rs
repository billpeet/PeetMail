//! Keeps drafts in step with the account's own drafts: Outlook's Drafts folder (Graph) and
//! Gmail's drafts. The last save wins:
//!
//! - A local edit marks the draft changed and queues a push (`Op::PushDraft`, outbox.rs),
//!   which creates or updates the server's copy and records its version.
//! - Each sync lists the server's drafts. One whose version moved on, and that wasn't
//!   changed here since the last push, replaces the local copy; one new on the server is
//!   added; one gone from the server goes here too. A draft changed here keeps its edits
//!   (its push overwrites the server's).
//! - Sending removes the server's copy. A draft started elsewhere is sent through its server
//!   copy (Graph send, Gmail drafts.send), which keeps its threading.

use std::collections::HashSet;

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use reqwest::Method;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::db;
use crate::draft_files::{self, DraftFile};
use crate::drafts::{self, DraftDoc, DraftRow, RemoteMeta, Sending, ServerFiles};
use crate::error::{AppError, Result};
use crate::graph::{self, PREFER_IMMUTABLE};
use crate::mail::{graph_bytes, graph_call};
use crate::outbox::{Draft, DraftKind};
use crate::pictures::{self, Content, Picture};
use crate::state::AppState;
use crate::{gmail, gmail_send, graph_send, sanitize};

pub const EVENT_DRAFTS_CHANGED: &str = "drafts-changed";

fn is_google(state: &AppState, account_id: i64) -> Result<bool> {
    Ok(state.db.with(|c| db::account_provider(c, account_id))? == "google")
}

/// Addresses as typed ("a@x, b@y;") as a list.
pub fn addresses(s: &str) -> Vec<String> {
    s.split([',', ';']).map(str::trim).filter(|a| !a.is_empty()).map(String::from).collect()
}

/// What a draft goes up with (the same as it would be sent with, minus any quote).
fn content_of(doc: &DraftDoc) -> Content {
    pictures::content(&Draft { body: doc.body.clone(), html: doc.html.clone(), attachments: doc.attachments.clone(), ..Default::default() })
}

/// The server id of the draft a send came from.
pub fn remote_of(state: &AppState, d: &Draft) -> Result<Option<String>> {
    let Some(id) = d.draft_id else { return Ok(None) };
    Ok(state.db.with(|c| drafts::get(c, id))?.and_then(|r| r.remote_id))
}

/// For a send: the server copy to send it through, if it's a draft started elsewhere.
pub fn server_copy_to_send(state: &AppState, d: &Draft) -> Result<Option<String>> {
    let Some(id) = d.draft_id else { return Ok(None) };
    Ok(state.db.with(|c| drafts::get(c, id))?.filter(|r| r.doc.imported).and_then(|r| r.remote_id))
}

// ---------- push ----------

/// Puts a draft's latest content on the server (an `Op::PushDraft`).
pub async fn push(state: &AppState, id: i64) -> Result<()> {
    let _lock = state.drafts_lock.lock().await;
    let Some(row) = state.db.with(|c| drafts::get(c, id))? else { return Ok(()) };
    // Being sent (the send has the content), or nothing new since the last push.
    if row.hidden || !row.dirty {
        return Ok(());
    }
    let (rid, version) = push_doc(state, &row, &row.doc).await?;
    // Discarded, or moved to another account, while it went up: don't leave the copy behind.
    if !state.db.with(|c| drafts::mark_pushed(c, &row, &rid, version.as_deref()))? {
        delete_remote(state, row.account_id, &rid).await?;
    }
    Ok(())
}

/// Creates or updates the server's copy of `doc` (the draft in `row`). Returns its server
/// id and version (None: something was attached to it in Outlook that hasn't come in yet).
async fn push_doc(state: &AppState, row: &DraftRow, doc: &DraftDoc) -> Result<(String, Option<String>)> {
    if is_google(state, row.account_id)? { gmail_push(state, row, doc).await } else { graph_push(state, row, doc).await }
}

fn recipients(list: &str) -> Value {
    Value::Array(addresses(list).iter().map(|a| json!({ "emailAddress": { "address": a } })).collect())
}

/// The Graph id of the message a reply or forward answers.
fn reference_remote(state: &AppState, account_id: i64, doc: &DraftDoc) -> Result<Option<String>> {
    let Some(id) = doc.reference_message_id.filter(|_| doc.kind != DraftKind::New && !doc.imported) else { return Ok(None) };
    state.db.with(|c| db::answered_message(c, account_id, id, doc.conversation_id.as_deref()))
}

async fn graph_push(state: &AppState, row: &DraftRow, doc: &DraftDoc) -> Result<(String, Option<String>)> {
    let base = graph::base();
    let a = row.account_id;
    let content = content_of(doc);
    let mut fields = json!({
        "subject": doc.subject,
        "body": { "contentType": "HTML", "content": content.html },
        "toRecipients": recipients(&doc.to),
        "ccRecipients": recipients(&doc.cc),
        "bccRecipients": recipients(&doc.bcc),
    });
    if let Some(from) = crate::shared_mailboxes::from(state, a)? {
        fields["from"] = from;
    }
    let mut rid = row.remote_id.clone();
    if let Some(r) = &rid {
        match graph_call(state, a, Method::PATCH, &format!("{base}/me/messages/{r}"), Some(&fields), &[PREFER_IMMUTABLE]).await {
            Ok(_) => {}
            // Deleted on the server meanwhile: this save is the later one, so it comes back.
            Err(AppError::Graph { status: 404, .. }) => rid = None,
            Err(e) => return Err(e),
        }
    }
    let mut meta = row.meta.clone();
    let rid = match rid {
        Some(r) => r,
        None => {
            // Noted at once: if the rest of it fails, the next push goes on with this one.
            meta.files = Some(ServerFiles::default());
            let note = |c: &Value| -> Result<String> {
                let id = c["id"].as_str().ok_or_else(|| AppError::Other("Graph returned a draft without an id".into()))?;
                state.db.with(|conn| drafts::note_remote(conn, row.id, a, id, &meta))?;
                Ok(id.to_string())
            };
            match reference_remote(state, a, doc)? {
                // A reply or forward starts as Graph's own reply draft, so Outlook threads it.
                Some(orig) => {
                    let action = match doc.kind {
                        DraftKind::Reply => "createReply",
                        DraftKind::ReplyAll => "createReplyAll",
                        _ => "createForward",
                    };
                    let c = graph_call(state, a, Method::POST, &format!("{base}/me/messages/{orig}/{action}"), Some(&json!({})), &[PREFER_IMMUTABLE]).await?;
                    let id = note(&c)?;
                    graph_call(state, a, Method::PATCH, &format!("{base}/me/messages/{id}"), Some(&fields), &[PREFER_IMMUTABLE]).await?;
                    id
                }
                None => note(&graph_call(state, a, Method::POST, &format!("{base}/me/messages"), Some(&fields), &[PREFER_IMMUTABLE]).await?)?,
            }
        }
    };
    let all_known = graph_sync_files(state, row, meta, &rid, doc, &content).await?;
    let v = graph_call(state, a, Method::GET, &format!("{base}/me/messages/{rid}?$select=lastModifiedDateTime"), None, &[PREFER_IMMUTABLE]).await?;
    Ok((rid, v["lastModifiedDateTime"].as_str().filter(|_| all_known).map(String::from)))
}

/// Makes the server draft's attachments match the local files and pictures. They're told apart
/// by their ids there, as a corrected file often has the old one's name. What Outlook put there
/// itself stays: a forward's attachments (except the ones taken out), the pictures of a message
/// it answers, and anything that couldn't be brought in. Returns whether all of it has been seen
/// here: something can have been attached there since the last pull.
async fn graph_sync_files(state: &AppState, row: &DraftRow, mut meta: RemoteMeta, rid: &str, doc: &DraftDoc, content: &Content) -> Result<bool> {
    let account_id = row.account_id;
    let msg = format!("{}/me/messages/{rid}", graph::base());
    let forward = doc.kind == DraftKind::Forward && !doc.imported;
    // A pull leaves the files of a reply or forward started here as they are.
    let comes_in = |known: Option<&ServerFiles>, id: &str| {
        (doc.kind == DraftKind::New || doc.imported) && known.is_some_and(|k| !k.others.iter().any(|o| o == id))
    };
    let ours: Vec<&DraftFile> = content.files.iter().chain(content.pictures.iter().filter_map(Picture::file)).collect();
    let mut found: HashSet<i64> = HashSet::new();
    let mut logos: HashSet<String> = HashSet::new();
    let mut files = ServerFiles::default();
    let mut all_known = true;
    let mut there: Vec<String> = Vec::new();
    for a in graph_send::attachments(state, account_id, &msg, "id,name,isInline").await? {
        let (Some(aid), name) = (a["id"].as_str(), a["name"].as_str().unwrap_or_default()) else { continue };
        let left: Vec<&DraftFile> = ours.iter().filter(|f| !found.contains(&f.id)).copied().collect();
        let mut same = state.db.with(|c| draft_files::matching(c, &left, aid))?.map(|f| f.id);
        let bytes = format!("{msg}/attachments/{aid}/$value");
        if same.is_none() && is_file(&a) {
            same = same_bytes(state, account_id, &bytes, name, &left).await?;
        }
        if let Some(id) = same {
            state.db.with(|c| draft_files::set_remote(c, id, aid))?;
            found.insert(id);
        } else if !content.pictures.iter().any(|p| p.file().is_none() && p.name == name) || !logos.insert(name.to_string()) {
            // Not one of them (a signature's logo has a name of its own).
            let sent = match meta.files.as_ref().and_then(|k| k.maybe_sent(aid, name)) {
                Some(d) if is_file(&a) => digest(&graph_bytes(state, account_id, &bytes).await?) == d,
                _ => false,
            };
            if sent || takes_out(meta.files.as_ref(), &a, forward, &doc.dropped_attachments) {
                match graph_call(state, account_id, Method::DELETE, &format!("{msg}/attachments/{aid}"), None, &[PREFER_IMMUTABLE]).await {
                    Ok(_) | Err(AppError::Graph { status: 404, .. }) => {}
                    Err(e) => return Err(e),
                }
            } else {
                there.push(aid.to_string());
                if comes_in(meta.files.as_ref(), aid) {
                    all_known = false;
                } else {
                    files.others.push(aid.to_string());
                }
            }
            continue;
        }
        there.push(aid.to_string());
        files.ids.push(aid.to_string());
    }
    let before = there.len();
    for p in content.pictures.iter().filter(|p| p.file().map_or(!logos.contains(&p.name), |f| !found.contains(&f.id))) {
        let digest = digest(&p.data(state)?);
        let id = put(state, row, &mut meta, &mut files, rid, &mut there, &p.name, digest, graph_send::add_picture(state, account_id, &msg, p)).await?;
        if let Some(f) = p.file() {
            state.db.with(|c| draft_files::set_remote(c, f.id, &id))?;
        }
    }
    for f in content.files.iter().filter(|f| !found.contains(&f.id)) {
        let digest = digest(&state.db.with(|c| draft_files::for_send(c, f))?);
        let id = put(state, row, &mut meta, &mut files, rid, &mut there, &f.name, digest, graph_send::add_file(state, account_id, &msg, f)).await?;
        state.db.with(|c| draft_files::set_remote(c, f.id, &id))?;
    }
    // Uploading can take a while, and more can have been attached meanwhile.
    if there.len() > before {
        let now = graph_send::attachments(state, account_id, &msg, "id").await?;
        all_known &= !now.iter().filter_map(|a| a["id"].as_str()).any(|id| !there.iter().any(|t| t == id) && comes_in(Some(&files), id));
    }
    meta.files = Some(files);
    state.db.with(|c| drafts::note_remote(c, row.id, account_id, rid, &meta))?;
    Ok(all_known)
}

/// Whether an attachment of Outlook's is a file, which can be brought in. (Others are messages,
/// events and links.)
fn is_file(a: &Value) -> bool {
    a["@odata.type"].as_str().is_none_or(|t| t.ends_with("fileAttachment"))
}

fn digest(bytes: &[u8]) -> String {
    STANDARD.encode(Sha256::digest(bytes))
}

/// Whether an attachment of the server's draft that isn't one of the local files is taken out.
fn takes_out(known: Option<&ServerFiles>, a: &Value, forward: bool, dropped: &[String]) -> bool {
    let inline = a["isInline"] == json!(true);
    if forward && !inline && dropped.iter().any(|d| a["name"] == json!(d)) {
        return true;
    }
    match known {
        Some(files) => a["id"].as_str().is_some_and(|id| files.has(id)),
        // From before they were noted: every file it had was brought in, and no picture was.
        None => !inline && !forward && is_file(a),
    }
}

/// For files from before it was noted which is which in Outlook: the one of this name that the
/// one at `url` is a copy of.
async fn same_bytes(state: &AppState, account_id: i64, url: &str, name: &str, files: &[&DraftFile]) -> Result<Option<i64>> {
    let mut theirs = None;
    for f in files.iter().filter(|f| f.name == name) {
        let Some(ours) = state.db.with(|c| Ok(if draft_files::remote_id(c, f.id)?.as_deref() == Some("") { draft_files::data(c, f.id)? } else { None }))? else { continue };
        if theirs.is_none() {
            theirs = Some(graph_bytes(state, account_id, url).await?);
        }
        if theirs.as_ref() == Some(&ours) {
            return Ok(Some(f.id));
        }
    }
    Ok(None)
}

/// Adds an attachment to the server's draft (`add`) and returns its id there. `there`: the ids
/// of all it has.
#[allow(clippy::too_many_arguments)]
async fn put(
    state: &AppState,
    row: &DraftRow,
    meta: &mut RemoteMeta,
    files: &mut ServerFiles,
    rid: &str,
    there: &mut Vec<String>,
    name: &str,
    digest: String,
    add: impl Future<Output = Result<Option<String>>>,
) -> Result<String> {
    files.sending = Some(Sending { name: name.into(), before: there.clone(), digest: digest.clone() });
    meta.files = Some(files.clone());
    state.db.with(|c| drafts::note_remote(c, row.id, row.account_id, rid, meta))?;
    let id = match add.await? {
        Some(id) => id,
        // A big one: the upload doesn't say. It's the one that wasn't there before.
        None => {
            let msg = format!("{}/me/messages/{rid}", graph::base());
            let list = graph_send::attachments(state, row.account_id, &msg, "id,name").await?;
            let new: Vec<&str> = list.iter().filter(|a| a["name"] == json!(name) && is_file(a)).filter_map(|a| a["id"].as_str()).filter(|id| !there.iter().any(|t| t == id)).collect();
            let mut found = new.first().filter(|_| new.len() == 1).copied();
            // Someone added another of that name in Outlook meanwhile.
            for id in new.iter().filter(|_| new.len() > 1) {
                if self::digest(&graph_bytes(state, row.account_id, &format!("{msg}/attachments/{id}/$value")).await?) == digest {
                    found = Some(id);
                    break;
                }
            }
            found.ok_or_else(|| AppError::Other("an uploaded file isn't in the draft yet".into()))?.to_string()
        }
    };
    there.push(id.clone());
    files.ids.push(id.clone());
    files.sending = None;
    Ok(id)
}

/// Threading for a Gmail draft: a draft started elsewhere keeps its own; a reply started
/// here takes the original's (thread, In-Reply-To, References).
async fn gmail_threading(state: &AppState, row: &DraftRow, doc: &DraftDoc) -> Result<RemoteMeta> {
    if doc.imported {
        return Ok(row.meta.clone());
    }
    let Some(orig) = reference_remote(state, row.account_id, doc)?.filter(|_| doc.kind != DraftKind::Forward) else { return Ok(RemoteMeta::default()) };
    let v = gmail::get_message(state, row.account_id, &orig, "full").await?;
    let payload = &v["payload"];
    let message_id = gmail_send::header_of(payload, "Message-ID").or_else(|| gmail_send::header_of(payload, "Message-Id")).map(String::from);
    let references = match (gmail_send::header_of(payload, "References"), &message_id) {
        (Some(r), Some(id)) => Some(format!("{r} {id}")),
        (None, Some(id)) => Some(id.clone()),
        _ => None,
    };
    Ok(RemoteMeta { thread_id: v["threadId"].as_str().map(String::from), in_reply_to: message_id, references, files: None })
}

async fn gmail_push(state: &AppState, row: &DraftRow, doc: &DraftDoc) -> Result<(String, Option<String>)> {
    let a = row.account_id;
    let account = state
        .db
        .with(|c| db::list_accounts(c))?
        .into_iter()
        .find(|x| x.id == a)
        .ok_or_else(|| AppError::Other("unknown account".into()))?;
    let threading = gmail_threading(state, row, doc).await?;
    let content = content_of(doc);
    let (inline, files) = gmail_send::draft_parts(state, &content)?;
    let (to, cc, bcc) = (addresses(&doc.to), addresses(&doc.cc), addresses(&doc.bcc));
    let raw = gmail_send::build(&gmail_send::Outgoing {
        from: gmail_send::format_address(account.display_name.as_deref(), &account.email),
        to: &to,
        cc: &cc,
        bcc: &bcc,
        subject: &doc.subject,
        text: doc.body.clone(),
        html: content.html,
        in_reply_to: threading.in_reply_to.clone(),
        references: threading.references.clone(),
        inline,
        attachments: files,
    });
    let mut message = json!({ "raw": URL_SAFE_NO_PAD.encode(raw.as_bytes()) });
    if let Some(t) = &threading.thread_id {
        message["threadId"] = json!(t);
    }
    let base = gmail::base();
    let big = raw.len() > gmail_send::JSON_LIMIT;
    let meta = json!({ "message": { "threadId": threading.thread_id } });
    let create = || async {
        if big {
            gmail_send::upload_to(state, a, Method::POST, "/drafts", &meta, &raw).await
        } else {
            gmail::call(state, a, Method::POST, &format!("{base}/drafts"), Some(&json!({ "message": message }))).await
        }
    };
    let saved = match &row.remote_id {
        Some(rid) => {
            let updated = if big {
                gmail_send::upload_to(state, a, Method::PUT, &format!("/drafts/{rid}"), &meta, &raw).await
            } else {
                gmail::call(state, a, Method::PUT, &format!("{base}/drafts/{rid}"), Some(&json!({ "id": rid, "message": message }))).await
            };
            match updated {
                Err(AppError::Graph { status: 404, .. }) => create().await?,
                other => other?,
            }
        }
        None => create().await?,
    };
    let rid = saved["id"].as_str().ok_or_else(|| AppError::Other("Gmail returned a draft without an id".into()))?;
    Ok((rid.to_string(), Some(saved["message"]["id"].as_str().unwrap_or_default().to_string())))
}

// ---------- delete and send ----------

/// Deletes a server draft (gone already is fine). Not one that has been sent since: in Outlook
/// the sent message keeps the draft's id, and this would delete it.
pub async fn delete_remote(state: &AppState, account_id: i64, rid: &str) -> Result<Deleted> {
    let result = if is_google(state, account_id)? {
        gmail::call(state, account_id, Method::DELETE, &format!("{}/drafts/{rid}", gmail::base()), None).await
    } else {
        let msg = format!("{}/me/messages/{rid}", graph::base());
        match graph_call(state, account_id, Method::GET, &format!("{msg}?$select=isDraft"), None, &[PREFER_IMMUTABLE]).await {
            Ok(v) if v["isDraft"] == json!(false) => return Ok(Deleted::WasSent),
            Ok(_) => graph_call(state, account_id, Method::DELETE, &msg, None, &[PREFER_IMMUTABLE]).await,
            Err(e) => Err(e),
        }
    };
    match result {
        Ok(_) | Err(AppError::Graph { status: 404, .. }) => Ok(Deleted::Gone),
        Err(e) => Err(e),
    }
}

#[derive(Debug, PartialEq)]
pub enum Deleted {
    Gone,
    /// Left alone: it's a sent message now.
    WasSent,
}

/// Sends a draft started elsewhere through its server copy, after putting the final
/// content there. `outbox_row`: the send's row, which notes what Graph was asked to send.
pub async fn send_server_copy(state: &AppState, outbox_row: i64, account_id: i64, d: &Draft) -> Result<Value> {
    let _lock = state.drafts_lock.lock().await;
    let id = d.draft_id.ok_or_else(|| AppError::Other("not a draft".into()))?;
    let row = state.db.with(|c| drafts::get(c, id))?.ok_or_else(|| AppError::Graph { status: 400, message: "the draft is gone".into() })?;
    let doc = DraftDoc {
        to: d.to.join(", "),
        cc: d.cc.join(", "),
        bcc: d.bcc.join(", "),
        subject: d.subject.clone(),
        body: d.body.clone(),
        html: d.html.clone(),
        attachments: d.attachments.clone(),
        ..row.doc.clone()
    };
    let (rid, version) = push_doc(state, &row, &doc).await?;
    // Back in Drafts, where the next pull shows what was attached: it doesn't go unseen.
    if version.is_none() {
        return Err(AppError::Graph { status: 409, message: "something was attached to its draft in Outlook before it had gone".into() });
    }
    // It came in since it was approved, and can't be shown here.
    if d.approved.is_some() && state.db.with(|c| drafts::get(c, id))?.is_some_and(|r| r.has_more_there()) {
        return Err(crate::outbox::not_as_approved("what's attached"));
    }
    if is_google(state, account_id)? {
        gmail::call(state, account_id, Method::POST, &format!("{}/drafts/send", gmail::base()), Some(&json!({ "id": rid }))).await
    } else {
        // Which conversation it's in, for its "no reply" reminder: sending doesn't say.
        let url = format!("{}/me/messages/{rid}?$select=id,conversationId,internetMessageId", graph::base());
        let known = graph_call(state, account_id, Method::GET, &url, None, &[PREFER_IMMUTABLE]).await?;
        graph_send::deliver(state, outbox_row, account_id, graph_send::Handoff::new(&known, false)?).await
    }
}

// ---------- pull ----------

/// A server draft, as pulled.
struct Pulled {
    to: String,
    cc: String,
    bcc: String,
    subject: String,
    html: String,
    meta: RemoteMeta,
    /// Its conversation (Graph conversationId, Gmail threadId).
    conversation: Option<String>,
    /// Its attachments, and the pictures its text shows.
    files: Vec<Wanted>,
    /// The ids of everything attached to it in Outlook, also what can't be brought in.
    attached: Vec<String>,
}

/// A file of a server draft.
struct Wanted {
    /// Its id in Outlook's draft. Gmail has none that lasts.
    id: Option<String>,
    name: String,
    mime: String,
    /// A picture's content id. Outlook says it only with the file itself: "" until then.
    cid: Option<String>,
    /// How big it is, where that's exact (Gmail's attachments).
    size: Option<i64>,
    at: Source,
}

enum Source {
    /// A URL to its bytes.
    Graph(String),
    /// A URL to an attachment of Graph's, with its content id and bytes.
    GraphPicture(String),
    /// A Gmail message and the part of it.
    GmailPart(String, String),
    /// A Gmail message, and what `gmail::content_bytes` takes.
    GmailContent(String, String, bool),
}

/// Brings the account's server drafts in (see the module docs). Returns whether anything
/// changed here.
pub async fn pull(state: &AppState, account_id: i64) -> Result<bool> {
    let google = is_google(state, account_id)?;
    // Held from the listing on: a push finishing after the list was read would otherwise
    // look like a draft deleted on the server.
    let _lock = state.drafts_lock.lock().await;
    let listed = if google { gmail_list(state, account_id).await? } else { graph_list(state, account_id).await? };
    let Some(listed) = listed else { return Ok(false) };
    let on_their_way = state.db.with(|c| graph_send::drafts_on_their_way(c, account_id))?;
    let deleting = state.db.with(|c| crate::outbox::drafts_being_deleted(c, account_id))?;
    let locals = state.db.with(|c| drafts::with_remote(c, account_id))?;
    let mut changed = false;

    for (rid, version) in &listed {
        if on_their_way.contains(rid) || deleting.contains(rid) {
            continue;
        }
        let local = locals.iter().find(|l| l.remote_id.as_deref() == Some(rid.as_str()));
        if local.is_some_and(|l| l.dirty || l.hidden || l.remote_version.as_deref() == Some(version.as_str())) {
            continue;
        }
        // One draft that can't be read mustn't hold up the others (it's tried again next sync).
        let pulled = if google { gmail_fetch(state, account_id, rid).await } else { graph_fetch(state, account_id, rid).await };
        let mut pulled = match pulled {
            Ok(Some(p)) => p,
            Ok(None) => continue,
            Err(e) => {
                log::warn!("couldn't bring in a server draft: {e}");
                continue;
            }
        };
        // Started here as a reply or forward: what it answers, and its files, stay as they are.
        let keep_files = local.is_some_and(|l| l.doc.kind != DraftKind::New && !l.doc.imported);
        let wanted: Vec<&Wanted> = pulled.files.iter().filter(|w| !keep_files || w.cid.is_some()).collect();
        // From before attachments were noted, and not changed there since.
        let as_left = local.is_some_and(|l| l.remote_version == Some(drafts::unnoted(version)));
        let (mut files, corrected) = match fetch_files(state, account_id, local, &wanted, &pulled.html, !keep_files, as_left).await {
            Ok(f) => f,
            Err(e) => {
                log::warn!("couldn't bring in a server draft's attachments: {e}");
                continue;
            }
        };
        if !google {
            let known = if keep_files {
                let pictures = state.db.with(|c| files.iter().map(|f| draft_files::remote_id(c, f.id)).collect::<Result<Vec<_>>>())?;
                local.and_then(|l| l.meta.files.clone()).map(|mut k| {
                    k.ids.extend(pictures.into_iter().flatten().filter(|id| !k.has(id)).collect::<Vec<_>>());
                    k
                })
            } else {
                Some(ServerFiles { ids: wanted.iter().filter_map(|w| w.id.clone()).collect(), ..Default::default() })
            };
            pulled.meta.files = known.map(|k| ServerFiles { others: pulled.attached.iter().filter(|id| !k.has(id)).cloned().collect(), ..k });
        }
        if keep_files && let Some(l) = local {
            files.extend(l.doc.attachments.iter().filter(|f| f.content_id.is_none()).cloned());
        }
        let mut base = local.map(|l| l.doc.clone()).unwrap_or(DraftDoc { imported: true, ..Default::default() });
        // A reply written elsewhere to a conversation that's here shows with it.
        if base.conversation_id.is_none()
            && let Some(cid) = &pulled.conversation
            && state.db.with(|c| db::has_conversation(c, account_id, cid))? {
            base.conversation_id = Some(cid.clone());
        }
        let body = sanitize::html_to_text(&pulled.html);
        let doc = DraftDoc { to: pulled.to, cc: pulled.cc, bcc: pulled.bcc, subject: pulled.subject, html: pulled.html, body, attachments: files, ..base };
        // Edited here while it was fetched: the local edit is the later save; drop what came in.
        let applied = state.db.with(|conn| {
            let tx = conn.transaction()?;
            let c = &tx;
            let applied = drafts::apply_remote(c, account_id, local.map(|l| l.id), rid, version, &pulled.meta, &doc)?;
            if let Some(id) = applied.filter(|_| corrected) {
                drafts::set_dirty(c, id)?;
                crate::outbox::enqueue_push_draft(c, account_id, id)?;
            }
            if applied.is_none() {
                let kept: Vec<i64> = local.map(|l| l.doc.attachments.iter().map(|f| f.id).collect()).unwrap_or_default();
                draft_files::remove(c, &doc.attachments.iter().map(|f| f.id).filter(|id| !kept.contains(id)).collect::<Vec<_>>())?;
            }
            tx.commit()?;
            Ok(applied)
        })?;
        changed |= applied.is_some();
    }

    // Gone from the server (sent or deleted elsewhere), and not changed here since.
    for l in locals.iter().filter(|l| !l.dirty && !l.hidden) {
        let rid = l.remote_id.as_deref().unwrap_or_default();
        if !listed.iter().any(|(r, _)| r == rid) {
            changed |= state.db.with(|c| drafts::delete_if_unchanged(c, l.id))?;
        }
    }
    Ok(changed)
}

/// Files of a pulled draft: the local copy's where it's the same one (no download for a
/// text-only edit), else downloaded. All or nothing: a draft is never brought in short of
/// a file. `html`: the draft's text. `all`: a picture it doesn't show comes in as a file, else
/// it's left out (it's of the message a reply answers). `as_left`: nothing changed there since
/// the local copy was brought up to date, before it was noted which file is which. One that's
/// different here was corrected and never got there: it stays, and true is returned.
async fn fetch_files(state: &AppState, account_id: i64, local: Option<&DraftRow>, wanted: &[&Wanted], html: &str, all: bool, as_left: bool) -> Result<(Vec<DraftFile>, bool)> {
    let mut added = Vec::new();
    let result = fetch_files_into(state, account_id, local, wanted, html, all, as_left, &mut added).await;
    if result.is_err() {
        state.db.with(|c| draft_files::remove(c, &added))?;
    }
    result
}

#[allow(clippy::too_many_arguments)]
async fn fetch_files_into(
    state: &AppState,
    account_id: i64,
    local: Option<&DraftRow>,
    wanted: &[&Wanted],
    html: &str,
    all: bool,
    as_left: bool,
    added: &mut Vec<i64>,
) -> Result<(Vec<DraftFile>, bool)> {
    let shows = |cid: &str| pictures::reference(html, cid).is_some();
    let mut corrected = false;
    let mut out: Vec<DraftFile> = Vec::new();
    for w in wanted {
        let by_name = || local.and_then(|l| {
            l.doc.attachments.iter().find(|f| {
                let same = match (&w.cid, &f.content_id) {
                    (None, None) => true,
                    (Some(theirs), Some(ours)) => pictures::same_id(theirs, ours),
                    _ => false,
                };
                // Two pictures can have one name (Gmail calls every pasted one image.png).
                same && f.name == w.name && !out.iter().any(|o| o.id == f.id)
            })
        });
        // Outlook's go by their id: a new one can have the old one's name. Gmail's have none, so
        // only a big one (a small one is soon fetched) that's just as long is taken for the same.
        let have = match &w.id {
            Some(id) => {
                let files: Vec<&DraftFile> = local.iter().flat_map(|l| &l.doc.attachments).filter(|f| f.content_id.as_deref().is_none_or(shows)).collect();
                state.db.with(|c| draft_files::matching(c, &files, id))?
            }
            None => by_name().filter(|f| w.cid.is_some() || f.size > REFETCHED && w.size == Some(f.size)),
        };
        if let Some(f) = have {
            out.push(f.clone());
            continue;
        }
        let mut cid = w.cid.clone();
        let data = match &w.at {
            Source::Graph(url) => graph_bytes(state, account_id, url).await?,
            Source::GraphPicture(url) => {
                let v = graph_call(state, account_id, Method::GET, url, None, &[PREFER_IMMUTABLE]).await?;
                cid = pictures::reference(html, v["contentId"].as_str().unwrap_or_default().trim_matches(['<', '>']));
                if cid.is_none() && !all {
                    continue;
                }
                STANDARD.decode(v["contentBytes"].as_str().unwrap_or_default()).map_err(|e| AppError::Other(format!("bad base64 in a draft's picture: {e}")))?
            }
            Source::GmailPart(msg, part) => gmail::attachment(state, account_id, msg, part).await?,
            Source::GmailContent(msg, content, is_id) => gmail::content_bytes(state, account_id, msg, content, *is_id).await?,
        };
        let same = by_name().filter(|_| cid.is_none());
        let f = state.db.with(|c| {
            let f = if let Some(f) = same {
                // The same after all: an open composer has it already.
                if draft_files::data(c, f.id)?.as_ref() == Some(&data) {
                    Some(f.clone())
                } else if as_left && draft_files::remote_id(c, f.id)?.as_deref() == Some("") {
                    corrected = true;
                    return Ok(f.clone());
                } else {
                    None
                }
            } else {
                None
            };
            let f = match f {
                Some(f) => f,
                None => {
                    let f = draft_files::add_with(c, &w.name, &w.mime, &data, cid.as_deref())?;
                    added.push(f.id);
                    f
                }
            };
            w.id.as_ref().map(|id| draft_files::set_remote(c, f.id, id)).transpose()?;
            Ok(f)
        })?;
        out.push(f);
    }
    Ok((out, corrected))
}

/// A Gmail file up to this size is fetched again whenever its draft changed.
const REFETCHED: i64 = 1024 * 1024;

/// The server's drafts as (id, version). None when the list couldn't be read whole (then
/// nothing is taken as deleted).
async fn graph_list(state: &AppState, account_id: i64) -> Result<Option<Vec<(String, String)>>> {
    let mut url = format!("{}/me/mailFolders/drafts/messages?$select=id,lastModifiedDateTime&$top=100", graph::base());
    let mut out = Vec::new();
    for _ in 0..20 {
        let page = graph_call(state, account_id, Method::GET, &url, None, &[PREFER_IMMUTABLE]).await?;
        for m in page["value"].as_array().into_iter().flatten() {
            if let (Some(id), Some(v)) = (m["id"].as_str(), m["lastModifiedDateTime"].as_str()) {
                out.push((id.to_string(), v.to_string()));
            }
        }
        match page["@odata.nextLink"].as_str() {
            Some(next) => url = next.to_string(),
            None => return Ok(Some(out)),
        }
    }
    Ok(None)
}

fn graph_addresses(v: &Value) -> String {
    v.as_array().into_iter().flatten().filter_map(|r| r["emailAddress"]["address"].as_str()).collect::<Vec<_>>().join(", ")
}

async fn graph_fetch(state: &AppState, account_id: i64, rid: &str) -> Result<Option<Pulled>> {
    let base = graph::base();
    let m = match graph_call(
        state,
        account_id,
        Method::GET,
        &format!("{base}/me/messages/{rid}?$select=isDraft,subject,toRecipients,ccRecipients,bccRecipients,body,conversationId"),
        None,
        &[PREFER_IMMUTABLE],
    )
    .await
    {
        Err(AppError::Graph { status: 404, .. }) => return Ok(None),
        // Sent since it was listed (it keeps its id).
        Ok(m) if m["isDraft"] == json!(false) => return Ok(None),
        other => other?,
    };
    let content = m["body"]["content"].as_str().unwrap_or_default();
    let html = if m["body"]["contentType"].as_str().is_some_and(|t| t.eq_ignore_ascii_case("html")) {
        sanitize::import_draft_html(content)
    } else {
        sanitize::lines_to_html(content)
    };
    let attached = graph_send::attachments(state, account_id, &format!("{base}/me/messages/{rid}"), "id,name,contentType,isInline").await?;
    let files = attached
        .iter()
        .filter(|a| is_file(a))
        .filter_map(|a| {
            let url = format!("{base}/me/messages/{rid}/attachments/{}", a["id"].as_str()?);
            let inline = a["isInline"].as_bool().unwrap_or(false);
            // Marked as in the text, but the text shows none.
            let inline = inline && html.contains("\"cid:");
            Some(Wanted {
                id: a["id"].as_str().map(String::from),
                name: a["name"].as_str().unwrap_or("attachment").to_string(),
                mime: a["contentType"].as_str().unwrap_or_default().to_string(),
                cid: inline.then(String::new),
                size: None,
                at: if inline { Source::GraphPicture(url) } else { Source::Graph(format!("{url}/$value")) },
            })
        })
        .collect();
    Ok(Some(Pulled {
        to: graph_addresses(&m["toRecipients"]),
        cc: graph_addresses(&m["ccRecipients"]),
        bcc: graph_addresses(&m["bccRecipients"]),
        subject: m["subject"].as_str().unwrap_or_default().to_string(),
        html,
        meta: RemoteMeta::default(),
        conversation: m["conversationId"].as_str().map(String::from),
        files,
        attached: attached.iter().filter_map(|a| a["id"].as_str().map(String::from)).collect(),
    }))
}

async fn gmail_list(state: &AppState, account_id: i64) -> Result<Option<Vec<(String, String)>>> {
    let base = gmail::base();
    let mut out = Vec::new();
    let mut token: Option<String> = None;
    for _ in 0..20 {
        let url = match &token {
            Some(t) => format!("{base}/drafts?maxResults=100&pageToken={t}"),
            None => format!("{base}/drafts?maxResults=100"),
        };
        let page = gmail::call(state, account_id, Method::GET, &url, None).await?;
        for d in page["drafts"].as_array().into_iter().flatten() {
            if let (Some(id), Some(v)) = (d["id"].as_str(), d["message"]["id"].as_str()) {
                out.push((id.to_string(), v.to_string()));
            }
        }
        match page["nextPageToken"].as_str() {
            Some(t) => token = Some(t.to_string()),
            None => return Ok(Some(out)),
        }
    }
    Ok(None)
}

async fn gmail_fetch(state: &AppState, account_id: i64, rid: &str) -> Result<Option<Pulled>> {
    let v = match gmail::call(state, account_id, Method::GET, &format!("{}/drafts/{rid}?format=full", gmail::base()), None).await {
        Err(AppError::Graph { status: 404, .. }) => return Ok(None),
        other => other?,
    };
    let msg = &v["message"];
    let msg_id = msg["id"].as_str().unwrap_or_default().to_string();
    let payload = &msg["payload"];
    let h = |n: &str| gmail_send::header_of(payload, n).map(gmail::decode_words).unwrap_or_default();
    let list = |n: &str| gmail::parse_addresses(&h(n)).into_iter().map(|(_, a)| a).collect::<Vec<_>>().join(", ");
    let parts = gmail::collect_parts(payload);
    let html = match (&parts.html, &parts.text) {
        (Some((c, is_id, cs)), _) => sanitize::import_draft_html(&gmail::decode_charset(&gmail::content_bytes(state, account_id, &msg_id, c, *is_id).await?, cs)),
        (None, Some((c, is_id, cs))) => sanitize::lines_to_html(&gmail::decode_charset(&gmail::content_bytes(state, account_id, &msg_id, c, *is_id).await?, cs)),
        _ => String::new(),
    };
    // One the text doesn't show is a file. (With `listed` it's among the attachments already.)
    let listed = |cid: &str| parts.shown.iter().any(|(_, c)| c == cid);
    let mut files: Vec<Wanted> = parts
        .inline
        .iter()
        .map(|(cid, (mime, content, is_id))| (cid, pictures::reference(&html, cid), mime, content, *is_id))
        .filter(|(cid, shown, ..)| shown.is_some() || !listed(cid))
        .map(|(cid, shown, mime, content, is_id)| Wanted {
            id: None,
            name: parts.names.get(cid).filter(|_| shown.is_none()).cloned().unwrap_or_else(|| cid.split('@').next().unwrap_or_default().to_string()),
            mime: mime.clone(),
            cid: shown,
            size: None,
            at: Source::GmailContent(msg_id.clone(), content.clone(), is_id),
        })
        .collect();
    files.sort_by(|a, b| (&a.cid, &a.name).cmp(&(&b.cid, &b.name)));
    files.extend(parts.attachments.iter().filter(|a| !parts.shown.iter().any(|(id, cid)| *id == a.id && pictures::reference(&html, cid).is_some())).map(|a| Wanted {
        id: None,
        name: a.name.clone(),
        mime: a.content_type.clone(),
        cid: None,
        size: Some(a.size),
        at: Source::GmailPart(msg_id.clone(), a.id.clone()),
    }));
    let header = |n: &str| gmail_send::header_of(payload, n).map(String::from);
    Ok(Some(Pulled {
        to: list("To"),
        cc: list("Cc"),
        bcc: list("Bcc"),
        subject: h("Subject"),
        html,
        meta: RemoteMeta { thread_id: msg["threadId"].as_str().map(String::from), in_reply_to: header("In-Reply-To"), references: header("References"), files: None },
        conversation: msg["threadId"].as_str().map(String::from),
        files,
        attached: Vec::new(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_as_typed_become_a_list() {
        assert_eq!(addresses(" a@x.com, b@y.com; ,"), vec!["a@x.com", "b@y.com"]);
        assert_eq!(recipients("a@x.com")[0]["emailAddress"]["address"], "a@x.com");
        assert!(addresses("").is_empty());
    }

    #[test]
    fn only_what_is_the_drafts_own_is_taken_out_of_outlooks() {
        let known = ServerFiles { ids: vec!["A1".into()], ..Default::default() };
        let a = |id: &str, inline| json!({ "@odata.type": "#microsoft.graph.fileAttachment", "id": id, "name": "plan.pdf", "isInline": inline });
        let out = |id: &str, inline, forward| takes_out(Some(&known), &a(id, inline), forward, &[]);
        assert!(out("A1", false, false) && out("A1", true, false) && out("A1", false, true), "removed or replaced here");
        assert!(!out("O1", false, false) && !out("O1", true, false), "added in Outlook, or something that can't be shown here");
        assert!(takes_out(Some(&known), &a("O1", false), true, &["plan.pdf".into()]), "taken out of a forward");
        // From before they were noted.
        assert!(takes_out(None, &a("A1", false), false, &[]));
        assert!(!takes_out(None, &a("A1", true), false, &[]) && !takes_out(None, &a("A1", false), true, &[]));
        let email = json!({ "@odata.type": "#microsoft.graph.itemAttachment", "id": "A1", "name": "FW: Quote", "isInline": false });
        assert!(!takes_out(None, &email, false, &[]), "an attached email was never brought in");
    }

    #[test]
    fn a_draft_goes_up_with_the_html_it_would_be_sent_with() {
        let doc = DraftDoc { html: "<p><strong>Hi</strong></p>".into(), ..Default::default() };
        assert!(content_of(&doc).html.contains("<div><strong>Hi</strong></div>"));
        let plain = DraftDoc { body: "Hi\n\nBye".into(), ..Default::default() };
        assert!(content_of(&plain).html.contains("<p>Hi</p><p>Bye</p>"));
    }
}
