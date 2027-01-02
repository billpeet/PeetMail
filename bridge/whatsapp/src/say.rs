//! What happens on a linked device, in words of our own, and what came of something the user
//! did. WhatsApp's messages themselves stay as they are (protobuf, in base64 where it's JSON):
//! it adds to them all the time, and whoever reads them later may know more.
//!
//! These go into the chat bridge's log and stay there for years. So nothing here may change its
//! meaning, and what's added has to have a default. `tests::what_was_said_before_is_understood`
//! has one of each.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use whatsapp_rust::protobuf::{Message as _, MessageField};
use whatsapp_rust::wacore::proto_helpers::MessageExt;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::ids::bare;

/// Me, by the two ids WhatsApp has for everybody.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Me {
    pub pn: String,
    pub lid: Option<String>,
}

impl Me {
    pub fn is(&self, id: &str) -> bool {
        id == self.pn || self.lid.as_deref() == Some(id)
    }
}

/// Bytes, which JSON doesn't have.
mod bytes {
    use super::{Deserialize, Deserializer, Engine, STANDARD, Serializer};

    pub fn serialize<S: Serializer>(b: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(b))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        STANDARD.decode(String::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

macro_rules! protobuf {
    ($name:ident, $t:ty) => {
        pub mod $name {
            use super::*;

            pub fn serialize<S: Serializer>(m: &$t, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(&STANDARD.encode(m.encode_to_vec()))
            }
            pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<$t, D::Error> {
                <$t>::decode_from_slice(&bytes::deserialize(d)?).map_err(serde::de::Error::custom)
            }
        }
    };
}
protobuf!(message, wa::Message);
protobuf!(web_message, wa::WebMessageInfo);
protobuf!(conversation, wa::Conversation);

fn no(b: &bool) -> bool {
    !b
}

/// A picture in a message, for a chat bridge to store: it knows nothing of protobufs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Pic {
    #[serde(rename = "type", default)]
    pub mime: String,
    #[serde(default)]
    pub size: u64,
}

impl Pic {
    /// The one in this message, if PeetMail shows it.
    fn of(m: &wa::Message) -> Option<Self> {
        if m.is_view_once() {
            return None;
        }
        let m = m.get_base_message();
        if let Some(i) = m.image_message.as_option() {
            return Some(Self { mime: i.mimetype.clone().unwrap_or_else(|| "image/jpeg".into()), size: i.file_length.unwrap_or(0) });
        }
        let s = m.sticker_message.as_option().filter(|s| s.is_lottie != Some(true))?;
        Some(Self { mime: s.mimetype.clone().unwrap_or_else(|| "image/webp".into()), size: s.file_length.unwrap_or(0) })
    }
}

/// A message on its way in, from somebody or from here.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Incoming {
    /// As WhatsApp addressed them.
    pub chat: String,
    pub sender: String,
    #[serde(default, skip_serializing_if = "no")]
    pub from_me: bool,
    pub id: String,
    /// Seconds since 1970, which is all WhatsApp says.
    pub at: i64,
    /// What the sender calls themselves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_name: Option<String>,
    #[serde(with = "message")]
    pub message: wa::Message,
    /// Ids that turned out to be a number: (lid, pn).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<(String, String)>,
    /// It disappears after so many seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vanish: Option<u32>,
    /// WhatsApp says an administrator of the group is behind this.
    #[serde(default, skip_serializing_if = "no")]
    pub by_admin: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<Pic>,
}

/// What's known of a group.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Group {
    pub id: String,
    pub subject: Option<String>,
    /// Everyone in it, me included; None when that isn't known.
    pub people: Option<Vec<String>>,
    pub vanish: Option<u32>,
}

/// Something that happened in a group.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Change {
    pub chat: String,
    /// A name of its own, so that it's only told once.
    pub id: String,
    /// In seconds.
    pub at: i64,
    /// Who did it, if that was somebody.
    pub by: Option<String>,
    pub subject: Option<String>,
    pub came: Vec<String>,
    pub left: Vec<String>,
    pub vanish: Option<u32>,
}

/// What somebody is called, and which hidden id is theirs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Person {
    pub id: String,
    /// In the phone's contacts. A group's name is one too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved: Option<String>,
    /// As they call themselves.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub push: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lid: Option<String>,
}

/// How far something done on the phone goes. WhatsApp's times are whole seconds, so for the
/// last one it names the messages.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Span {
    /// Everything up to and with this, in milliseconds.
    pub through: i64,
    /// And these, from the second after.
    pub with: Vec<String>,
}

