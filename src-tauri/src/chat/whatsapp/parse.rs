//! WhatsApp's messages (protobuf) as ours. What it says goes straight into the chat window's
//! page, so everything here comes out escaped, with only the markup this file puts in.

use std::sync::LazyLock;

use whatsapp_rust::wacore::proto_helpers::MessageExt;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::wacore_binary::JidExt;
use whatsapp_rust::Jid;

use crate::chat::model::{Attachment, Message, Quote};
use crate::chat::names::{plain, token};

/// Pictures in messages: `whatsapp:<chat>/<message>`.
pub const PICTURE: &str = "whatsapp:";

pub const VIEW_ONCE: &str = "Something to view once. Open WhatsApp on your phone to see it.";
/// The longest text WhatsApp sends. More than that isn't from a person.
const LONGEST: usize = 65_536;
const MENTIONS: usize = 1024;

/// Me, by the two ids WhatsApp has for everybody.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Me {
    pub pn: String,
    pub lid: Option<String>,
}

impl Me {
    pub fn is(&self, id: &str) -> bool {
        id == self.pn || self.lid.as_deref() == Some(id)
    }
}

/// An id without the device it's on; None for what isn't a person or a group.
pub fn bare(jid: &str) -> Option<String> {
    jid.parse::<Jid>().ok().and_then(|j| bare_jid(&j))
}

pub fn bare_jid(jid: &Jid) -> Option<String> {
    (jid.is_pn() || jid.is_lid() || jid.is_group()).then(|| jid.to_non_ad_string())
}

/// A chat PeetMail shows: with a person or in a group. Status updates, channels and broadcast
/// lists aren't.
pub fn is_chat(jid: &Jid) -> bool {
    !jid.is_status_broadcast() && (jid.is_pn() || jid.is_lid() || jid.is_group())
}

/// What a message turned out to be.
#[derive(Debug, PartialEq)]
pub enum Said {
    /// Something to show.
    Content(Box<Content>),
    /// The message with this id says something else now.
    Edit { id: String, message: Box<wa::Message> },
    /// The message with this id is gone, for everyone.
    Revoke { id: String },
    /// An empty emoji takes the reaction off.
    /// `at`: when, in milliseconds, by the clock of whoever did.
    React { id: String, emoji: String, at: Option<i64> },
    /// New messages in this chat disappear after so many seconds; 0 is never.
    Vanish(u32),
    /// Between devices, or of no use here.
    Nothing,
}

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

/// `at` is where the message is, for its picture: `<chat>/<message>`.
pub fn read(m: &wa::Message, at: &str, me: &Me) -> Said {
    use wa::message::protocol_message::Type;
    let base = m.get_base_message();
    if let Some(p) = base.protocol_message.as_option() {
        let id = p.key.as_option().and_then(|k| k.id.clone());
        return match (p.r#type.unwrap_or(Type::REVOKE), id) {
            (Type::REVOKE, Some(id)) => Said::Revoke { id },
            (Type::MESSAGE_EDIT, Some(id)) => match p.edited_message.as_option() {
                Some(new) => Said::Edit { id, message: Box::new(new.clone()) },
                None => Said::Nothing,
            },
            (Type::EPHEMERAL_SETTING, _) => Said::Vanish(p.ephemeral_expiration.unwrap_or(0)),
            _ => Said::Nothing,
        };
    }
    if let Some(r) = base.reaction_message.as_option() {
        return match r.key.as_option().and_then(|k| k.id.clone()) {
            Some(id) => Said::React { id, emoji: plain(r.text.as_deref().unwrap_or_default()), at: r.sender_timestamp_ms.filter(|t| *t > 0) },
            None => Said::Nothing,
        };
    }
    match content(m, base, at, me) {
        Some(mut c) => {
            if let Some(cx) = m.context_info() {
                c.quotes = quote(cx, me);
            }
            Said::Content(Box::new(c))
        }
        None => Said::Nothing,
    }
}

