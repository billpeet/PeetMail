//! Sending from a Microsoft account. Graph can send a message in one call (sendMail, reply,
//! replyAll, forward), but if that call's answer is lost there's no telling whether it went,
//! and asking again could send it twice. So every message is a draft first: create it
//! (createReply etc. thread and quote the original as the one-call send does), take out any
//! forwarded attachments the user removed, add each file (inline under 3 MB, an upload session
//! above), then send the draft. A failure part-way deletes the draft again. The draft also says
//! which conversation it's in, which a "no reply" reminder needs.
//!
//! The draft is noted on the outbox row (`Handoff`) before each step, so a retry, also after
//! a restart, knows what's on the server: it finishes or removes that draft, and never makes
//! another while Graph may have sent the first. Once Graph has been asked to send a draft it's
//! never written to again either: the same draft is sent, or, if it was changed elsewhere
//! meanwhile, none.

use std::collections::HashSet;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use reqwest::Method;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::draft_files::{self, DraftFile};
use crate::draft_sync::{self, Deleted};
use crate::error::{AppError, Result};
use crate::graph::{self, Again, PREFER_IMMUTABLE};
use crate::mail::{graph_call, graph_call_again};
use crate::outbox::{not_as_approved, recipients, send_request, Draft, DraftKind};
use crate::pictures::{self, Picture};
use crate::state::AppState;

/// Graph takes a file in the attachment request itself only below 3 MB.
pub const INLINE_LIMIT: usize = 3 * 1024 * 1024;
/// Upload session chunks must be multiples of 320 KiB (and under 4 MB).
const CHUNK: usize = 10 * 320 * 1024;
const _: () = assert!(CHUNK.is_multiple_of(320 * 1024) && CHUNK < 4 * 1024 * 1024);

/// Where the draft is created, and with what: the same content as the one-call send.
pub fn draft_request(base: &str, reply_to: Option<&str>, d: &Draft) -> Result<(String, Value)> {
    let (_, url, body) = send_request(base, reply_to, d)?;
    Ok(match d.kind {
        DraftKind::New => (format!("{base}/me/messages"), body["message"].clone()),
        _ => {
            // .../reply -> .../createReply, replyAll -> createReplyAll, forward -> createForward
            let (head, action) = url.rsplit_once('/').ok_or_else(|| AppError::Other("bad send url".into()))?;
            let mut create = String::from("create");
            let mut chars = action.chars();
            create.extend(chars.next().map(|c| c.to_ascii_uppercase()));
            create.push_str(chars.as_str());
            (format!("{head}/{create}"), body)
        }
    })
}

/// The body that adds a small file to a draft. `cid`: it's a picture the text shows.
pub fn file_attachment(name: &str, mime: &str, cid: Option<&str>, data: &[u8]) -> Value {
    let mut body = json!({
        "@odata.type": "#microsoft.graph.fileAttachment",
        "name": name,
        "contentType": mime,
        "contentBytes": STANDARD.encode(data),
    });
    if let Some(cid) = cid {
        body["isInline"] = json!(true);
        body["contentId"] = json!(cid);
    }
    body
}

/// Content-Range headers for uploading `total` bytes in chunks: (start, end inclusive).
pub fn chunks(total: usize) -> Vec<(usize, usize)> {
    (0..total).step_by(CHUNK).map(|start| (start, (start + CHUNK).min(total) - 1)).collect()
}

/// A send's draft on the server, kept on its outbox row from the moment it exists. A sent
/// draft keeps its (immutable) id, so asking about that id tells whether it went.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Handoff {
    pub draft: String,
    conversation: Option<String>,
    internet_message_id: Option<String>,
    /// Made for this send alone (not a draft of yours sent through the server's copy).
    pub own: bool,
    /// When Graph was first asked to send it (UTC RFC 3339). From then on it may have gone,
    /// whatever the answer: it's neither changed, deleted nor made again.
    pub asked_at: Option<String>,
    /// What it held at that time (`contents`). Stays when Graph turned it down for now (too
    /// many requests), so the next attempt sends that draft and not one changed since.
    asked_with: Option<String>,
    /// It was changed in Outlook since, so it wasn't sent.
    changed: bool,
    /// How often it was neither in Drafts nor among the sent mail.
    missing: u32,
}

impl Handoff {
    pub fn new(message: &Value, own: bool) -> Result<Self> {
        let text = |k: &str| message[k].as_str().filter(|s| !s.is_empty()).map(String::from);
        Ok(Handoff {
            draft: text("id").ok_or_else(|| AppError::Other("Graph returned a draft without an id".into()))?,
            conversation: text("conversationId"),
            internet_message_id: text("internetMessageId"),
            own,
            ..Default::default()
        })
    }

