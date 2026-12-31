//! Signal's messages as ours. What it says goes straight into the chat window's page, so
//! everything here comes out escaped, with only the markup this file puts in.

use super::wire::{File, Quoted, Range, Said};
use crate::chat::content::{escape, length, picture, summary, Content};
use crate::chat::model::{Attachment, Quote};
use crate::chat::names::{plain, token};

/// Pictures in messages: `signal:<chat>/<message>/<number>`.
pub const PICTURE: &str = "signal:";

/// Longer than anybody types.
const LONGEST: usize = 100_000;

/// A message's id here: when it was sent and by whom, which is how Signal names it too.
pub fn id_of(from: &str, at: i64) -> String {
    format!("{at}.{}", from.split('@').next().unwrap_or_default())
}

/// Who sent it, and when.
pub fn target(id: &str) -> Option<(String, i64)> {
    let (at, who) = id.split_once('.')?;
    Some((format!("{who}@signal"), at.parse().ok()?))
}

/// `url` is where the message is, for its pictures.
pub fn read(s: &Said, url: &str, me: &str) -> Content {
    if s.once {
        return Content::note("Something to view once. Open Signal on your phone to see it.");
    }
    let mut html = Vec::new();
    let mut attachments = Vec::new();
    for (n, f) in s.files.iter().enumerate() {
        match f.kind.as_str() {
            "image" | "sticker" if f.pointer.is_empty() => html.push("<em>A picture that's only on your phone.</em>".to_string()),
            "image" | "sticker" => {
                let size = |s: u32| Some(s).filter(|s| *s > 0);
                html.push(picture(&format!("{url}/{n}"), size(f.width), size(f.height), if f.kind == "sticker" { 128 } else { 100_000 }));
            }
            _ => attachments.push(Attachment { name: label(f), url: None, kept: true }),
        }
    }
    for c in &s.cards {
        let numbers: String = c.numbers.iter().map(|n| format!(" {}", escape(n))).collect();
        html.push(format!("👤 <strong>{}</strong>{numbers}", escape(if c.name.is_empty() { "Contact" } else { &c.name })));
    }
    if let Some(p) = &s.poll {
        let options: String = p.options.iter().flatten().map(|o| format!("<li>{}</li>", escape(o))).collect();
        html.push(format!("📊 <strong>{}</strong><ul>{options}</ul><em>Vote in Signal on your phone.</em>", escape(&p.question)));
    }
    if !s.text.is_empty() {
        html.push(rich(&s.text, &s.ranges, me));
    }
    if s.cut {
        html.push("<em>There's more to this message on your phone.</em>".into());
    }
    if s.other {
        html.push("<em>Something PeetMail can't show yet. Open Signal on your phone to see it.</em>".into());
    }
    let alone = s.ranges.is_empty() && s.files.is_empty() && s.cards.is_empty() && s.poll.is_none() && !s.cut && !s.other;
    // A picture has a line of its own already.
    let html = html.iter().enumerate().map(|(i, h)| if i > 0 && !html[i - 1].starts_with("<img") { format!("<br>{h}") } else { h.clone() }).collect();
    Content { html, quotes: s.quote.iter().map(|q| quote(q, me)).collect(), attachments, typed: alone.then(|| plain(&s.text)), ..Content::default() }
}

fn quote(q: &Quoted, me: &str) -> Quote {
    let mut preview = summary(&Content { html: rich(&q.text, &q.ranges, me), ..Content::default() });
    if preview.is_empty() {
        preview = match q.kind.as_str() {
            "image" => "Picture",
            "sticker" => "Sticker",
            "" => "",
            kind => return Quote { message_id: id_of(&q.from, q.at), from: token(&q.from), preview: label(&File { kind: kind.into(), ..File::default() }) },
        }
        .into();
    }
    Quote { message_id: id_of(&q.from, q.at), from: token(&q.from), preview }
}

/// What a file is called in the chat.
pub fn label(f: &File) -> String {
    let name = plain(&f.name);
    let what = match f.kind.as_str() {
        "voice" => "Voice message",
        "gif" => "GIF",
        _ if !name.trim().is_empty() => return name,
        "video" => "Video",
        "audio" => "Audio",
        _ => "File",
    };
    format!("{what}{}", length(Some(f.seconds)))
}

