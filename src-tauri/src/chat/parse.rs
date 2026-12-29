//! Graph's Teams resources (chat, chatMessage, user) as the shapes the chat window uses.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::html;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Person {
    /// Entra object id. None for people Teams won't identify (some external guests).
    pub id: Option<String>,
    pub name: String,
    pub email: Option<String>,
    /// A guest in this organisation: Graph wants them added to chats as one.
    #[serde(default)]
    pub guest: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chat {
    pub id: String,
    /// "oneOnOne", "group" or "meeting".
    pub kind: String,
    pub title: String,
    /// Everyone else in it.
    pub members: Vec<Person>,
    /// My tenant in this chat, which marking it read asks for.
    pub tenant_id: Option<String>,
    pub preview: String,
    pub preview_from: Option<String>,
    pub preview_mine: bool,
    /// The last thing in it is an event, not something anyone wrote.
    pub preview_event: bool,
    pub last_at: String,
    pub unread: bool,
    /// Put away until somebody writes in it again. PeetMail's own idea (store.rs): Teams
    /// knows nothing of it.
    pub done: bool,
    /// Snoozed: done only until then. Stays after it's due, to say when it came back.
    #[serde(default)]
    pub wake_at: Option<i64>,
    /// Read through this message.
    #[serde(default)]
    pub read_at: Option<i64>,
    /// No notifications. PeetMail's own, like `done`.
    #[serde(default)]
    pub muted: bool,
    pub web_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: String,
    pub from_id: Option<String>,
    pub from_name: String,
    pub mine: bool,
    pub created_at: String,
    pub edited: bool,
    pub deleted: bool,
    /// Sanitized (html.rs).
    pub html: String,
    /// What the edit box starts with; None when editing here would lose something.
    pub edit_text: Option<String>,
    /// Something that happened rather than something said ("Sam added Priya").
    pub event: Option<String>,
    pub quotes: Vec<Quote>,
    pub attachments: Vec<Attachment>,
    pub reactions: Vec<Reaction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Quote {
    pub message_id: String,
    pub from: String,
    pub preview: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub name: String,
    /// Opens in the browser (SharePoint, OneDrive); None for cards.
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reaction {
    pub emoji: String,
    pub names: Vec<String>,
    pub count: usize,
    pub mine: bool,
}

/// A page of a list, and the link to the next one.
#[derive(Debug, Clone, PartialEq)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next: Option<String>,
}

fn string(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(String::from)
}

fn time(v: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(v.as_str()?).ok().map(|d| d.with_timezone(&Utc))
}

/// Milliseconds since 1970.
pub fn millis(iso: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(iso).ok().map(|d| d.timestamp_millis())
}

/// The latest change among raw messages, as Graph wrote it.
pub fn last_change(v: &Value) -> Option<String> {
    let changes = v["value"].as_array().into_iter().flatten().filter_map(|m| string(&m["lastModifiedDateTime"]));
    changes.max_by_key(|t| millis(t))
}

/// The chats of a page that are hidden in Teams.
pub fn hidden(v: &Value) -> Vec<String> {
    v["value"].as_array().into_iter().flatten().filter(|c| c["viewpoint"]["isHidden"].as_bool() == Some(true)).filter_map(|c| string(&c["id"])).collect()
}

/// What a message being sent will look like in the list of chats.
pub fn sent_preview(text: &str) -> String {
    let text: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect();
    if text.is_empty() { "Picture".into() } else { text }
}

pub fn page<T>(v: &Value, item: impl Fn(&Value) -> Option<T>) -> Page<T> {
    Page { items: v["value"].as_array().into_iter().flatten().filter_map(item).collect(), next: string(&v["@odata.nextLink"]) }
}

/// Who a message is from: a person, else the app or bot that posted it.
fn sender(from: &Value) -> (Option<String>, Option<String>) {
    if from["user"].is_object() {
        (string(&from["user"]["id"]), string(&from["user"]["displayName"]))
    } else {
        (None, string(&from["application"]["displayName"]))
    }
}

/// None for a chat hidden in Teams.
pub fn chat(v: &Value, me: &str) -> Option<Chat> {
    if v["viewpoint"]["isHidden"].as_bool() == Some(true) {
        return None;
    }
    let id = string(&v["id"])?;
    let mut tenant_id = string(&v["tenantId"]);
    let mut members = Vec::new();
    for m in v["members"].as_array().into_iter().flatten() {
        let user = string(&m["userId"]);
        if user.as_deref() == Some(me) {
            tenant_id = string(&m["tenantId"]).or(tenant_id);
            continue;
        }
        let email = string(&m["email"]);
        let name = string(&m["displayName"]).or_else(|| email.clone()).unwrap_or_else(|| "Someone".into());
        let guest = m["roles"].as_array().is_some_and(|r| r.iter().any(|r| r == "guest"));
        members.push(Person { id: user, name, email, guest });
    }
    let last = &v["lastMessagePreview"];
    let (from_id, from_name) = sender(&last["from"]);
    let preview_mine = from_id.as_deref() == Some(me);
    let kind = v["chatType"].as_str().unwrap_or("group").to_string();
    let is_event = last["messageType"].as_str().is_some_and(|t| t != "message");
    let preview = if last["isDeleted"].as_bool() == Some(true) {
        "Message deleted".into()
    } else if is_event {
        event(&last["eventDetail"])
    } else if last.is_object() {
        body_preview(&last["body"])
    } else {
        String::new()
    };
    // No viewpoint says nothing about reading, so nothing is marked.
    let unread = !preview_mine
        && !is_event
        && match (time(&last["createdDateTime"]), time(&v["viewpoint"]["lastMessageReadDateTime"])) {
            (Some(at), Some(read)) => at > read,
            _ => false,
        };
    Some(Chat {
        title: string(&v["topic"]).unwrap_or_else(|| title(&members)),
        members,
        tenant_id,
        preview,
        preview_from: from_name,
        preview_mine,
        preview_event: is_event,
        done: false,
        wake_at: None,
        read_at: time(&v["viewpoint"]["lastMessageReadDateTime"]).map(|t| t.timestamp_millis()),
        muted: false,
        last_at: string(&last["createdDateTime"]).or_else(|| string(&v["lastUpdatedDateTime"])).or_else(|| string(&v["createdDateTime"]))?,
        unread,
        web_url: string(&v["webUrl"]),
        id,
        kind,
    })
}

/// A chat without a name goes by who's in it.
pub fn title(members: &[Person]) -> String {
    match members {
        [] => "Just you".into(),
        [one] => one.name.clone(),
        many => {
            let first = |p: &Person| p.name.split_whitespace().next().unwrap_or(&p.name).to_string();
            let shown: Vec<String> = many.iter().take(4).map(first).collect();
            let more = many.len() - shown.len();
            if more > 0 { format!("{} +{more}", shown.join(", ")) } else { shown.join(", ") }
        }
    }
}

fn body_preview(body: &Value) -> String {
    let content = body["content"].as_str().unwrap_or_default();
    let is_html = body["contentType"].as_str() == Some("html");
    let clean = html::incoming(content, is_html, &[]);
    let text: String = crate::sanitize::html_to_text(&clean).chars().take(200).collect();
    match text.trim() {
        "" if clean.contains("<img") => "Picture".into(),
        "" if content.contains("<attachment") => "Attachment".into(),
        t => t.to_string(),
    }
}

pub fn message(v: &Value, me: &str) -> Option<Message> {
    let id = string(&v["id"])?;
    let deleted = !v["deletedDateTime"].is_null();
    let is_event = v["messageType"].as_str().is_some_and(|t| t != "message");
    let (from_id, from_name) = sender(&v["from"]);
    let mine = from_id.as_deref() == Some(me);
    let content = v["body"]["content"].as_str().unwrap_or_default();
    let is_html = v["body"]["contentType"].as_str() == Some("html");
    let mut quotes = Vec::new();
    let mut attachments = Vec::new();
    for a in v["attachments"].as_array().into_iter().flatten() {
        match a["contentType"].as_str().unwrap_or_default() {
            "messageReference" => {
                // Its content is JSON inside a string.
                let r: Value = a["content"].as_str().and_then(|c| serde_json::from_str(c).ok()).unwrap_or_default();
                quotes.push(Quote {
                    message_id: string(&r["messageId"]).or_else(|| string(&a["id"])).unwrap_or_default(),
                    from: sender(&r["messageSender"]).1.unwrap_or_else(|| "Someone".into()),
                    preview: string(&r["messagePreview"]).unwrap_or_default(),
                });
            }
            kind => {
                let card = kind.contains(".card.");
                attachments.push(Attachment {
                    name: string(&a["name"]).unwrap_or_else(|| if card { "Card (open in Teams to see it)".into() } else { "Attachment".into() }),
                    url: string(&a["contentUrl"]).filter(|_| !card),
                });
            }
        }
    }
    let plain = quotes.is_empty() && attachments.is_empty();
    Some(Message {
        id,
        mine,
        from_id,
        from_name: from_name.unwrap_or_else(|| "Someone".into()),
        created_at: string(&v["createdDateTime"])?,
        edited: !v["lastEditedDateTime"].is_null(),
        deleted,
        html: if deleted || is_event { String::new() } else { html::incoming(content, is_html, &my_mentions(v, me)) },
        edit_text: if mine && !deleted && plain { html::editable_text(content, is_html) } else { None },
        event: is_event.then(|| event(&v["eventDetail"])),
        quotes,
        attachments,
        reactions: reactions(&v["reactions"], me),
    })
}

/// The ids of the @names in a message that are me. Teams gives each word of a name its own.
fn my_mentions(v: &Value, me: &str) -> Vec<String> {
    let mine = |m: &&Value| m["mentioned"]["user"]["id"].as_str() == Some(me);
    v["mentions"].as_array().into_iter().flatten().filter(mine).map(|m| m["id"].to_string()).collect()
}

/// What searching finds a message by: its words and the names of its files.
pub fn search_text(m: &Message) -> String {
    if m.deleted {
        return String::new();
    }
    let words = crate::sanitize::html_to_text(&m.html);
    let all = std::iter::once(words.as_str()).chain(m.attachments.iter().map(|a| a.name.as_str()));
    all.flat_map(str::split_whitespace).collect::<Vec<_>>().join(" ")
}

/// Older reactions have names; newer ones are the emoji itself.
fn emoji(kind: &str) -> &str {
    match kind {
        "like" => "👍",
        "heart" => "❤️",
        "laugh" => "😆",
        "surprised" => "😮",
        "sad" => "😢",
        "angry" => "😡",
        other => other,
    }
}

/// Puts one of my reactions on or takes it off, as the page did before Teams said so.
pub fn react(list: &mut Vec<Reaction>, emoji: &str, on: bool) {
    match list.iter().position(|r| r.emoji == emoji) {
        Some(i) if list[i].mine != on => {
            list[i].mine = on;
            list[i].count = if on { list[i].count + 1 } else { list[i].count.saturating_sub(1) };
            if list[i].count == 0 {
                list.remove(i);
            }
        }
        None if on => list.push(Reaction { emoji: emoji.into(), names: vec!["You".into()], count: 1, mine: true }),
        _ => {}
    }
}

fn reactions(v: &Value, me: &str) -> Vec<Reaction> {
    let mut out: Vec<Reaction> = Vec::new();
    for r in v.as_array().into_iter().flatten() {
        let kind = r["reactionType"].as_str().unwrap_or_default();
        // An organisation's own emoji is a picture: its name stands in for it.
        let shown = if kind == "custom" { r["displayName"].as_str().unwrap_or("custom") } else { emoji(kind) };
        let (id, name) = sender(&r["user"]);
        let i = out.iter().position(|o| o.emoji == shown).unwrap_or_else(|| {
            out.push(Reaction { emoji: shown.into(), names: vec![], count: 0, mine: false });
            out.len() - 1
        });
        out[i].count += 1;
        out[i].mine |= id.as_deref() == Some(me);
        out[i].names.extend(name);
    }
    out
}

/// What happened, in words, from an eventMessageDetail.
fn event(v: &Value) -> String {
    let who = sender(&v["initiator"]).1.unwrap_or_else(|| "Someone".into());
    // Teams often leaves names out here.
    let people = || {
        let names: Vec<String> = v["members"].as_array().into_iter().flatten().filter_map(|m| string(&m["displayName"])).collect();
        match (names.is_empty(), v["members"].as_array().map_or(0, Vec::len)) {
            (false, _) => names.join(", "),
            (true, 0 | 1) => "someone".into(),
            (true, n) => format!("{n} people"),
        }
    };
    let kind = v["@odata.type"].as_str().unwrap_or_default().trim_start_matches("#microsoft.graph.").trim_end_matches("EventMessageDetail");
    match kind {
        "membersAdded" => format!("{who} added {}", people()),
        "membersDeleted" => format!("{who} removed {}", people()),
        "membersJoined" => format!("{} joined", people()),
        "membersLeft" => format!("{} left", people()),
        "chatRenamed" => match string(&v["chatDisplayName"]) {
            Some(name) => format!("{who} renamed the chat to {name}"),
            None => format!("{who} removed the chat's name"),
        },
        "callStarted" => format!("{who} started a call"),
        "callEnded" => "Call ended".into(),
        "callRecording" => "Call recording".into(),
        "callTranscript" => "Call transcript".into(),
        "messagePinned" => format!("{who} pinned a message"),
        "messageUnpinned" => format!("{who} unpinned a message"),
        _ => "Chat updated".into(),
    }
}

pub fn user(v: &Value) -> Option<Person> {
    let id = string(&v["id"])?;
    let upn = string(&v["userPrincipalName"]);
    let guest = upn.as_deref().is_some_and(|u| u.contains("#EXT#"));
    let email = string(&v["mail"]).or(upn);
    Some(Person { name: string(&v["displayName"]).or_else(|| email.clone())?, id: Some(id), email, guest })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ME: &str = "me-id";

    fn a_chat() -> Value {
        json!({
            "id": "19:a@thread.v2", "topic": null, "chatType": "oneOnOne", "tenantId": "chat-tenant", "createdDateTime": "2026-01-01T00:00:00Z",
            "viewpoint": { "isHidden": false, "lastMessageReadDateTime": "2026-12-01T10:00:00Z" },
            "members": [
                { "userId": ME, "displayName": "Boris", "tenantId": "my-tenant", "roles": ["owner"] },
                { "userId": "sam-id", "displayName": "Sam Carter", "email": "sam@contoso.com", "roles": ["owner"] },
            ],
            "lastMessagePreview": {
                "createdDateTime": "2026-12-01T10:00:00.5Z", "isDeleted": false, "messageType": "message",
                "body": { "contentType": "html", "content": "<p>Lunch &amp; <b>learn</b>?</p>" },
                "from": { "user": { "id": "sam-id", "displayName": "Sam Carter" } },
            },
        })
    }

    #[test]
    fn a_chat_is_named_after_the_others_and_unread_when_newer_than_the_read_mark() {
        let c = chat(&a_chat(), ME).unwrap();
        assert_eq!((c.title.as_str(), c.preview.as_str(), c.unread), ("Sam Carter", "Lunch & learn?", true));
        assert_eq!(c.members.len(), 1);
        assert_eq!(c.tenant_id.as_deref(), Some("my-tenant"));
    }

    #[test]
    fn read_mine_or_unknown_is_not_unread_and_hidden_chats_are_left_out() {
        let mut read = a_chat();
        read["viewpoint"]["lastMessageReadDateTime"] = json!("2026-12-01T10:00:01Z");
        assert!(!chat(&read, ME).unwrap().unread);
        let mut mine = a_chat();
        mine["lastMessagePreview"]["from"]["user"]["id"] = json!(ME);
        assert!(!chat(&mine, ME).unwrap().unread);
        let mut unknown = a_chat();
        unknown["viewpoint"] = json!(null);
        assert!(!chat(&unknown, ME).unwrap().unread);
        let mut hidden = a_chat();
        hidden["viewpoint"]["isHidden"] = json!(true);
        assert_eq!(chat(&hidden, ME), None);
    }

    #[test]
    fn a_chat_nobody_wrote_in_still_lists() {
        let mut empty = a_chat();
        empty["lastMessagePreview"] = json!(null);
        let c = chat(&empty, ME).unwrap();
        assert_eq!((c.preview.as_str(), c.last_at.as_str(), c.unread), ("", "2026-01-01T00:00:00Z", false));
    }

    #[test]
    fn group_titles_use_first_names_and_count_the_rest() {
        let p = |n: &str| Person { id: None, name: n.into(), email: None, guest: false };
        assert_eq!(title(&[p("Sam Carter"), p("Priya Nair")]), "Sam, Priya");
        assert_eq!(title(&["A x", "B x", "C x", "D x", "E x", "F x"].map(p)), "A, B, C, D +2");
        assert_eq!(title(&[]), "Just you");
    }

    #[test]
    fn a_message_with_a_quote_a_file_and_reactions() {
        let m = message(
            &json!({
                "id": "2", "messageType": "message", "createdDateTime": "2026-12-01T10:00:00Z", "lastEditedDateTime": "2026-12-01T10:01:00Z", "deletedDateTime": null,
                "from": { "user": { "id": ME, "displayName": "Boris" } },
                "body": { "contentType": "html", "content": "<attachment id=\"1\"></attachment><p><at id=\"0\">Boris</at> and <at id=\"1\">Sam</at></p>" },
                "attachments": [
                    { "id": "1", "contentType": "messageReference", "content": "{\"messageId\":\"1\",\"messagePreview\":\"Ship it?\",\"messageSender\":{\"user\":{\"id\":\"sam-id\",\"displayName\":\"Sam\"}}}" },
                    { "id": "f", "contentType": "reference", "name": "Plan.docx", "contentUrl": "https://contoso.sharepoint.com/Plan.docx" },
                ],
                "mentions": [{ "id": 0, "mentioned": { "user": { "id": ME } } }, { "id": 1, "mentioned": { "user": { "id": "sam-id" } } }],
                "reactions": [
                    { "reactionType": "like", "user": { "user": { "id": "sam-id", "displayName": "Sam" } } },
                    { "reactionType": "👍", "user": { "user": { "id": ME, "displayName": null } } },
                    { "reactionType": "🎉", "user": { "user": { "id": "sam-id", "displayName": "Sam" } } },
                ],
            }),
            ME,
        )
        .unwrap();
        assert!(m.mine && m.edited && !m.deleted);
        assert_eq!(m.html, "<p><at data-me=\"\">Boris</at> and <at>Sam</at></p>");
        assert_eq!(m.edit_text, None, "editing here would drop the quote and the file");
        assert_eq!(m.quotes, vec![Quote { message_id: "1".into(), from: "Sam".into(), preview: "Ship it?".into() }]);
        assert_eq!(m.attachments[0].url.as_deref(), Some("https://contoso.sharepoint.com/Plan.docx"));
        assert_eq!(m.reactions.iter().map(|r| (r.emoji.as_str(), r.count, r.mine)).collect::<Vec<_>>(), vec![("👍", 2, true), ("🎉", 1, false)]);
    }

    #[test]
    fn deleted_messages_keep_nothing_and_events_read_as_sentences() {
        let deleted = message(&json!({ "id": "1", "createdDateTime": "2026-12-01T10:00:00Z", "deletedDateTime": "2026-12-01T10:05:00Z", "messageType": "message", "from": { "user": { "id": ME } }, "body": { "contentType": "html", "content": "<p>secret</p>" } }), ME).unwrap();
        assert!(deleted.deleted && deleted.html.is_empty() && deleted.edit_text.is_none());
        let ev = |detail: Value| message(&json!({ "id": "1", "createdDateTime": "2026-12-01T10:00:00Z", "messageType": "systemEventMessage", "from": null, "eventDetail": detail }), ME).unwrap().event.unwrap();
        assert_eq!(ev(json!({ "@odata.type": "#microsoft.graph.membersAddedEventMessageDetail", "initiator": { "user": { "displayName": "Sam" } }, "members": [{ "displayName": "Priya" }] })), "Sam added Priya");
        assert_eq!(ev(json!({ "@odata.type": "#microsoft.graph.membersAddedEventMessageDetail", "members": [{ "displayName": null }, { "displayName": null }] })), "Someone added 2 people");
        assert_eq!(ev(json!({ "@odata.type": "#microsoft.graph.somethingNewEventMessageDetail" })), "Chat updated");
    }

    #[test]
    fn my_reaction_goes_on_and_off_once() {
        let mut list = vec![Reaction { emoji: "👍".into(), names: vec!["Sam".into()], count: 1, mine: false }];
        react(&mut list, "👍", true);
        react(&mut list, "👍", true);
        react(&mut list, "🎉", true);
        assert_eq!(list.iter().map(|r| (r.count, r.mine)).collect::<Vec<_>>(), [(2, true), (1, true)]);
        react(&mut list, "👍", false);
        react(&mut list, "🎉", false);
        react(&mut list, "🎉", false);
        assert_eq!(list.iter().map(|r| (r.count, r.mine)).collect::<Vec<_>>(), [(1, false)]);
    }

    #[test]
    fn the_last_change_is_by_time_not_by_text() {
        let v = json!({ "value": [{ "lastModifiedDateTime": "2026-12-01T10:00:00Z" }, { "lastModifiedDateTime": "2026-12-01T10:00:00.5Z" }, {}] });
        assert_eq!(last_change(&v).as_deref(), Some("2026-12-01T10:00:00.5Z"));
        assert_eq!(last_change(&json!({ "value": [] })), None);
    }

    #[test]
    fn users_say_whether_they_are_guests() {
        let guest = user(&json!({ "id": "1", "displayName": "Ann", "mail": "ann@out.example", "userPrincipalName": "ann_out.example#EXT#@contoso.com" })).unwrap();
        assert!(guest.guest);
        assert_eq!(guest.email.as_deref(), Some("ann@out.example"));
        assert!(!user(&json!({ "id": "1", "displayName": "Sam", "mail": null, "userPrincipalName": "sam@contoso.com" })).unwrap().guest);
    }
}