/// A message in the phone's history.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PastMessage {
    pub chat: String,
    pub id: String,
    #[serde(with = "web_message")]
    pub message: wa::WebMessageInfo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<Pic>,
    /// It says something else than it did at first. Only known of what a PC kept.
    #[serde(default, skip_serializing_if = "no")]
    pub edited: bool,
}

/// A chat in the phone's history, or a part of one.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Past {
    pub chat: String,
    /// How the phone had it, without its messages. Only with the last part.
    #[serde(with = "conversation", default, skip_serializing_if = "blank")]
    pub conversation: wa::Conversation,
    /// The newest first, as phones send them.
    #[serde(default, deserialize_with = "each")]
    pub messages: Vec<PastMessage>,
}

fn blank(c: &wa::Conversation) -> bool {
    *c == wa::Conversation::default()
}

/// One that isn't understood is left out, and not the rest with it.
fn each<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<PastMessage>, D::Error> {
    let all = Vec::<serde_json::Value>::deserialize(d)?;
    Ok(all.into_iter().filter_map(|v| serde_json::from_value(v).inspect_err(|_| log::error!("WhatsApp: a message in the history wasn't understood")).ok()).collect())
}

impl Past {
    /// Out of what a phone sends.
    pub fn of(mut c: wa::Conversation) -> Self {
        let chat = c.id.clone();
        let one = |m: wa::HistorySyncMsg| {
            let w = m.message.into_option()?;
            let picture = w.message.as_option().and_then(Pic::of);
            Some(PastMessage { chat: chat.clone(), id: w.key.as_option()?.id.clone()?, message: w, picture, edited: false })
        };
        let messages = std::mem::take(&mut c.messages).into_iter().filter_map(one).collect();
        Self { chat: chat.clone(), conversation: c, messages }
    }

    /// And back.
    pub fn into_conversation(self) -> wa::Conversation {
        let mut c = self.conversation;
        c.id = self.chat;
        c.messages = self.messages.into_iter().map(|m| built!(wa::HistorySyncMsg { message: MessageField::some(m.message) })).collect();
        c
    }
}

/// Why WhatsApp doesn't let this device in, or it had better stay away.
pub mod why {
    pub const LIMITED: &str = "limited";
    pub const BANNED: &str = "banned";
    pub const REPLACED: &str = "replaced";
    pub const OUTDATED: &str = "outdated";
    pub const REFUSED: &str = "refused";
}

