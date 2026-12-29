//! Teams message HTML, in and out.
//!
//! In: a message's body goes straight into the chat window's page (an iframe per bubble
//! would be far too heavy), so it's cut down to a short allowlist: no styles, classes, ids
//! or scripts, and images never load by themselves. Out: what was typed, as the HTML Teams
//! expects, with links and @mentions marked up.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Marks an image PeetMail fetches with the account's token (pasted into Teams).
const HOSTED: &str = "peetmail-hosted:";
/// Marks an image somewhere on the web: loaded only when asked, as in mail.
const REMOTE: &str = "peetmail-remote:";

static CLEANER: LazyLock<ammonia::Builder<'static>> = LazyLock::new(|| {
    let mut b = ammonia::Builder::empty();
    b.tags(HashSet::from([
        "p", "div", "br", "span", "strong", "b", "em", "i", "u", "s", "strike", "del", "a", "ul", "ol", "li", "blockquote", "code", "pre",
        "codeblock", "h1", "h2", "h3", "hr", "table", "thead", "tbody", "tr", "th", "td", "img", "at",
    ]))
    .clean_content_tags(HashSet::from(["script", "style", "title", "head"]))
    .tag_attributes(HashMap::from([("a", HashSet::from(["href"])), ("at", HashSet::from(["id"])), ("img", HashSet::from(["src", "alt", "width", "height"]))]))
    .url_schemes(HashSet::from(["http", "https", "mailto"]))
    .link_rel(Some("noopener noreferrer"))
    .attribute_filter(|tag, attr, value| match (tag, attr) {
        ("img", "src") if is_hosted(value) => Some(format!("{HOSTED}{value}").into()),
        ("img", "src") => Some(format!("{REMOTE}{value}").into()),
        ("img", "width" | "height") => value.parse::<f64>().ok().filter(|n| (1.0..=20_000.0).contains(n)).map(|n| n.to_string().into()),
        _ => Some(value.into()),
    });
    b
});

/// An image kept with a message on Graph: only these are fetched with the account's token.
pub fn is_hosted(url: &str) -> bool {
    // Parsed, so `..` can't walk from here to another Graph resource.
    url::Url::parse(url).is_ok_and(|u| {
        u.as_str().starts_with(&format!("{}/", crate::graph::base())) && u.path().contains("/hostedContents/") && u.path().ends_with("/$value")
    })
}