    /// Finished, and Graph was asked to send it: only this very draft may still go.
    pub fn finished(&self) -> bool {
        self.asked_at.is_some() || self.asked_with.is_some()
    }

    /// Whether PeetMail may delete it when it takes the message back: its own, and neither on
    /// its way nor known to hold edits.
    pub fn is_ours(&self) -> bool {
        self.own && self.asked_at.is_none() && !self.changed
    }

    /// Whether what's on the server must be left as it is when giving up: it may be on its way,
    /// or hold someone's edits, made while it waited to be sent.
    pub fn hands_off(&self) -> bool {
        self.finished() || self.changed
    }

    /// What a send answers: the conversation it's in, and when it went.
    fn sent(&self) -> Value {
        self.sent_at(self.asked_at.as_deref())
    }

    fn sent_at(&self, at: Option<&str>) -> Value {
        json!({ "conversationId": self.conversation, "sentAt": at })
    }
}

/// How often a message that's nowhere to be found is looked for, before it's handed back.
const MISSING_LIMIT: u32 = 3;

/// Sends outbox row `row`. `left`: what an earlier attempt left behind. Returns the
/// conversation it went to and when, `{"conversationId": …, "sentAt": …}`.
pub async fn send(state: &AppState, row: i64, account_id: i64, reply_to: Option<&str>, d: &Draft, left: Option<Handoff>) -> Result<Value> {
    if let Some(h) = left {
        if h.finished() {
            return resume(state, row, account_id, h).await;
        }
        // Half-built when the connection went or PeetMail quit: start over without it.
        if draft_sync::delete_remote(state, account_id, &h.draft).await? == Deleted::WasSent {
            return Ok(h.sent()); // from Outlook, or by an attempt that was told no
        }
        state.db.with(|c| set_handoff(c, row, None))?;
    }
    let (url, mut body) = draft_request(graph::base(), reply_to, d)?;
    if let Some(from) = crate::shared_mailboxes::from(state, account_id)? {
        let message = if d.kind == DraftKind::New { &mut body } else { &mut body["message"] };
        message["from"] = from;
    }
    let created = graph_call(state, account_id, Method::POST, &url, Some(&body), &[PREFER_IMMUTABLE]).await?;
    let h = Handoff::new(&created, true)?;
    state.db.with(|c| set_handoff(c, row, Some(&h)))?;
    let filled = async {
        fill(state, account_id, &message_url(&h.draft), d).await?;
        if d.approved.is_some() { as_approved(state, account_id, &message_url(&h.draft), d).await } else { Ok(()) }
    };
    if let Err(e) = filled.await {
        // Don't leave a half-built copy in Drafts. If that fails too, the next attempt does it.
        match draft_sync::delete_remote(state, account_id, &h.draft).await {
            // You sent it from Outlook while its files went up.
            Ok(Deleted::WasSent) => return Ok(h.sent()),
            Ok(Deleted::Gone) => state.db.with(|c| set_handoff(c, row, None))?,
            Err(e) => log::warn!("couldn't delete an unsent draft yet: {e}"),
        }
        return Err(e);
    }
    deliver(state, row, account_id, h).await
}

fn message_url(id: &str) -> String {
    format!("{}/me/messages/{id}", graph::base())
}

/// Asks Graph to send a finished draft, having noted that it was asked and what it held.
pub async fn deliver(state: &AppState, row: i64, account_id: i64, mut h: Handoff) -> Result<Value> {
    let asked_before = h.asked_at.clone();
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    if h.asked_at.is_none() {
        if h.asked_with.is_none() {
            h.asked_with = Some(contents(state, account_id, &h.draft).await?);
        }
        h.asked_at = Some(now.clone());
    }
    state.db.with(|c| set_handoff(c, row, Some(&h)))?;
    // An empty JSON body rather than none, so the POST carries a Content-Length.
    // Once: after a 503 that sent it all the same, asking again would get another answer. Nor
    // is a 429 waited out here: the draft may have been changed by the time it's asked again.
    match graph_call_again(state, account_id, Method::POST, &format!("{}/send", message_url(&h.draft)), Some(&json!({})), &[PREFER_IMMUTABLE], Again::Never).await {
        Ok(_) => Ok(h.sent_at(Some(&now))),
        // No answer (or a server error, or no such draft any more): Graph may have sent it.
        Err(e) if outcome_unknown(&e) => match whereabouts(state, account_id, &h).await {
            Ok(Whereabouts::Sent(at)) => Ok(h.sent_at(at.as_deref().or(h.asked_at.as_deref()))),
            // Asked about again before the next attempt.
            _ => Err(AppError::Other(format!("no answer on whether it was sent ({e})"))),
        },
        Err(e) => {
            // Turned down, so this time it hasn't gone. For good, unless it's only for now or an
            // earlier time isn't settled.
            h.asked_at = asked_before;
            if h.asked_at.is_none() && !matches!(e, AppError::Graph { status: 429, .. }) {
                h.asked_with = None;
            }
            state.db.with(|c| set_handoff(c, row, Some(&h)))?;
            Err(e)
        }
    }
}