/// Something that happened.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Event {
    // How it's going.
    Code { code: String },
    /// Linking didn't work: "unscanned" or "other".
    Failed { why: String },
    Connected,
    Disconnected,
    /// Everything that was waiting for this device when it connected is here.
    CaughtUp,
    /// The phone let go of this device.
    LoggedOut,
    /// It has to stop, and only the user starts it again. `until`: in milliseconds.
    Refused { why: String, #[serde(default)] until: Option<i64> },
    /// How the phone's history is coming: "fetching", with a percentage, "done", or "failed" when
    /// some of it is missing. That's tried again.
    History { state: String, #[serde(default)] progress: Option<u32> },
    /// The user mustn't write to people who haven't written to them, for now; or with None, may
    /// again. In milliseconds.
    Restricted { until: Option<i64> },

    // What has to be kept.
    Linked { #[serde(flatten)] me: Me },
    Message { message: Box<Incoming> },
    /// `more`: the rest of this chat follows, and what the phone says of the chat.
    Past { past: Box<Past>, #[serde(default, skip_serializing_if = "no")] more: bool },
    /// One that can't be read, yet or at all. `once`: it's to be looked at once, on the phone.
    Unreadable { message: Box<Incoming>, #[serde(default)] once: bool },
    /// Read on another device: these, or everything up to a point.
    Read { chat: String, #[serde(default)] messages: Vec<String>, #[serde(default)] until: Option<Span> },
    Unread { chat: String },
    People { people: Vec<Person> },
    Group { group: Group },
    Changed { change: Change },
    Muted { chat: String, muted: bool, #[serde(default)] until: Option<i64> },
    /// None: not any more.
    Archived { chat: String, until: Option<Span> },
    /// Emptied on the phone, or with `whole` deleted there.
    Cleared { chat: String, until: Span, whole: bool },
    Removed { chat: String, message: String },
}

impl Event {
    /// Whether it's lost if nobody keeps it.
    pub fn lasts(&self) -> bool {
        use Event::*;
        !matches!(self, Code { .. } | Failed { .. } | Connected | Disconnected | CaughtUp | LoggedOut | Refused { .. } | History { .. } | Restricted { .. })
    }

    pub fn message(mut m: Incoming) -> Self {
        m.picture = Pic::of(&m.message);
        Self::Message { message: Box::new(m) }
    }
}

// ---------- what the user does ----------

/// A message somebody can answer, react to, change or delete, as WhatsApp addresses it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Target {
    pub chat: String,
    pub id: String,
    pub author: String,
    pub mine: bool,
}

/// A picture that's been handed over, and how to refer to it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Uploaded {
    pub url: String,
    pub direct_path: String,
    #[serde(with = "bytes")]
    pub media_key: Vec<u8>,
    #[serde(with = "bytes")]
    pub file_enc_sha256: Vec<u8>,
    #[serde(with = "bytes")]
    pub file_sha256: Vec<u8>,
    pub file_length: u64,
    pub media_key_timestamp: i64,
}

/// A file in a message, as a chat bridge asks for it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Wanted {
    #[serde(with = "bytes")]
    message: Vec<u8>,
    pub id: String,
    /// It's as it was in the phone's history (`PastMessage`).
    #[serde(default, skip_serializing_if = "no")]
    past: bool,
}

impl Wanted {
    pub fn new(m: &wa::Message, id: &str) -> Self {
        Self { message: m.encode_to_vec(), id: id.into(), past: false }
    }

    pub fn message(&self) -> Option<wa::Message> {
        if self.past {
            return wa::WebMessageInfo::decode_from_slice(&self.message).ok()?.message.into_option();
        }
        wa::Message::decode_from_slice(&self.message).ok()
    }
}

/// What the user wants done. `images` and `file` are called that for the chat bridge, which
/// brings files by another way. And none of these has an `id`: that's the request's own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Op {
    Send { chat: String, message_id: String, #[serde(with = "message")] message: wa::Message, vanish: u32 },
    Edit { target: Target, #[serde(with = "message")] message: wa::Message },
    Delete { target: Target },
    React { target: Target, emoji: String },
    Read { chat: String, author: String, messages: Vec<String> },
    Flag { chat: String, unread: bool },
    Hides { chat: String },
    Group { chat: String },
    LookUp { number: String },
    Download { file: Wanted },
    Upload { images: Vec<Jpeg> },
    Unlink,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Jpeg {
    #[serde(with = "bytes")]
    pub data: Vec<u8>,
}

/// What came of it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Got {
    /// When WhatsApp took it, in seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hides: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<Group>,
    /// Who has that number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uploaded: Option<Uploaded>,
    /// As another of the user's devices would have heard of it: WhatsApp doesn't tell one what
    /// it did itself. A chat bridge writes this in its log.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<Event>,
}

/// Something I sent, as it's heard.
pub fn sent(me: &Me, chat: &str, id: &str, at: i64, message: wa::Message, vanish: Option<u32>) -> Incoming {
    Incoming { chat: chat.into(), sender: me.pn.clone(), from_me: true, id: id.into(), at, message, vanish, ..Incoming::default() }
}

/// A change to one of my messages (`Some`), or taking it back.
pub fn changed(me: &Me, t: &Target, new: Option<wa::Message>, at: i64) -> Incoming {
    use wa::message::protocol_message::Type;
    let key = MessageField::some(built!(wa::MessageKey { id: Some(t.id.clone()), from_me: Some(true) }));
    let kind = if new.is_some() { Type::MESSAGE_EDIT } else { Type::REVOKE };
    let edited = new.map_or_else(MessageField::none, MessageField::some);
    let p = built!(wa::message::ProtocolMessage { key: key, r#type: Some(kind), edited_message: edited });
    sent(me, &t.chat, "", at, built!(wa::Message { protocol_message: MessageField::some(p) }), None)
}

/// My reaction. `at` in milliseconds.
pub fn reacted(me: &Me, t: &Target, emoji: &str, at: i64) -> Incoming {
    let key = MessageField::some(built!(wa::MessageKey { id: Some(t.id.clone()), from_me: Some(t.mine) }));
    let r = built!(wa::message::ReactionMessage { key: key, text: Some(emoji.into()), sender_timestamp_ms: Some(at) });
    sent(me, &t.chat, "", at / 1000, built!(wa::Message { reaction_message: MessageField::some(r) }), None)
}

/// Whichever of two ids is which, as a person: the number, if there is one.
pub fn person(a: Option<String>, b: Option<String>) -> Option<Person> {
    let all: Vec<String> = [a, b].into_iter().flatten().filter_map(|i| bare(&i)).collect();
    let find = |end: &str| all.iter().find(|i| i.ends_with(end)).cloned();
    let (lid, pn) = (find("@lid"), find("@s.whatsapp.net"));
    match (pn, lid) {
        (Some(pn), lid) => Some(Person { id: pn, lid, ..Person::default() }),
        (None, Some(lid)) => Some(Person { id: lid, ..Person::default() }),
        (None, None) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn text(t: &str) -> wa::Message {
        built!(wa::Message { conversation: Some(t.into()) })
    }

    /// As the first version wrote them. Never change these: they're in people's logs.
    #[test]
    fn what_was_said_before_is_understood() {
        // conversation: "hi"
        let hi = "CgJoaQ==";
        let all: Vec<(Value, Event)> = vec![
            (json!({ "type": "linked", "pn": "1@s.whatsapp.net", "lid": "9@lid" }), Event::Linked { me: Me { pn: "1@s.whatsapp.net".into(), lid: Some("9@lid".into()) } }),
            (
                json!({ "type": "message", "message": { "chat": "2@s.whatsapp.net", "sender": "2@s.whatsapp.net", "id": "A", "at": 5, "pushName": "Sam", "message": hi, "aliases": [["8@lid", "2@s.whatsapp.net"]], "vanish": 60 } }),
                Event::message(Incoming { chat: "2@s.whatsapp.net".into(), sender: "2@s.whatsapp.net".into(), id: "A".into(), at: 5, push_name: Some("Sam".into()), message: text("hi"), aliases: vec![("8@lid".into(), "2@s.whatsapp.net".into())], vanish: Some(60), ..Incoming::default() }),
            ),
            (
                // key: { id: "A" }, message: { conversation: "hi" }, messageTimestamp: 5; and a chat with id "c@g.us" and name "Crew".
                json!({ "type": "past", "past": { "chat": "c@g.us", "conversation": "CgZjQGcudXNqBENyZXc=", "messages": [{ "chat": "c@g.us", "id": "A", "message": "CgMaAUESBAoCaGkYBQ==" }] } }),
                Event::Past {
                    past: Box::new(Past {
                        chat: "c@g.us".into(),
                        conversation: built!(wa::Conversation { id: "c@g.us".into(), name: Some("Crew".into()) }),
                        messages: vec![PastMessage {
                            chat: "c@g.us".into(),
                            id: "A".into(),
                            message: built!(wa::WebMessageInfo { key: MessageField::some(built!(wa::MessageKey { id: Some("A".into()) })), message: MessageField::some(text("hi")), message_timestamp: Some(5) }),
                            picture: None,
                            edited: false,
                        }],
                    }),
                    more: false,
                },
            ),
            (
                json!({ "type": "unreadable", "message": { "chat": "c", "sender": "s", "id": "A", "at": 5, "message": "" }, "once": true }),
                Event::Unreadable { message: Box::new(Incoming { chat: "c".into(), sender: "s".into(), id: "A".into(), at: 5, ..Incoming::default() }), once: true },
            ),
            (json!({ "type": "read", "chat": "c", "messages": ["A"], "until": null }), Event::Read { chat: "c".into(), messages: vec!["A".into()], until: None }),
            (json!({ "type": "unread", "chat": "c" }), Event::Unread { chat: "c".into() }),
            (json!({ "type": "people", "people": [{ "id": "a", "saved": "Ann", "lid": "b" }] }), Event::People { people: vec![Person { id: "a".into(), saved: Some("Ann".into()), push: None, lid: Some("b".into()) }] }),
            (json!({ "type": "group", "group": { "id": "g", "subject": "Crew", "people": ["a"], "vanish": 0 } }), Event::Group { group: Group { id: "g".into(), subject: Some("Crew".into()), people: Some(vec!["a".into()]), vanish: Some(0) } }),
            (
                json!({ "type": "changed", "change": { "chat": "g", "id": "e", "at": 4, "by": "a", "subject": null, "came": ["b"], "left": [], "vanish": null } }),
                Event::Changed { change: Change { chat: "g".into(), id: "e".into(), at: 4, by: Some("a".into()), came: vec!["b".into()], ..Change::default() } },
            ),
            (json!({ "type": "muted", "chat": "c", "muted": true, "until": 7 }), Event::Muted { chat: "c".into(), muted: true, until: Some(7) }),
            (json!({ "type": "archived", "chat": "c", "until": { "through": 7, "with": ["A"] } }), Event::Archived { chat: "c".into(), until: Some(Span { through: 7, with: vec!["A".into()] }) }),
            (json!({ "type": "cleared", "chat": "c", "until": { "through": 7, "with": [] }, "whole": true }), Event::Cleared { chat: "c".into(), until: Span { through: 7, with: vec![] }, whole: true }),
            (json!({ "type": "removed", "chat": "c", "message": "A" }), Event::Removed { chat: "c".into(), message: "A".into() }),
        ];
        for (was, event) in all {
            assert!(event.lasts(), "{was}");
            assert_eq!(serde_json::from_value::<Event>(was.clone()).unwrap(), event);
            assert_eq!(serde_json::to_value(&event).unwrap(), was);
        }
        assert!(!serde_json::from_value::<Event>(json!({ "type": "refused", "why": "banned", "until": 5 })).unwrap().lasts());
    }

    #[test]
    fn a_chats_history_comes_back_as_it_was() {
        let image = built!(wa::message::ImageMessage { mimetype: Some("image/png".into()), file_length: Some(9) });
        let m = |id: &str, m: wa::Message| built!(wa::HistorySyncMsg { message: MessageField::some(built!(wa::WebMessageInfo { key: MessageField::some(built!(wa::MessageKey { id: Some(id.into()) })), message: MessageField::some(m), message_timestamp: Some(5) })) });
        let c = built!(wa::Conversation { id: "c@g.us".into(), name: Some("Crew".into()), unread_count: Some(2), messages: vec![m("B", built!(wa::Message { image_message: MessageField::some(image) })), m("A", text("hi"))] });
        let past = Past::of(c.clone());
        assert_eq!(past.messages.iter().map(|m| (m.id.as_str(), m.picture.clone())).collect::<Vec<_>>(), [("B", Some(Pic { mime: "image/png".into(), size: 9 })), ("A", None)]);
        let v = serde_json::to_value(Event::Past { past: Box::new(past), more: false }).unwrap();
        let Event::Past { past, .. } = serde_json::from_value(v.clone()).unwrap() else { panic!() };
        assert_eq!(past.into_conversation(), c);
        // A chat bridge takes it apart, and one that got damaged takes nothing else along.
        let mut v = v;
        v["past"]["messages"][0]["message"] = "?".into();
        let Event::Past { past, .. } = serde_json::from_value(v).unwrap() else { panic!() };
        assert_eq!(past.messages.len(), 1);
        let part = json!({ "type": "past", "more": true, "past": { "chat": "c@g.us", "messages": [] } });
        assert!(matches!(serde_json::from_value(part).unwrap(), Event::Past { more: true, .. }));
    }

    /// A chat bridge has nothing else to ask for it by.
    #[test]
    fn a_picture_can_be_asked_for_by_the_message_as_it_came() {
        let image = built!(wa::Message { image_message: MessageField::some(built!(wa::message::ImageMessage { width: Some(7) })) });
        let w = built!(wa::WebMessageInfo { message: MessageField::some(image.clone()) });
        let past = serde_json::to_value(PastMessage { chat: "c".into(), id: "A".into(), message: w, picture: None, edited: false }).unwrap();
        let wanted = |v: Value| serde_json::from_value::<Wanted>(v).unwrap().message();
        assert_eq!(wanted(json!({ "message": past["message"], "id": "A", "past": true })), Some(image.clone()));
        assert_eq!(wanted(serde_json::to_value(Wanted::new(&image, "A")).unwrap()), Some(image));
    }

    #[test]
    fn what_i_did_is_heard_like_anything_else() {
        let me = Me { pn: "1@s.whatsapp.net".into(), lid: None };
        let t = Target { chat: "c@g.us".into(), id: "A".into(), author: me.pn.clone(), mine: true };
        let e = changed(&me, &t, Some(text("new")), 5);
        let p = e.message.protocol_message.as_option().unwrap();
        assert_eq!((p.key.as_option().unwrap().id.as_deref(), p.edited_message.as_option().and_then(|m| m.text_content())), (Some("A"), Some("new")));
        assert!(e.from_me && e.sender == me.pn && e.at == 5);
        assert!(changed(&me, &t, None, 5).message.protocol_message.as_option().unwrap().edited_message.as_option().is_none());
        let r = reacted(&me, &t, "👍", 5_123);
        assert_eq!(r.message.reaction_message.as_option().and_then(|r| r.sender_timestamp_ms), Some(5_123));
    }

    #[test]
    fn somebody_goes_by_their_number() {
        let (pn, lid) = ("2@s.whatsapp.net".to_string(), "8@lid".to_string());
        let both = Some(Person { id: pn.clone(), lid: Some(lid.clone()), ..Person::default() });
        assert_eq!(person(Some(lid.clone()), Some(pn.clone())), both);
        assert_eq!(person(Some(pn), Some(lid.clone())), both);
        assert_eq!(person(Some(lid.clone()), None).unwrap().id, lid);
        assert_eq!(person(Some("x@newsletter".into()), None), None);
    }
}
