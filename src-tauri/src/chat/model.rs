//! Chats and messages as the window and the store know them, whatever service they come from.

use chrono::DateTime;
use serde::{Deserialize, Serialize};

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
    /// Sanitized (teams/html.rs).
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
    /// The service keeps it with the message: PeetMail fetches it and opens it (`chat_file`).
    #[serde(default)]
    pub kept: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reaction {
    pub emoji: String,
    pub names: Vec<String>,
    pub count: usize,
    pub mine: bool,
}

/// Somebody named with @ in a message being sent.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mention {
    pub id: String,
    pub name: String,
}

/// A pasted picture.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Image {
    pub content_type: String,
    /// Base64.
    pub data: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Outgoing {
    pub text: String,
    #[serde(default)]
    pub mentions: Vec<Mention>,
    #[serde(default)]
    pub images: Vec<Image>,
    /// The message this answers, shown quoted above it.
    pub quote: Option<Quote>,
}

/// What an edited message shows now.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Edited {
    pub html: String,
    pub edit_text: Option<String>,
}

/// Milliseconds since 1970.
pub fn millis(iso: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(iso).ok().map(|d| d.timestamp_millis())
}

/// What a message being sent will look like in the list of chats.
pub fn sent_preview(text: &str) -> String {
    let text: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect();
    if text.is_empty() { "Picture".into() } else { text }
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

/// What searching finds a message by: its words and the names of its files.
pub fn search_text(m: &Message) -> String {
    if m.deleted {
        return String::new();
    }
    let words = crate::sanitize::html_to_text(&m.html);
    let all = std::iter::once(words.as_str()).chain(m.attachments.iter().map(|a| a.name.as_str()));
    all.flat_map(str::split_whitespace).collect::<Vec<_>>().join(" ")
}

/// Puts one of my reactions on or takes it off, as the page did before the service said so.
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