/// An earlier attempt asked Graph to send it, and what came of that isn't known. Still a
/// draft: Graph may yet be about to send it, so it's asked again about this very draft.
pub async fn resume(state: &AppState, row: i64, account_id: i64, mut h: Handoff) -> Result<Value> {
    if let Some(sent) = settled(state, row, account_id, h.clone()).await? {
        return Ok(sent);
    }
    let now = contents(state, account_id, &h.draft).await?;
    if h.asked_with.as_ref().is_some_and(|then| *then != now) {
        // Someone's edits: not what you asked to send.
        h.changed = true;
        state.db.with(|c| set_handoff(c, row, Some(&h)))?;
        return Err(AppError::Graph { status: 409, message: "its draft was changed in Outlook before it had gone".into() });
    }
    deliver(state, row, account_id, h).await
}

/// A fingerprint of what a draft says, to whom, and its files.
async fn contents(state: &AppState, account_id: i64, draft: &str) -> Result<String> {
    let msg = message_url(draft);
    let files = known(attachments(state, account_id, &msg, "id,name,size").await)?;
    // Last: the files can take a while (a busy server), and who it goes to matters most.
    // Who it's from too, in a shared mailbox: there it's one of several you might send as.
    let shared = state.db.with(|c| crate::db::shared_address(c, account_id))?.is_some();
    let url = format!("{msg}?$select=subject,body,toRecipients,ccRecipients,bccRecipients{}", if shared { ",from" } else { "" });
    let message = known(graph_call(state, account_id, Method::GET, &url, None, &[PREFER_IMMUTABLE]).await)?;
    Ok(fingerprint(&message, &files))
}

/// Gone since it was last seen: not for good, as the next attempt finds out where to.
fn known<T>(answer: Result<T>) -> Result<T> {
    match answer {
        Err(AppError::Graph { status: 404, .. }) => Err(AppError::Other("the draft is no longer there".into())),
        other => other,
    }
}

/// All the attachments of the message at `msg`, with the fields in `select`.
pub async fn attachments(state: &AppState, account_id: i64, msg: &str, select: &str) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    let mut next = Some(format!("{msg}/attachments?$select={select}"));
    while let Some(url) = next {
        let mut page = graph_call(state, account_id, Method::GET, &url, None, &[PREFER_IMMUTABLE]).await?;
        out.append(page["value"].as_array_mut().unwrap_or(&mut Vec::new()));
        next = page["@odata.nextLink"].as_str().map(String::from);
    }
    Ok(out)
}

fn fingerprint(message: &Value, files: &[Value]) -> String {
    let people = |k: &str| -> Vec<String> {
        message[k].as_array().into_iter().flatten().map(|r| r["emailAddress"]["address"].as_str().unwrap_or_default().to_lowercase()).collect()
    };
    let mut files: Vec<String> = files.iter().map(|f| json!([f["id"], f["name"], f["size"]]).to_string()).collect();
    files.sort();
    let mut all = vec![message["subject"].clone(), message["body"]["content"].clone(), json!(people("toRecipients")), json!(people("ccRecipients")), json!(people("bccRecipients")), json!(files)];
    if let Some(from) = message["from"]["emailAddress"]["address"].as_str() {
        all.push(json!(from.to_lowercase()));
    }
    let all = Value::Array(all);
    STANDARD.encode(Sha256::digest(all.to_string().as_bytes()))
}

