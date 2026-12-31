//! People in a message or a chat, by id until somebody looks. A service can hand over a
//! message long before it says what the sender is called, and contacts get renamed. So what's
//! stored has a token where a name goes, and the store fills it in on the way out.

use std::sync::LazyLock;

use regex::{Captures, Regex};

use super::model::{title, Chat, Message};

const OPEN: char = '\u{2}';
const CLOSE: char = '\u{3}';

static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new("\u{2}([^\u{3}]*)\u{3}").expect("regex"));

/// Stands for somebody's name.
pub fn token(id: &str) -> String {
    format!("{OPEN}{id}{CLOSE}")
}

/// Text from outside, unable to pass for a token.
pub fn plain(text: &str) -> String {
    text.replace([OPEN, CLOSE], "")
}

/// Text without its tokens, for searching.
pub fn without(text: &str) -> String {
    TOKEN.replace_all(text, "").into_owned()
}

fn fill(text: &mut String, name: &mut impl FnMut(&str) -> String) {
    if text.contains(OPEN) {
        *text = TOKEN.replace_all(text, |c: &Captures| name(&c[1])).into_owned();
    }
}

/// `name` says what an id is called.
pub fn fill_message(m: &mut Message, mut name: impl FnMut(&str) -> String) {
    fill(&mut m.html, &mut |id| ammonia::clean_text(&name(id)).replace("&#32;", " "));
    fill(&mut m.from_name, &mut name);
    if let Some(event) = &mut m.event {
        fill(event, &mut name);
    }
    for q in &mut m.quotes {
        fill(&mut q.from, &mut name);
        fill(&mut q.preview, &mut name);
    }
}

/// A group without a name of its own goes by who's in it.
pub fn fill_chat(c: &mut Chat, mut name: impl FnMut(&str) -> String) {
    for p in &mut c.members {
        fill(&mut p.name, &mut name);
    }
    fill(&mut c.title, &mut name);
    if c.title.is_empty() {
        c.title = if c.members.is_empty() { "Group".into() } else { title(&c.members) };
    }
    fill(&mut c.preview, &mut name);
    if let Some(from) = &mut c.preview_from {
        fill(from, &mut name);
    }
}

/// What somebody is called when nobody has said: their number, if we know it.
pub fn unknown(id: &str) -> String {
    match id.split_once('@') {
        Some((number, "s.whatsapp.net")) => format!("+{number}"),
        // A group, which goes by who's in it.
        Some((_, "g.us" | "group")) => String::new(),
        Some((_, "signal" | "pni")) => "Someone on Signal".into(),
        _ => "Unknown number".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_filled_in_and_cant_bring_markup() {
        let mut m: Message = serde_json::from_value(serde_json::json!({
            "id": "1", "fromId": null, "fromName": token("a"), "mine": false, "createdAt": "", "edited": false, "deleted": false,
            "html": format!("hi <at>{}</at>", token("b")), "editText": null, "event": format!("{} left", token("b")),
            "quotes": [{ "messageId": "0", "from": token("a"), "preview": "x" }], "attachments": [], "reactions": [],
        }))
        .unwrap();
        fill_message(&mut m, |id| if id == "a" { "Sam".into() } else { "<b>Kim</b>".into() });
        assert_eq!((m.from_name.as_str(), m.quotes[0].from.as_str()), ("Sam", "Sam"));
        assert_eq!(m.event.as_deref(), Some("<b>Kim</b> left"));
        assert!(m.html.starts_with("hi <at>&lt;b&gt;Kim"), "{}", m.html);
        assert_eq!(without(&format!("a {} b", token("x"))), "a  b");
        assert_eq!(plain(&token("x")), "x");
    }
}
