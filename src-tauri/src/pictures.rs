//! Pictures in the text of a message. In the composer's HTML one is an `<img>` whose source is
//! either `cid:…`, a file of the draft (`draft_files`, with that content id), or a `data:` URI,
//! which only signatures use: their logo is kept in the signature itself, so it goes wherever
//! the signature does (settings sync too). Both leave as inline parts the HTML refers to by
//! `cid:`, the way Outlook and Gmail write them; `data:` pictures aren't shown by Gmail.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use sha2::{Digest, Sha256};

use crate::draft_files::{self, DraftFile};
use crate::error::Result;
use crate::outbox::Draft;
use crate::sanitize::{self, Img};
use crate::state::AppState;

/// The types shown in a message's text. Others (HEIC, TIFF, SVG) aren't shown by every mail
/// app, so they're attached.
const TYPES: [(&str, &str); 4] = [("image/png", "png"), ("image/jpeg", "jpg"), ("image/gif", "gif"), ("image/webp", "webp")];

/// How the names of the pictures PeetMail adds start.
const PASTED: &str = "image-";
const LOGO: &str = "logo-";

pub fn is_picture(mime: &str) -> bool {
    TYPES.iter().any(|(t, _)| *t == mime)
}

/// `data:image/png;base64,…` of a type that's shown, as (type, base64).
pub fn data_uri(src: &str) -> Option<(&str, &str)> {
    let (mime, data) = src.strip_prefix("data:")?.split_once(";base64,")?;
    is_picture(mime).then_some((mime, data))
}

/// How the text refers to the picture with this content id, without the `cid:`; None if it
/// doesn't show it. Usually it's the id itself, but a `cid:` URL can be percent-encoded.
pub fn reference(html: &str, cid: &str) -> Option<String> {
    let mut found = None;
    sanitize::rewrite_img_src(html, |src| {
        let src = src.replace("&amp;", "&");
        if let Some(r) = src.strip_prefix("cid:").filter(|r| same_id(r, cid)) {
            found.get_or_insert_with(|| r.to_string());
        }
        None
    });
    found
}

/// Whether the text's reference is to the picture with this content id, or with the one that
/// `cid` refers to: another mail app can write the same one differently when it saves a draft.
pub fn same_id(reference: &str, cid: &str) -> bool {
    reference == cid || decoded(reference) == cid || decoded(reference) == decoded(cid)
}

fn decoded(reference: &str) -> String {
    percent_encoding::percent_decode_str(reference).decode_utf8_lossy().into_owned()
}

/// What a message goes out with.
#[derive(Debug, Default)]
pub struct Content {
    /// The message's own HTML, without any quoted original.
    pub html: String,
    /// The pictures it shows, each once.
    pub pictures: Vec<Picture>,
    /// Ordinary attachments.
    pub files: Vec<DraftFile>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    /// Its content id.
    pub cid: String,
    pub name: String,
    pub mime: String,
    bytes: Bytes,
}

#[derive(Debug, Clone, PartialEq)]
enum Bytes {
    File(DraftFile),
    Here(Vec<u8>),
}

impl Picture {
    /// The draft's file it is, unless it's kept in the HTML itself.
    pub fn file(&self) -> Option<&DraftFile> {
        match &self.bytes {
            Bytes::File(f) => Some(f),
            Bytes::Here(_) => None,
        }
    }

    pub fn data(&self, state: &AppState) -> Result<Vec<u8>> {
        match &self.bytes {
            Bytes::File(f) => state.db.with(|c| draft_files::for_send(c, f)),
            Bytes::Here(b) => Ok(b.clone()),
        }
    }
}

/// Splits a draft into its HTML, the pictures that shows, and its attachments. A picture
/// taken out of the text again isn't in any of them (its file is kept with the draft, for
/// Ctrl+Z), and an `<img>` for a picture that isn't there goes.
pub fn content(d: &Draft) -> Content {
    let mut pictures: Vec<Picture> = Vec::new();
    let html = sanitize::map_images(&d.own_html(), |src| {
        let kept = src.strip_prefix("cid:");
        let picture = if let Some(cid) = kept {
            let f = d.attachments.iter().find(|f| f.content_id.as_deref().is_some_and(|id| same_id(cid, id)));
            f.map(|f| Picture { cid: decoded(cid), name: f.name.clone(), mime: f.mime.clone(), bytes: Bytes::File(f.clone()) })
        } else {
            data_uri(src).and_then(|(mime, b64)| from_data(mime, b64))
        };
        let Some(p) = picture else { return Img::Drop };
        let answer = if kept.is_some() { Img::Keep } else { Img::Src(format!("cid:{}", p.cid)) };
        if !pictures.iter().any(|x| x.cid == p.cid) {
            pictures.push(p);
        }
        answer
    });
    Content { html, pictures, files: d.attachments.iter().filter(|f| f.content_id.is_none()).cloned().collect() }
}