/// What came of asking Graph to send it: what a send answers if it went, None if it's still a
/// draft.
async fn settled(state: &AppState, row: i64, account_id: i64, mut h: Handoff) -> Result<Option<Value>> {
    match whereabouts(state, account_id, &h).await? {
        Whereabouts::Sent(at) => Ok(Some(h.sent_at(at.as_deref().or(h.asked_at.as_deref())))),
        Whereabouts::Draft => Ok(None),
        Whereabouts::Missing => {
            h.missing += 1;
            state.db.with(|c| set_handoff(c, row, Some(&h)))?;
            let message = "it's neither in Drafts nor in Sent".to_string();
            Err(if h.missing >= MISSING_LIMIT { AppError::Graph { status: 404, message } } else { AppError::Other(message) })
        }
    }
}

enum Whereabouts {
    Draft,
    /// And when, if the server says.
    Sent(Option<String>),
    /// No such message. That alone doesn't say it went: it may have been deleted unsent.
    Missing,
}

async fn whereabouts(state: &AppState, account_id: i64, h: &Handoff) -> Result<Whereabouts> {
    match graph_call(state, account_id, Method::GET, &format!("{}?$select=isDraft,sentDateTime", message_url(&h.draft)), None, &[PREFER_IMMUTABLE]).await {
        Ok(v) if v["isDraft"] == json!(false) => return Ok(Whereabouts::Sent(v["sentDateTime"].as_str().map(String::from))),
        Ok(_) => return Ok(Whereabouts::Draft),
        Err(AppError::Graph { status: 404, .. }) => {}
        Err(e) => return Err(e),
    }
    // In case its id did change: the sent copy has the draft's Message-ID.
    let Some(id) = &h.internet_message_id else { return Ok(Whereabouts::Missing) };
    let filter: String = url::form_urlencoded::byte_serialize(format!("internetMessageId eq '{}'", id.replace('\'', "''")).as_bytes()).collect();
    let url = format!("{}/me/messages?$filter={}&$select=id,isDraft,sentDateTime&$top=5", graph::base(), filter.replace('+', "%20"));
    let found = graph_call(state, account_id, Method::GET, &url, None, &[PREFER_IMMUTABLE]).await?;
    let sent = found["value"].as_array().into_iter().flatten().find(|m| m["isDraft"] == json!(false));
    Ok(sent.map_or(Whereabouts::Missing, |m| Whereabouts::Sent(m["sentDateTime"].as_str().map(String::from))))
}

/// Notes what a send has on the server (None: nothing any more).
fn set_handoff(conn: &Connection, row: i64, h: Option<&Handoff>) -> Result<()> {
    let json = h.map(serde_json::to_string).transpose()?;
    conn.execute("UPDATE outbox SET server_draft = ?2 WHERE id = ?1", params![row, json])?;
    Ok(())
}

pub fn handoff(conn: &Connection, row: i64) -> Result<Option<Handoff>> {
    let json: Option<String> = conn.query_row("SELECT server_draft FROM outbox WHERE id = ?1", [row], |r| r.get(0)).optional()?.flatten();
    Ok(json.map(|j| serde_json::from_str(&j)).transpose()?)
}

/// Drafts on the server that are sends on their way: a draft sync mustn't take one for a
/// draft of yours.
pub fn drafts_on_their_way(conn: &Connection, account_id: i64) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare(
        "SELECT json_extract(server_draft, '$.draft') FROM outbox
         WHERE account_id = ?1 AND server_draft IS NOT NULL AND json_extract(server_draft, '$.own') AND status IN ('pending', 'inflight')",
    )?;
    let ids = stmt.query_map([account_id], |r| r.get(0))?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

/// Takes out the forwarded attachments you removed, and adds the files.
async fn fill(state: &AppState, account_id: i64, msg: &str, d: &Draft) -> Result<()> {
    if d.kind == DraftKind::Forward && !d.dropped_attachments.is_empty() {
        for a in attachments(state, account_id, msg, "id,name,isInline").await? {
            let name = a["name"].as_str().unwrap_or_default();
            if !a["isInline"].as_bool().unwrap_or(false) && d.dropped_attachments.iter().any(|n| n == name)
                && let Some(aid) = a["id"].as_str() {
                graph_call(state, account_id, Method::DELETE, &format!("{msg}/attachments/{aid}"), None, &[PREFER_IMMUTABLE]).await?;
            }
        }
    }
    let content = pictures::content(d);
    for p in &content.pictures {
        add_picture(state, account_id, msg, p).await?;
    }
    for f in &content.files {
        add_file(state, account_id, msg, f).await?;
    }
    Ok(())
}