/// A message body as HTML that's safe in the page. Images come out as `<img data-hosted>` or
/// `<img data-remote>` with no `src`; the page asks for them (`chat_image`), and keeps room for
/// those with a `width` and `height`. `my_mentions` are the ids of the @names that are me: those
/// come out as `<at data-me>`.
pub fn incoming(content: &str, is_html: bool, my_mentions: &[String]) -> String {
    if !is_html {
        return escape(content).replace("\r\n", "\n").replace('\n', "<br>");
    }
    // <emoji alt="😀"> (and the older <img itemtype=".../Emoji">) are just their character.
    // The alt text is still HTML, and is cleaned below with everything else.
    static EMOJI: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r#"(?i)<(?:emoji\b|img\b[^>]*\bitemtype="[^"]*/Emoji")[^>]*>(?:</emoji>)?"#).expect("regex"));
    static ALT: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r#"(?i)\balt="([^"]*)""#).expect("regex"));
    let text = EMOJI.replace_all(content, |c: &regex::Captures| ALT.captures(&c[0]).map(|a| a[1].to_string()).unwrap_or_default());
    static AT: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r#"<at id="([^"]*)">"#).expect("regex"));
    let clean = CLEANER.clean(&text).to_string();
    AT.replace_all(&clean, |c: &regex::Captures| if my_mentions.iter().any(|id| *id == c[1]) { r#"<at data-me="">"# } else { "<at>" })
        .replace(&format!(r#" src="{HOSTED}"#), r#" data-hosted=""#)
        .replace(&format!(r#" src="{REMOTE}"#), r#" data-remote=""#)
        .trim()
        .to_string()
}

/// The text of a message that can be edited here, or None when it holds anything a plain
/// text box would lose (formatting, pictures, mentions, quotes).
pub fn editable_text(content: &str, is_html: bool) -> Option<String> {
    if !is_html {
        return Some(content.to_string());
    }
    let mut out = String::new();
    let mut rest = content;
    while let Some(i) = rest.find('<') {
        out.push_str(&unescape(&rest[..i]));
        let end = i + rest[i..].find('>')?;
        let tag = rest[i + 1..end].trim_end_matches('/').trim().to_ascii_lowercase();
        let name = tag.split_whitespace().next().unwrap_or_default();
        match name {
            "br" => out.push('\n'),
            "/p" | "/div" => out.push('\n'),
            // A link's address and text differ: a text box can show only one of them.
            "a" => {
                let close = rest[end..].find("</a>")? + end;
                let text = unescape(&rest[end + 1..close]);
                if !tag.contains(&format!("href=\"{}\"", escape(&text).to_ascii_lowercase())) {
                    return None;
                }
            }
            "p" | "div" | "span" | "/span" | "/a" => {}
            _ => return None,
        }
        rest = &rest[end + 1..];
    }
    out.push_str(&unescape(rest));
    Some(out.trim().to_string())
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

/// What was typed, as a Graph chatMessage: escaped, links and mentions marked up, pictures
/// below the text.
pub fn outgoing(text: &str, mentions: &[Mention], images: &[Image]) -> Value {
    // Longest first, so "@Sam Carter" isn't taken for "@Sam".
    let mut people: Vec<&Mention> = mentions.iter().filter(|m| !m.name.is_empty()).collect();
    people.sort_by_key(|m| std::cmp::Reverse(m.name.len()));
    let text = text.trim().replace("\r\n", "\n");
    let mut html = String::new();
    let mut named: Vec<Value> = Vec::new();
    let mut rest = text.as_str();
    // Links and mentions only start a word: not in "sam@Sam" or "xhttps://".
    let mut word_start = true;
    while let Some(c) = rest.chars().next() {
        if c == '@'
            && word_start
            && let Some(m) = people.iter().find(|m| rest[1..].starts_with(m.name.as_str()))
        {
            let n = named.len();
            html.push_str(&format!(r#"<at id="{n}">{}</at>"#, escape(&m.name)));
            named.push(json!({
                "id": n,
                "mentionText": m.name,
                "mentioned": { "user": { "id": m.id, "displayName": m.name, "userIdentityType": "aadUser" } },
            }));
            rest = &rest[1 + m.name.len()..];
            word_start = false;
            continue;
        }
        if word_start && (rest.starts_with("https://") || rest.starts_with("http://")) {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let link = rest[..end].trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '"', '\'', '>']);
            let safe = escape(link);
            html.push_str(&format!(r#"<a href="{safe}">{safe}</a>"#));
            rest = &rest[link.len()..];
            word_start = false;
            continue;
        }
        match c {
            '\n' => html.push_str("<br>"),
            c => html.push_str(&escape(c.encode_utf8(&mut [0; 4]))),
        }
        word_start = c.is_whitespace() || matches!(c, '(' | '[' | '"' | '\'' | '<');
        rest = &rest[c.len_utf8()..];
    }
    let mut html = if html.is_empty() { String::new() } else { format!("<p>{html}</p>") };
    let mut hosted = Vec::new();
    for (i, image) in images.iter().enumerate() {
        let id = (i + 1).to_string();
        html.push_str(&format!(r#"<p><img src="../hostedContents/{id}/$value" alt="image"></p>"#));
        hosted.push(json!({ "@microsoft.graph.temporaryId": id, "contentBytes": image.data, "contentType": image.content_type }));
    }
    let mut message = json!({ "body": { "contentType": "html", "content": html } });
    if !named.is_empty() {
        message["mentions"] = named.into();
    }
    if !hosted.is_empty() {
        message["hostedContents"] = hosted.into();
    }
    message
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn unescape(s: &str) -> String {
    s.replace("&nbsp;", " ").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mention(id: &str, name: &str) -> Mention {
        Mention { id: id.into(), name: name.into() }
    }

    #[test]
    fn incoming_html_keeps_formatting_and_nothing_that_could_run_or_load() {
        let h = incoming(
            r#"<p style="position:fixed" class="x" onclick="x()">Hi <strong>all</strong> <at id="0">Sam</at> <at id="1" data-me="">Bo</at></p><script>alert(1)</script><style>p{}</style>
               <iframe src="https://evil.example"></iframe><a href="javascript:x()">bad</a><a href="https://ok.example">ok</a><attachment id="a1"></attachment>"#,
            true,
            &["1".into()],
        );
        assert!(h.contains("<p>Hi <strong>all</strong> <at>Sam</at> <at data-me=\"\">Bo</at></p>"), "{h}");
        assert!(h.contains(r#"<a href="https://ok.example" rel="noopener noreferrer">ok</a>"#), "{h}");
        for gone in ["script", "alert", "style", "class", "onclick", "iframe", "javascript:", "attachment"] {
            assert!(!h.contains(gone), "{gone} in {h}");
        }
    }

    #[test]
    fn images_never_load_by_themselves() {
        let base = crate::graph::base();
        let hosted = format!("{base}/chats/19:a@thread.v2/messages/1/hostedContents/aWQ9/$value");
        let h = incoming(&format!(r#"<img src="{hosted}" alt="shot" onerror="x()"><img src="https://tracker.example/p.gif">"#), true, &[]);
        assert!(h.contains(&format!(r#"data-hosted="{hosted}""#)), "{h}");
        assert!(h.contains(r#"data-remote="https://tracker.example/p.gif""#), "{h}");
        assert!(!h.contains(" src=") && !h.contains("onerror"), "{h}");
        // Their size comes along, if it is one.
        let h = incoming(r#"<img src="https://a.example/p" width="423.5" height="250"><img src="https://a.example/q" width="100%" height="-1">"#, true, &[]);
        assert!(h.contains(r#"width="423.5""#) && h.contains(r#"height="250""#), "{h}");
        assert_eq!((h.matches("width=").count(), h.matches("height=").count()), (1, 1), "{h}");
    }

    #[test]
    fn only_message_images_are_fetched_with_the_token() {
        let base = crate::graph::base();
        assert!(is_hosted(&format!("{base}/chats/19:a@thread.v2/messages/1/hostedContents/aWQ9/$value")));
        for bad in [
            format!("{base}/me/messages"),
            format!("{base}/chats/x/hostedContents/../../../me/messages/$value"),
            "https://evil.example/v1.0/chats/x/hostedContents/y/$value".into(),
            format!("{base}.evil.example/hostedContents/y/$value"),
        ] {
            assert!(!is_hosted(&bad), "{bad}");
        }
    }

    #[test]
    fn emoji_become_characters_and_cannot_smuggle_markup() {
        assert_eq!(incoming(r#"<p>Yes <emoji id="smile" alt="😀" title="Smile"></emoji></p>"#, true, &[]), "<p>Yes 😀</p>");
        assert_eq!(incoming(r#"<p><img itemscope itemtype="http://schema.skype.com/Emoji" alt="👍" src="https://statics.example/x.png"></p>"#, true, &[]), "<p>👍</p>");
        assert!(!incoming(r#"<emoji alt="<script>x()</script>"></emoji>"#, true, &[]).contains("script"));
    }

    #[test]
    fn plain_text_messages_are_escaped_and_keep_their_lines() {
        assert_eq!(incoming("a <b>\nc", false, &[]), "a &lt;b&gt;<br>c");
    }

    #[test]
    fn outgoing_text_is_escaped_with_links_and_line_breaks() {
        let m = outgoing("  see https://x.example/a?b=1&c=2. <ok>\nbye ", &[], &[]);
        assert_eq!(
            m["body"]["content"],
            r#"<p>see <a href="https://x.example/a?b=1&amp;c=2">https://x.example/a?b=1&amp;c=2</a>. &lt;ok&gt;<br>bye</p>"#
        );
        assert!(m.get("mentions").is_none() && m.get("hostedContents").is_none());
    }

    #[test]
    fn mentions_match_the_longest_name_and_only_at_a_word_start() {
        let m = outgoing("@Sam Carter and @Sam, mail x@Sam", &[mention("1", "Sam"), mention("2", "Sam Carter")], &[]);
        assert_eq!(m["body"]["content"], r#"<p><at id="0">Sam Carter</at> and <at id="1">Sam</at>, mail x@Sam</p>"#);
        assert_eq!(m["mentions"][0]["mentioned"]["user"]["id"], "2");
        assert_eq!(m["mentions"][1]["mentioned"]["user"]["id"], "1");
    }

    #[test]
    fn pictures_go_as_hosted_contents() {
        let m = outgoing("", &[], &[Image { content_type: "image/png".into(), data: "QUJD".into() }]);
        assert_eq!(m["body"]["content"], r#"<p><img src="../hostedContents/1/$value" alt="image"></p>"#);
        assert_eq!(m["hostedContents"][0], json!({ "@microsoft.graph.temporaryId": "1", "contentBytes": "QUJD", "contentType": "image/png" }));
    }

    #[test]
    fn only_messages_a_text_box_can_hold_are_editable() {
        let sent = outgoing("a & b\nhttps://x.example/?a=1&b=2", &[], &[]);
        assert_eq!(editable_text(sent["body"]["content"].as_str().unwrap(), true).as_deref(), Some("a & b\nhttps://x.example/?a=1&b=2"));
        assert_eq!(editable_text("<p>one</p><p>two</p>", true).as_deref(), Some("one\ntwo"));
        for rich in ["<p><strong>bold</strong></p>", r#"<img src="x">"#, r#"<at id="0">Sam</at>"#, r#"<attachment id="1"></attachment>hi"#, r#"<a href="https://a.example">click</a>"#] {
            assert_eq!(editable_text(rich, true), None, "{rich}");
        }
    }
}