/// A picture kept in the HTML. Its id comes from what it shows, so a draft saved again
/// doesn't take it for another one.
fn from_data(mime: &str, b64: &str) -> Option<Picture> {
    let bytes = STANDARD.decode(b64).ok()?;
    let hash: String = Sha256::digest(&bytes).iter().take(8).map(|b| format!("{b:02x}")).collect();
    let ext = TYPES.iter().find(|(t, _)| *t == mime)?.1;
    let name = format!("{LOGO}{hash}.{ext}");
    Some(Picture { cid: format!("{name}@peetmail"), name, mime: mime.into(), bytes: Bytes::Here(bytes) })
}

/// A new content id for a picture put in the text, and the name it's sent under.
pub fn new_id(mime: &str) -> (String, String) {
    let mut b = [0u8; 6];
    getrandom::fill(&mut b).expect("OS RNG unavailable");
    let id: String = b.iter().map(|b| format!("{b:02x}")).collect();
    let ext = TYPES.iter().find(|(t, _)| *t == mime).map_or("png", |t| t.1);
    let name = format!("{PASTED}{id}.{ext}");
    (format!("{name}@peetmail"), name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(id: i64, name: &str, cid: Option<&str>) -> DraftFile {
        DraftFile { id, name: name.into(), mime: "image/png".into(), size: 3, content_id: cid.map(String::from) }
    }

    #[test]
    fn the_pictures_a_message_shows_go_with_it_and_no_others() {
        let d = Draft {
            html: r#"<p>See <img src="cid:a@peetmail" width="640"> and <img src="cid:a@peetmail"></p><p><img src="cid:unknown"></p><p><img src="https://x/t.gif">end</p>"#.into(),
            attachments: vec![file(1, "a.png", Some("a@peetmail")), file(2, "deleted.png", Some("b@peetmail")), file(3, "plan.pdf", None)],
            ..Default::default()
        };
        let c = content(&d);
        assert_eq!(c.pictures.iter().map(|p| p.cid.as_str()).collect::<Vec<_>>(), ["a@peetmail"], "once each, and none that was taken out");
        assert_eq!(c.files.iter().map(|f| f.id).collect::<Vec<_>>(), [3]);
        assert_eq!(c.html.matches("<img").count(), 2, "{}", c.html);
        assert!(c.html.contains(r#"src="cid:a@peetmail""#) && c.html.contains(r#"width="640""#), "{}", c.html);
        assert!(!c.html.contains("unknown") && !c.html.contains("https://x"), "{}", c.html);
    }

    #[test]
    fn a_signature_logo_becomes_an_inline_part_with_a_steady_id() {
        let d = Draft { html: r#"<p>Hi</p><div class="peetmail_signature"><p><img src="data:image/png;base64,AAEC"></p></div>"#.into(), ..Default::default() };
        let c = content(&d);
        assert_eq!(c.pictures.len(), 1);
        assert_eq!(c.pictures[0].bytes, Bytes::Here(vec![0, 1, 2]));
        assert!(!c.html.contains("data:"), "{}", c.html);
        assert!(c.html.contains(&format!("cid:{}", c.pictures[0].cid)), "{}", c.html);
        assert_eq!(content(&d).pictures, c.pictures);
        for bad in ["data:image/svg+xml;base64,AAEC", "data:text/html;base64,AAEC", "data:image/png;base64,not base64!"] {
            let d = Draft { html: format!(r#"<p><img src="{bad}">x</p>"#), ..Default::default() };
            let c = content(&d);
            assert!(c.pictures.is_empty() && !c.html.contains("<img"), "{bad}: {}", c.html);
        }
    }

    #[test]
    fn a_picture_is_found_however_the_text_writes_its_id() {
        let html = r#"<p><img src="cid:pic%40host"><img src="cid:a&amp;b@x"></p>"#;
        assert_eq!(reference(html, "pic@host").as_deref(), Some("pic%40host"));
        assert_eq!(reference(html, "a&b@x").as_deref(), Some("a&b@x"));
        assert_eq!(reference(html, "a"), None);
        // It's sent as the text has it, under the id that stands for.
        let d = Draft { html: html.into(), attachments: vec![file(1, "p.png", Some("pic%40host")), file(2, "a.png", Some("a&b@x"))], ..Default::default() };
        let c = content(&d);
        assert_eq!(c.pictures.iter().map(|p| p.cid.as_str()).collect::<Vec<_>>(), ["pic@host", "a&b@x"]);
        // Outlook has written it differently since it came in.
        let again = Draft { html: r#"<img src="cid:pic@host">"#.into(), ..d };
        assert_eq!((content(&again).pictures.len(), content(&again).pictures[0].file().unwrap().id), (1, 1));
        assert!(reference(&again.html, "pic%40host").is_some() && reference(html, "pic@host").is_some());
        assert!(c.html.contains(r#"src="cid:pic%40host""#) && c.html.contains(r#"src="cid:a&amp;b@x""#), "{}", c.html);
    }

    #[test]
    fn new_pictures_have_their_own_names() {
        let (a, b) = (new_id("image/jpeg"), new_id("image/jpeg"));
        assert_ne!(a, b);
        assert!(a.1.ends_with(".jpg") && a.0 == format!("{}@peetmail", a.1));
    }
}