/// Outlook picks a reply's subject itself, and who it goes to when nobody is named. What the user
/// approved has to say all of that, and then it's looked at once more.
async fn as_approved(state: &AppState, account_id: i64, msg: &str, d: &Draft) -> Result<()> {
    let lists = [("toRecipients", &d.to), ("ccRecipients", &d.cc), ("bccRecipients", &d.bcc)];
    let mut fields = json!({ "subject": d.subject });
    for (key, list) in lists {
        fields[key] = recipients(list);
    }
    let now = graph_call(state, account_id, Method::PATCH, msg, Some(&fields), &[PREFER_IMMUTABLE]).await?;
    if now["subject"].as_str().unwrap_or_default().trim() != d.subject.trim() {
        return Err(not_as_approved("its subject"));
    }
    for (key, list) in lists {
        // By how many: Outlook can write somebody's main address for another of theirs.
        if now[key].as_array().map_or(0, Vec::len) > list.len() {
            return Err(not_as_approved("who it goes to"));
        }
    }
    let files = attachments(state, account_id, msg, "id,name,isInline").await?;
    d.files_as_approved(files.iter().filter(|a| !a["isInline"].as_bool().unwrap_or(false)).map(|a| a["name"].as_str().unwrap_or("attachment")))
}

/// Attaches one of the composer's files to the message at `msg`. Returns its id there, except
/// a big one's, which isn't said.
pub async fn add_file(state: &AppState, account_id: i64, msg: &str, f: &DraftFile) -> Result<Option<String>> {
    let data = state.db.with(|c| draft_files::for_send(c, f))?;
    attach(state, account_id, msg, &f.name, &f.mime, None, &data).await
}

/// Adds a picture its text shows to the message at `msg`. Returns what `add_file` does.
pub async fn add_picture(state: &AppState, account_id: i64, msg: &str, p: &Picture) -> Result<Option<String>> {
    attach(state, account_id, msg, &p.name, &p.mime, Some(&p.cid), &p.data(state)?).await
}

async fn attach(state: &AppState, account_id: i64, msg: &str, name: &str, mime: &str, cid: Option<&str>, data: &[u8]) -> Result<Option<String>> {
    if data.len() >= INLINE_LIMIT {
        return upload(state, account_id, msg, name, mime, cid, data).await.map(|_| None);
    }
    let body = file_attachment(name, mime, cid, data);
    let added = graph_call_again(state, account_id, Method::POST, &format!("{msg}/attachments"), Some(&body), &[PREFER_IMMUTABLE], Again::TurnedDown).await?;
    Ok(added["id"].as_str().map(String::from))
}

/// An error that leaves it unknown whether Graph acted on the request.
fn outcome_unknown(e: &AppError) -> bool {
    matches!(e, AppError::Http(_)) || matches!(e, AppError::Graph { status, .. } if *status >= 500 || *status == 404)
}