fn content(m: &wa::Message, base: &wa::Message, at: &str, me: &Me) -> Option<Content> {
    if m.is_view_once() {
        return Some(Content::note(VIEW_ONCE));
    }
    let mentioned: Vec<String> = m.context_info().map(|c| c.mentioned_jid.iter().take(MENTIONS).filter_map(|j| bare(j)).collect()).unwrap_or_default();
    let words = |t: Option<&str>| rich(t.unwrap_or_default(), &mentioned, me);
    let file = |name: String| vec![Attachment { name, url: None, kept: true }];
    if let Some(t) = m.text_content() {
        return Some(Content { html: words(Some(t)), typed: mentioned.is_empty().then(|| plain(t)), ..Content::default() });
    }
    if let Some(i) = base.image_message.as_option() {
        return Some(Content { html: picture(at, i.width, i.height, 100_000) + &words(i.caption.as_deref()), ..Content::default() });
    }
    if let Some(s) = base.sticker_message.as_option() {
        if s.is_lottie == Some(true) {
            return Some(Content::note("Animated sticker"));
        }
        return Some(Content { html: picture(at, s.width, s.height, 128), ..Content::default() });
    }
    if let Some(v) = base.video_message.as_option().or(base.ptv_message.as_option()) {
        let name = format!("Video{}", length(v.seconds));
        return Some(Content { html: words(v.caption.as_deref()), attachments: file(name), ..Content::default() });
    }
    if let Some(a) = base.audio_message.as_option() {
        let name = format!("{}{}", if a.ptt == Some(true) { "Voice message" } else { "Audio" }, length(a.seconds));
        return Some(Content { attachments: file(name), ..Content::default() });
    }
    if let Some(d) = base.document_message.as_option() {
        let name = d.file_name.as_deref().or(d.title.as_deref()).map(plain).filter(|n| !n.trim().is_empty());
        return Some(Content { html: words(d.caption.as_deref()), attachments: file(name.unwrap_or_else(|| "Document".into())), ..Content::default() });
    }
    let cards: Vec<&wa::message::ContactMessage> = match base.contacts_array_message.as_option() {
        Some(a) => a.contacts.iter().collect(),
        None => base.contact_message.as_option().into_iter().collect(),
    };
    if !cards.is_empty() {
        return Some(Content { html: cards.iter().map(|c| card(c)).collect::<Vec<_>>().join("<br>"), ..Content::default() });
    }
    if let Some(l) = base.location_message.as_option() {
        let name = l.name.as_deref().or(l.address.as_deref()).filter(|n| !n.is_empty()).unwrap_or("Location");
        return Some(Content { html: place(l.degrees_latitude?, l.degrees_longitude?, name), ..Content::default() });
    }
    if let Some(l) = base.live_location_message.as_option() {
        return Some(Content { html: place(l.degrees_latitude?, l.degrees_longitude?, "Where they were when they started sharing"), ..Content::default() });
    }
    let polls = [&base.poll_creation_message, &base.poll_creation_message_v2, &base.poll_creation_message_v3, &base.poll_creation_message_v5, &base.poll_creation_message_v6];
    if let Some(p) = polls.into_iter().find_map(|p| p.as_option()) {
        let options: String = p.options.iter().filter_map(|o| o.option_name.as_deref()).map(|o| format!("<li>{}</li>", escape(o))).collect();
        let html = format!("📊 <strong>{}</strong><ul>{options}</ul><em>Vote in WhatsApp on your phone.</em>", escape(p.name.as_deref().unwrap_or("Poll")));
        return Some(Content { html, ..Content::default() });
    }
    if let Some(e) = base.event_message.as_option() {
        let html = format!("📅 <strong>{}</strong><br><em>Answer in WhatsApp on your phone.</em>", escape(e.name.as_deref().unwrap_or("Event")));
        return Some(Content { html, ..Content::default() });
    }
    if let Some(g) = base.group_invite_message.as_option() {
        let html = format!("Invitation to <strong>{}</strong>. <em>Accept it in WhatsApp on your phone.</em>", escape(g.group_name.as_deref().unwrap_or("a group")));
        return Some(Content { html, ..Content::default() });
    }
    // Keys for a group, votes, pins and the like say nothing; and an album is only a heading
    // for the pictures that follow it as messages of their own.
    let silent = base.sender_key_distribution_message.is_set()
        || base.fast_ratchet_key_sender_key_distribution_message.is_set()
        || base.poll_update_message.is_set()
        || base.pin_in_chat_message.is_set()
        || base.keep_in_chat_message.is_set()
        || base.enc_reaction_message.is_set()
        || base.album_message.is_set()
        || base.sticker_sync_rmr_message.is_set()
        || base.message_history_bundle.is_set()
        || base.message_history_notice.is_set()
        || base.secret_encrypted_message.is_set()
        || base.call.is_set()
        || *base == wa::Message::default()
        || *base == (built!(wa::Message { message_context_info: base.message_context_info.clone() }));
    (!silent).then(|| Content::note("Something PeetMail can't show yet. Open WhatsApp on your phone to see it."))
}

/// `(0:12)`, or nothing when it isn't known.
fn length(seconds: Option<u32>) -> String {
    seconds.filter(|s| *s > 0).map(|s| format!(" ({}:{:02})", s / 60, s % 60)).unwrap_or_default()
}