/// What to call its copy, so that something opens it.
pub fn file_name(f: &File) -> String {
    let name = plain(&f.name);
    if !name.trim().is_empty() {
        return name;
    }
    let kind = f.mime.split(';').next().unwrap_or_default().trim();
    let ending = match kind {
        "audio/ogg" => "ogg",
        "audio/mpeg" => "mp3",
        "audio/aac" => "aac",
        "audio/wav" | "audio/x-wav" => "wav",
        "video/quicktime" => "mov",
        "video/webm" => "webm",
        "video/3gpp" => "3gp",
        "application/pdf" => "pdf",
        "text/plain" => "txt",
        "image/heic" => "heic",
        "image/avif" => "avif",
        k if k.starts_with("audio/") => "m4a",
        k if k.starts_with("video/") => "mp4",
        _ => "bin",
    };
    let what = match f.kind.as_str() {
        "voice" => "Voice message",
        "gif" => "GIF",
        "video" => "Video",
        "audio" => "Audio",
        _ => "File",
    };
    format!("{what}.{ending}")
}

/// Text with the formatting and names Signal says are in it, and its links.
pub fn rich(text: &str, ranges: &[Range], me: &str) -> String {
    let ranges = &ranges[..ranges.len().min(1000)];
    // Places are counted in UTF-16.
    let mut units: Vec<u16> = plain(text).encode_utf16().collect();
    let too_long = units.len() > LONGEST;
    units.truncate(LONGEST);
    let mut cuts: Vec<usize> = ranges.iter().flat_map(|r| [r.start, r.start.saturating_add(r.length)]).filter(|c| *c < units.len()).chain([0, units.len()]).collect();
    cuts.sort_unstable();
    cuts.dedup();
    let mut out = String::new();
    let mut sorted: Vec<&Range> = ranges.iter().filter(|r| r.length > 0).collect();
    sorted.sort_by_key(|r| r.start);
    for w in cuts.windows(2) {
        let (from, to) = (w[0], w[1]);
        let over: Vec<&&Range> = sorted.iter().take_while(|r| r.start <= from).filter(|r| r.start.saturating_add(r.length) >= to).collect();
        let named = over.iter().find(|r| !r.who.is_empty());
        let mut inner = match named {
            Some(r) if r.start == from => format!("<at{}>{}</at>", if r.who == me { r#" data-me="""# } else { "" }, token(&r.who)),
            Some(_) => continue,
            None => linked(&String::from_utf16_lossy(&units[from..to])),
        };
        for (style, tag) in [("m", "code"), ("s", "s"), ("i", "em"), ("b", "strong")] {
            if over.iter().any(|r| r.style == style) {
                inner = format!("<{tag}>{inner}</{tag}>");
            }
        }
        if over.iter().any(|r| r.style == "h") {
            inner = format!(r#"<span data-spoiler="">{inner}</span>"#);
        }
        out.push_str(&inner);
    }
    if too_long {
        out.push('…');
    }
    out.replace("\r\n", "\n").replace('\n', "<br>")
}

fn linked(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    let mut before = ' ';
    while let Some(i) = rest.find("http") {
        let (words, link) = rest.split_at(i);
        out.push_str(&escape(words));
        before = words.chars().next_back().unwrap_or(before);
        if !before.is_alphanumeric() && (link.starts_with("https://") || link.starts_with("http://")) {
            let end = link.find(char::is_whitespace).unwrap_or(link.len());
            let link = link[..end].trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '"', '\'', '>', '*', '~']);
            let safe = escape(link);
            out.push_str(&format!(r#"<a href="{safe}" rel="noopener noreferrer">{safe}</a>"#));
            rest = &rest[i + link.len()..];
        } else {
            out.push_str("http");
            rest = &rest[i + 4..];
        }
        before = 'x';
    }
    out + &escape(rest)
}

/// "@Sam Carter" as Signal has it: one character where the name goes, and who that is.
pub fn mentions(text: &str, people: &[(String, String)]) -> (String, Vec<Range>) {
    let mut names: Vec<&(String, String)> = people.iter().filter(|p| !p.0.is_empty()).collect();
    // Longest first, so "@Sam Carter" isn't taken for "@Sam".
    names.sort_by_key(|p| std::cmp::Reverse(p.0.len()));
    let (mut out, mut ranges, mut rest) = (String::new(), vec![], text);
    while let Some(i) = rest.find('@') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        match names.iter().find(|p| rest.starts_with(p.0.as_str())) {
            Some((name, who)) => {
                ranges.push(Range { start: out.encode_utf16().count(), length: 1, who: who.clone(), ..Range::default() });
                out.push('\u{FFFC}');
                rest = &rest[name.len()..];
            }
            None => out.push('@'),
        }
    }
    (out + rest, ranges)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: &str = "1@signal";

    fn style(start: usize, length: usize, style: &str) -> Range {
        Range { start, length, style: style.into(), who: String::new() }
    }
    fn who(start: usize, who: &str) -> Range {
        Range { start, length: 1, style: String::new(), who: who.into() }
    }

    #[test]
    fn formatting_goes_where_signal_says_counted_its_way() {
        // The emoji counts for two.
        assert_eq!(rich("🎉 bold <b>", &[style(3, 4, "b")], ME), "🎉 <strong>bold</strong> &lt;b&gt;");
        assert_eq!(rich("abc", &[style(0, 2, "b"), style(1, 2, "i")], ME), "<strong>a</strong><strong><em>b</em></strong><em>c</em>");
        assert_eq!(rich("a\nb", &[style(0, 3, "h")], ME), r#"<span data-spoiler="">a<br>b</span>"#);
        assert_eq!(rich("*not bold*", &[], ME), "*not bold*", "what's typed stays as it was");
        // Places that aren't there, or halfway into a character.
        assert_eq!(rich("ab", &[style(1, usize::MAX, "b"), style(9, 2, "i"), style(0, 0, "s")], ME), "a<strong>b</strong>");
        assert!(rich("🎉", &[style(1, 1, "b")], ME).contains("<strong>"));
    }

    #[test]
    fn names_are_filled_in_later_and_i_am_marked() {
        let html = rich("\u{FFFC} and \u{FFFC}\u{2}x\u{3}", &[who(0, "2@signal"), who(6, ME)], ME);
        assert_eq!(html, format!(r#"<at>{}</at> and <at data-me="">{}</at>x"#, token("2@signal"), token(ME)));
    }

    #[test]
    fn links_can_be_clicked_and_nothing_else_becomes_markup() {
        assert_eq!(rich("see https://a.example/x?a=1&b=2.", &[], ME), r#"see <a href="https://a.example/x?a=1&amp;b=2" rel="noopener noreferrer">https://a.example/x?a=1&amp;b=2</a>."#);
        assert_eq!(rich(r#"https://a.example/"onclick=x"#, &[], ME), r#"<a href="https://a.example/&quot;onclick=x" rel="noopener noreferrer">https://a.example/&quot;onclick=x</a>"#);
        assert_eq!(rich("xhttp://a http", &[], ME), "xhttp://a http");
    }

    #[test]
    fn a_text_made_to_be_slow_isnt() {
        let began = std::time::Instant::now();
        let ranges: Vec<Range> = (0..50_000).map(|i| style(i, 50_000, "b")).collect();
        assert!(rich(&"http".repeat(1 << 18), &ranges, ME).ends_with('…'));
        assert!(began.elapsed() < std::time::Duration::from_secs(8), "{:?}", began.elapsed());
    }

    #[test]
    fn pictures_files_and_words_each_show() {
        let file = |kind: &str, name: &str, pointer: &str| File { kind: kind.into(), name: name.into(), pointer: pointer.into(), width: 8, height: 4, seconds: 72, ..File::default() };
        let s = Said { text: "look".into(), files: vec![file("image", "", "p"), file("voice", "", "p"), file("file", "Plan.pdf", "p"), file("image", "", "")], ..Said::default() };
        let c = read(&s, "signal:c/1", ME);
        assert_eq!(c.html, r#"<img data-hosted="signal:c/1/0" width="8" height="4"><em>A picture that's only on your phone.</em><br>look"#);
        assert_eq!(c.attachments.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Voice message (1:12)", "Plan.pdf"]);
        assert_eq!(c.typed, None, "editing the words would lose the rest");
        assert_eq!(read(&Said { text: "hi".into(), ..Said::default() }, "", ME).typed.as_deref(), Some("hi"));
        assert!(read(&Said { once: true, text: "secret".into(), ..Said::default() }, "", ME).html.contains("view once"));
        assert_eq!(file_name(&File { mime: "audio/aac".into(), ..file("voice", "", "") }), "Voice message.aac");
    }

    #[test]
    fn a_quote_says_whose_and_what() {
        let q = |text: &str, kind: &str| quote(&Quoted { from: "2@signal".into(), at: 5, text: text.into(), kind: kind.into(), ..Quoted::default() }, ME);
        assert_eq!(q("Lunch?", ""), Quote { message_id: "5.2".into(), from: token("2@signal"), preview: "Lunch?".into() });
        assert_eq!((q("", "image").preview.as_str(), q("", "voice").preview.as_str()), ("Picture", "Voice message"));
        assert_eq!(target("5.2"), Some(("2@signal".into(), 5)));
        assert_eq!((target("5"), target("x.2")), (None, None));
    }

    #[test]
    fn mentions_go_out_as_people() {
        let people = [("Sam".to_string(), "2@signal".to_string()), ("Sam Carter".to_string(), "3@signal".to_string())];
        let (text, ranges) = mentions("🎉 @Sam Carter, @Sam and @Kim", &people);
        assert_eq!(text, "🎉 \u{FFFC}, \u{FFFC} and @Kim");
        assert_eq!(ranges, [who(3, "3@signal"), who(6, "2@signal")]);
    }
}