/// A big file through an upload session. The upload URL carries its own authorization, so
/// the chunks go without our token (Graph rejects them if it's there).
async fn upload(state: &AppState, account_id: i64, msg: &str, name: &str, mime: &str, cid: Option<&str>, data: &[u8]) -> Result<()> {
    let mut item = json!({ "AttachmentItem": { "attachmentType": "file", "name": name, "size": data.len(), "contentType": mime } });
    if let Some(cid) = cid {
        item["AttachmentItem"]["isInline"] = json!(true);
        item["AttachmentItem"]["contentId"] = json!(cid);
    }
    let session = graph_call(state, account_id, Method::POST, &format!("{msg}/attachments/createUploadSession"), Some(&item), &[]).await?;
    let url = session["uploadUrl"].as_str().ok_or_else(|| AppError::Other("Graph returned no upload URL".into()))?;
    for (start, end) in chunks(data.len()) {
        let res = state
            .http
            .put(url)
            .header("Content-Range", format!("bytes {start}-{end}/{}", data.len()))
            .body(data[start..=end].to_vec())
            .send()
            .await?;
        let status = res.status();
        if !status.is_success() {
            let v: Value = res.json().await.unwrap_or_default();
            let message = v["error"]["message"].as_str().unwrap_or("attachment upload failed").to_string();
            return Err(AppError::Graph { status: status.as_u16(), message });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(kind: DraftKind) -> Draft {
        Draft { kind, to: vec!["sam@x.com".into()], subject: "Plan".into(), body: "see attached".into(), ..Default::default() }
    }

    #[test]
    fn drafts_are_created_where_the_one_call_send_would_go() {
        let (url, body) = draft_request("https://g", None, &draft(DraftKind::New)).unwrap();
        assert_eq!(url, "https://g/me/messages");
        assert_eq!(body["subject"], "Plan");
        assert_eq!(body["toRecipients"][0]["emailAddress"]["address"], "sam@x.com");
        assert!(body["body"]["content"].as_str().unwrap().contains("see attached"));

        let (url, body) = draft_request("https://g", Some("R1"), &draft(DraftKind::ReplyAll)).unwrap();
        assert_eq!(url, "https://g/me/messages/R1/createReplyAll");
        assert!(body["comment"].as_str().unwrap().contains("see attached"));
        let (url, _) = draft_request("https://g", Some("R1"), &draft(DraftKind::Reply)).unwrap();
        assert_eq!(url, "https://g/me/messages/R1/createReply");
        let (url, body) = draft_request("https://g", Some("R1"), &draft(DraftKind::Forward)).unwrap();
        assert_eq!(url, "https://g/me/messages/R1/createForward");
        assert_eq!(body["message"]["toRecipients"][0]["emailAddress"]["address"], "sam@x.com");
    }

    #[test]
    fn small_files_go_inline_as_base64() {
        let b = file_attachment("a.txt", "text/plain", None, b"hi");
        assert!(b.get("isInline").is_none());
        let picture = file_attachment("a.png", "image/png", Some("a@peetmail"), b"hi");
        assert_eq!((&picture["isInline"], &picture["contentId"]), (&json!(true), &json!("a@peetmail")));
        assert_eq!(b["@odata.type"], "#microsoft.graph.fileAttachment");
        assert_eq!(b["contentBytes"], "aGk=");
        assert_eq!(b["name"], "a.txt");
    }

    #[test]
    fn a_draft_thats_on_its_way_or_was_changed_is_left_alone() {
        let made = Handoff { draft: "D".into(), own: true, ..Default::default() };
        assert!(made.is_ours() && !made.finished() && !made.hands_off());
        let asked = Handoff { asked_at: Some("2026-11-20T10:00:00Z".into()), asked_with: Some("x".into()), ..made.clone() };
        assert!(!asked.is_ours() && asked.finished() && asked.hands_off());
        // Turned down for now: it hasn't gone, and the same one is sent later, unless you take it back.
        let refused = Handoff { asked_at: None, ..asked.clone() };
        assert!(refused.is_ours() && refused.finished() && refused.hands_off());
        let changed = Handoff { changed: true, ..refused.clone() };
        assert!(!changed.is_ours() && changed.hands_off());
        assert!(!Handoff { own: false, ..made }.is_ours(), "a draft of yours");
    }

    #[test]
    fn a_drafts_fingerprint_follows_what_would_be_sent() {
        let message = |subject: &str, to: &str| json!({ "@odata.etag": subject.len(), "subject": subject, "body": { "content": "<p>Hi</p>" }, "toRecipients": [{ "emailAddress": { "name": to, "address": to } }] });
        let files = |list: &[(&str, i64)]| list.iter().map(|(id, size)| json!({ "id": id, "name": "plan.pdf", "size": size })).collect::<Vec<_>>();
        let was = fingerprint(&message("Plan", "sam@x.com"), &files(&[("a", 1), ("b", 2)]));
        assert_eq!(was, fingerprint(&message("Plan", "Sam@x.com"), &files(&[("b", 2), ("a", 1)])), "the same, told differently");
        for (m, f) in [
            (message("Plans", "sam@x.com"), files(&[("a", 1), ("b", 2)])),
            (message("Plan", "ann@x.com"), files(&[("a", 1), ("b", 2)])),
            (message("Plan", "sam@x.com"), files(&[("a", 1)])),
            (message("Plan", "sam@x.com"), files(&[("a", 1), ("c", 2)])), // replaced by one of the same name
        ] {
            assert_ne!(was, fingerprint(&m, &f));
        }
        let from = |who: &str| {
            let mut m = message("Plan", "sam@x.com");
            m["from"] = json!({ "emailAddress": { "address": who } });
            fingerprint(&m, &files(&[("a", 1), ("b", 2)]))
        };
        assert_eq!(from("support@x.com"), from("Support@x.com"));
        assert_ne!(from("support@x.com"), from("sales@x.com"), "in a shared mailbox, someone else's name on it");
    }

    #[test]
    fn uploads_go_in_chunks_of_320_kib_multiples() {
        assert_eq!(chunks(10), vec![(0, 9)]);
        let total = CHUNK * 2 + 5;
        assert_eq!(chunks(total), vec![(0, CHUNK - 1), (CHUNK, 2 * CHUNK - 1), (2 * CHUNK, total - 1)]);
    }
}
