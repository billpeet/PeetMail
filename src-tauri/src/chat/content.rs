//! What a message is made of, for services that say things their own way (whatsapp/parse.rs,
//! signal/parse.rs). It goes straight into the chat window's page, so whatever comes from
//! outside goes through `escape`.

use std::sync::LazyLock;

use super::model::{Attachment, Message, Quote};
use super::names::{plain, token};

#[derive(Debug, Default, PartialEq)]
pub struct Content {
    pub html: String,
    pub event: Option<String>,
    pub quotes: Vec<Quote>,
    pub attachments: Vec<Attachment>,
    /// What was typed, when there's nothing else to it.
    pub typed: Option<String>,
}

impl Content {
    pub fn note(text: &str) -> Self {
        Self { html: format!("<em>{text}</em>"), ..Self::default() }
    }
}

pub fn event(text: String) -> Content {
    Content { event: Some(text), ..Content::default() }
}

/// `(0:12)`, or nothing when it isn't known.
pub fn length(seconds: Option<u32>) -> String {
    seconds.filter(|s| *s > 0).map(|s| format!(" ({}:{:02})", s / 60, s % 60)).unwrap_or_default()
}

/// The page asks for the picture itself (`chat_image`) and keeps room for it.
pub fn picture(url: &str, width: Option<u32>, height: Option<u32>, most: u32) -> String {
    let size = match (width, height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => {
            let scale = (f64::from(most) / f64::from(w.max(h))).min(1.0);
            format!(r#" width="{:.0}" height="{:.0}""#, f64::from(w) * scale, f64::from(h) * scale)
        }
        _ => String::new(),
    };
    format!(r#"<img data-hosted="{}"{size}>"#, escape(url))
}

pub fn place(lat: f64, lon: f64, name: &str) -> String {
    format!(r#"📍 <a href="https://www.google.com/maps/search/?api=1&amp;query={lat},{lon}" rel="noopener noreferrer">{}</a>"#, escape(name))
}

/// What somebody hid isn't given away before it's looked at. No span is ever inside another.
pub fn concealed(html: &str) -> std::borrow::Cow<'_, str> {
    static HIDDEN: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r#"<span data-spoiler="">.*?</span>"#).expect("regex"));
    HIDDEN.replace_all(html, "■■■■")
}

/// A line for the list of chats, a notification or a quote.
pub fn summary(c: &Content) -> String {
    let words = c.event.clone().unwrap_or_else(|| crate::sanitize::html_to_text(&concealed(&c.html)));
    let text: String = words.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = match (text.is_empty(), c.attachments.first()) {
        (true, Some(a)) => a.name.clone(),
        (true, None) if c.html.contains("<img") => "Picture".into(),
        _ => text,
    };
    clip(&text, 200)
}

/// The first characters, but never half a name token.
fn clip(text: &str, most: usize) -> String {
    let short: String = text.chars().take(most).collect();
    match (short.rfind('\u{2}'), short.rfind('\u{3}')) {
        (Some(open), close) if close.is_none_or(|c| c < open) => short[..open].to_string(),
        _ => short,
    }
}

/// The parts put together as the message the window gets.
pub fn message(c: Content, id: String, from: &str, mine: bool, at_ms: i64) -> Message {
    let quoted = !c.quotes.is_empty();
    Message {
        id,
        from_id: Some(from.to_string()),
        from_name: token(from),
        mine,
        created_at: iso(at_ms),
        edited: false,
        deleted: false,
        html: c.html,
        // The edit replaces the whole message, quote and all.
        edit_text: c.typed.filter(|_| mine && !quoted),
        event: c.event,
        quotes: c.quotes,
        attachments: c.attachments,
        reactions: vec![],
    }
}

pub fn iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).unwrap_or_default().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn escape(text: &str) -> String {
    plain(text).replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_somebody_hid_isnt_in_the_list_or_a_notification() {
        let c = Content { html: r#"It was <span data-spoiler="">the <strong>butler</strong></span>, <span data-spoiler="">really</span>"#.into(), ..Content::default() };
        assert_eq!(summary(&c), "It was ■■■■, ■■■■");
    }

    #[test]
    fn a_long_line_is_never_cut_inside_a_name() {
        let text = format!("{} {}", "x".repeat(195), token("61400000001@s.whatsapp.net"));
        assert_eq!(clip(&text, 200), format!("{} ", "x".repeat(195)));
    }
}