/// The page asks for the picture itself (`chat_image`) and keeps room for it.
fn picture(at: &str, width: Option<u32>, height: Option<u32>, most: u32) -> String {
    let size = match (width, height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => {
            let scale = (f64::from(most) / f64::from(w.max(h))).min(1.0);
            format!(r#" width="{:.0}" height="{:.0}""#, f64::from(w) * scale, f64::from(h) * scale)
        }
        _ => String::new(),
    };
    format!(r#"<img data-hosted="{PICTURE}{}"{size}>"#, escape(at))
}

fn place(lat: f64, lon: f64, name: &str) -> String {
    format!(r#"📍 <a href="https://www.google.com/maps/search/?api=1&amp;query={lat},{lon}" rel="noopener noreferrer">{}</a>"#, escape(name))
}

/// A contact: the name and the numbers in the card.
fn card(c: &wa::message::ContactMessage) -> String {
    let mut html = format!("👤 <strong>{}</strong>", escape(c.display_name.as_deref().unwrap_or("Contact")));
    for line in c.vcard.as_deref().unwrap_or_default().lines() {
        let Some((key, value)) = line.split_once(':') else { continue };
        let key = key.split(';').next().unwrap_or_default();
        if key.rsplit('.').next() == Some("TEL") {
            html.push_str(&format!(" {}", escape(value.trim())));
        }
    }
    html
}

/// The message this one answers.
fn quote(cx: &wa::ContextInfo, me: &Me) -> Vec<Quote> {
    let (Some(id), Some(m)) = (cx.stanza_id.clone(), cx.quoted_message.as_option()) else { return vec![] };
    let from = cx.participant.as_deref().and_then(bare).map_or_else(|| "Someone".into(), |p| token(&p));
    let preview = match read(m, "", me) {
        Said::Content(c) => summary(&c),
        _ => String::new(),
    };
    vec![Quote { message_id: id, from, preview }]
}

/// A line for the list of chats, a notification or a quote.
pub fn summary(c: &Content) -> String {
    let words = c.event.clone().unwrap_or_else(|| crate::sanitize::html_to_text(&c.html));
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

fn escape(text: &str) -> String {
    plain(text).replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Text with WhatsApp's own markup (`*bold*`, `_italic_`, `~struck~`, `` `code` ``), its
/// links and its @mentions.
pub fn rich(text: &str, mentioned: &[String], me: &Me) -> String {
    let mut text = plain(text).trim().replace("\r\n", "\n");
    if let Some((end, _)) = text.char_indices().nth(LONGEST) {
        text.truncate(end);
        text.push('…');
    }
    let lines = |t: &str| t.split('\n').map(|l| line(l, mentioned, me)).collect::<Vec<_>>().join("<br>");
    let mut out = String::new();
    let mut rest = text.as_str();
    // Between triple backticks nothing else means anything.
    while let Some((before, after)) = rest.split_once("```")
        && let Some((code, left)) = after.split_once("```")
    {
        out.push_str(&format!("{}<code>{}</code>", lines(before), escape(code).replace('\n', "<br>")));
        rest = left;
    }
    out + &lines(rest)
}

fn line(text: &str, mentioned: &[String], me: &Me) -> String {
    let mut out = String::new();
    let mut before = ' ';
    let mut rest = text;
    // Markers with nothing further on that ends them: looking again for each would take
    // forever in a text made of them.
    let mut open: Vec<char> = Vec::new();
    while let Some(c) = rest.chars().next() {
        let word_start = !before.is_alphanumeric();
        if word_start && (rest.starts_with("https://") || rest.starts_with("http://")) {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let link = rest[..end].trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '"', '\'', '>', '*', '~']);
            let safe = escape(link);
            out.push_str(&format!(r#"<a href="{safe}" rel="noopener noreferrer">{safe}</a>"#));
            before = 'x';
            rest = &rest[link.len()..];
            continue;
        }
        if c == '@' {
            let digits = rest[1..].find(|c: char| !c.is_ascii_digit()).map_or(&rest[1..], |n| &rest[1..=n]);
            let who = mentioned.iter().find(|m| m.split('@').next() == Some(digits));
            if let (Some(who), false) = (who, digits.is_empty()) {
                let mine = if me.is(who) { r#" data-me="""# } else { "" };
                out.push_str(&format!("<at{mine}>{}</at>", token(who)));
                before = 'x';
                rest = &rest[1 + digits.len()..];
                continue;
            }
        }
        let tag = match c {
            '*' => "strong",
            '_' => "em",
            '~' => "s",
            '`' => "code",
            _ => "",
        };
        let starts = !tag.is_empty() && word_start && !open.contains(&c) && !rest[1..].starts_with(|n: char| n.is_whitespace() || n == c);
        let end = if starts { closing(&rest[1..], c) } else { None };
        if starts && end.is_none() {
            open.push(c);
        }
        if let Some(end) = end {
            let inside = &rest[1..=end];
            let inner = if c == '`' { escape(inside) } else { line(inside, mentioned, me) };
            out.push_str(&format!("<{tag}>{inner}</{tag}>"));
            before = c;
            rest = &rest[end + 2..];
            continue;
        }
        out.push_str(&escape(c.encode_utf8(&mut [0; 4])));
        before = c;
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// Where the marker that ends a stretch of markup is: right after a word, right before
/// something that isn't one, with something in between.
fn closing(text: &str, mark: char) -> Option<usize> {
    text.char_indices().filter(|(_, c)| *c == mark).map(|(i, _)| i).find(|&i| {
        let after = text[i + 1..].chars().next();
        !text[..i].ends_with(char::is_whitespace) && !after.is_some_and(char::is_alphanumeric)
    })
}

/// What happened, from the marks a phone keeps in a chat's history. None for those nobody
/// needs to see ("messages are end-to-end encrypted").
pub fn stub(m: &wa::WebMessageInfo, who: &str) -> Option<Content> {
    use wa::web_message_info::StubType as T;
    let kind = m.message_stub_type?;
    let list = &m.message_stub_parameters;
    let people = || list.iter().filter_map(|p| bare(p)).map(|p| token(&p)).collect::<Vec<_>>().join(", ");
    let is = |t: T| kind == t;
    let text = if is(T::GROUP_CREATE) {
        format!("{} made this group", token(who))
    } else if is(T::GROUP_CHANGE_SUBJECT) {
        format!("{} renamed the group to {}", token(who), plain(list.first()?))
    } else if is(T::GROUP_PARTICIPANT_ADD) && !people().is_empty() {
        format!("{} added {}", token(who), people())
    } else if is(T::GROUP_PARTICIPANT_REMOVE) && !people().is_empty() {
        format!("{} removed {}", token(who), people())
    } else if is(T::GROUP_PARTICIPANT_LEAVE) && !people().is_empty() {
        format!("{} left", people())
    } else if is(T::CALL_MISSED_VOICE) || is(T::CALL_MISSED_GROUP_VOICE) {
        "Missed voice call".into()
    } else if is(T::CALL_MISSED_VIDEO) || is(T::CALL_MISSED_GROUP_VIDEO) {
        "Missed video call".into()
    } else if is(T::REVOKE) {
        return Some(Content::default());
    } else {
        return None;
    };
    Some(event(text))
}

/// A number as people write it down.
pub fn number(pn: &str) -> String {
    format!("+{}", pn.split('@').next().unwrap_or_default())
}

/// A phone number somebody typed, as WhatsApp wants it: digits, country code first.
pub fn typed_number(text: &str) -> Option<String> {
    static NUMBER: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^\s*(?:\+|00)([\d\s().-]{8,24})$").expect("regex"));
    let digits: String = NUMBER.captures(text)?[1].chars().filter(char::is_ascii_digit).collect();
    (8..=15).contains(&digits.len()).then_some(digits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_made_to_be_slow_isnt() {
        let me = Me::default();
        let began = std::time::Instant::now();
        for one in [" *a", " _a", "*_~`", " *a _b ~c `d", "```", "@1", "http://", "* a"] {
            let html = rich(&one.repeat(1 << 20), &[], &me);
            assert!(html.contains('…'), "{one}");
        }
        assert!(began.elapsed() < std::time::Duration::from_secs(8), "{:?}", began.elapsed());
        // What's left open doesn't keep others from closing, on either side.
        assert_eq!(rich("*a* *b _c_ d", &[], &me), "<strong>a</strong> *b <em>c</em> d");
        assert_eq!(rich("*open\n*shut*", &[], &me), "*open<br><strong>shut</strong>");
    }
    use whatsapp_rust::protobuf::MessageField;

    fn me() -> Me {
        Me { pn: "61400000001@s.whatsapp.net".into(), lid: Some("900@lid".into()) }
    }
    fn html(text: &str) -> String {
        rich(text, &["61400000001@s.whatsapp.net".into(), "777@lid".into()], &me())
    }
    fn said(m: &wa::Message) -> Content {
        match read(m, "chat/ID", &me()) {
            Said::Content(c) => *c,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn nothing_in_a_message_becomes_markup_but_whatsapps_own() {
        assert_eq!(html(r#"<img src=x onerror="a()">"#), "&lt;img src=x onerror=&quot;a()&quot;&gt;");
        assert_eq!(html("*bold* and _it_, ~no~ `a<b`"), "<strong>bold</strong> and <em>it</em>, <s>no</s> <code>a&lt;b</code>");
        assert_eq!(html("*_both_*"), "<strong><em>both</em></strong>");
        assert_eq!(html("a\nb"), "a<br>b");
        assert_eq!(html("```*x*\n<y>```"), "<code>*x*<br>&lt;y&gt;</code>");
        // Not markup: inside a word, around spaces, or never closed.
        for same in ["snake_case_name", "2 * 3 * 4", "*open", "**", "```open"] {
            assert_eq!(html(same), same);
        }
    }

    #[test]
    fn links_can_be_clicked_and_keep_their_underscores() {
        assert_eq!(html("see https://a.example/x_y_z?a=1&b=2."), r#"see <a href="https://a.example/x_y_z?a=1&amp;b=2" rel="noopener noreferrer">https://a.example/x_y_z?a=1&amp;b=2</a>."#);
        assert_eq!(html(r#"https://a.example/"onclick=x"#), r#"<a href="https://a.example/&quot;onclick=x" rel="noopener noreferrer">https://a.example/&quot;onclick=x</a>"#);
        assert_eq!(html("javascript:alert(1)"), "javascript:alert(1)");
    }

    #[test]
    fn mentions_are_people_and_i_am_marked() {
        assert_eq!(html("hi @777 and @61400000001"), format!(r#"hi <at>{}</at> and <at data-me="">{}</at>"#, token("777@lid"), token("61400000001@s.whatsapp.net")));
        // Somebody who isn't mentioned stays a number.
        assert_eq!(html("@123"), "@123");
        // Text can't pass for a name to fill in.
        assert_eq!(html("\u{2}777@lid\u{3}"), "777@lid");
    }

    #[test]
    fn a_picture_waits_to_be_asked_for_and_says_so_in_the_list() {
        let m = built!(wa::Message { image_message: MessageField::some(built!(wa::message::ImageMessage { width: Some(800), height: Some(600) })) });
        let c = said(&m);
        assert_eq!(c.html, r#"<img data-hosted="whatsapp:chat/ID" width="800" height="600">"#);
        assert_eq!(summary(&c), "Picture");
    }

    #[test]
    fn files_say_what_they_are() {
        let voice = built!(wa::Message { audio_message: MessageField::some(built!(wa::message::AudioMessage { ptt: Some(true), seconds: Some(72) })) });
        assert_eq!(summary(&said(&voice)), "Voice message (1:12)");
        let doc = built!(wa::Message { document_message: MessageField::some(built!(wa::message::DocumentMessage { file_name: Some("Plan.pdf".into()) })) });
        assert_eq!(said(&doc).attachments, [Attachment { name: "Plan.pdf".into(), url: None, kept: true }]);
    }

    #[test]
    fn view_once_stays_on_the_phone() {
        let m = built!(wa::Message { image_message: MessageField::some(built!(wa::message::ImageMessage { view_once: Some(true) })) });
        assert!(said(&m).html.contains("view once"));
    }

    #[test]
    fn keys_and_votes_say_nothing_but_the_unknown_is_mentioned() {
        assert_eq!(read(&wa::Message::default(), "", &me()), Said::Nothing);
        let keys = built!(wa::Message { sender_key_distribution_message: MessageField::some(Default::default()) });
        assert_eq!(read(&keys, "", &me()), Said::Nothing);
        let order = built!(wa::Message { order_message: MessageField::some(built!(wa::message::OrderMessage { order_id: Some("1".into()) })) });
        assert!(said(&order).html.contains("can't show yet"));
    }

    #[test]
    fn numbers_are_taken_only_with_a_country_code() {
        assert_eq!(typed_number("+61 400 000 001").as_deref(), Some("61400000001"));
        assert_eq!(typed_number("0061 400-000-001").as_deref(), Some("61400000001"));
        for no in ["0400 000 001", "+61", "Sam", "+61 400 000 001 x"] {
            assert_eq!(typed_number(no), None, "{no}");
        }
    }

    #[test]
    fn a_long_line_is_never_cut_inside_a_name() {
        let text = format!("{} {}", "x".repeat(195), token("61400000001@s.whatsapp.net"));
        assert_eq!(clip(&text, 200), format!("{} ", "x".repeat(195)));
    }
}
