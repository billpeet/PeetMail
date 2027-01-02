//! Stands in for WhatsApp in debug builds, for the tests (tests/harness/fake-whatsapp.ts):
//! what arrives is fetched from there and what's sent goes there, in the harness's own JSON.
//! Everything between that and the window is the real thing, with a chat bridge or without.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use serde::Deserialize;
use serde_json::{Value, json};
use whatsapp_rust::protobuf::MessageField;
use whatsapp_rust::wacore::proto_helpers::MessageExt;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::Fault;
use crate::device::Device;
use crate::line::{Ack, Result, code};
use crate::say::{Event, Group, Incoming, Me, Person, Span, why};

#[derive(Clone)]
pub struct Phone {
    url: String,
    session: i64,
    http: reqwest::Client,
    me: Arc<Mutex<Option<Me>>>,
    /// Like the library, it's of no use after it was asked to unlink, whatever came of that.
    done: Arc<AtomicBool>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum Happening {
    Code { code: String },
    Linked { pn: String, lid: Option<String> },
    /// `behind`: something is still waiting for this device.
    Connected { #[serde(default)] behind: bool },
    Disconnected,
    History { progress: Option<u32>, #[serde(default)] chats: Vec<Past>, #[serde(default)] push_names: HashMap<String, String>, #[serde(default)] aliases: Vec<(String, String)> },
    Messages { messages: Vec<Msg> },
    Read { chat: String, ids: Vec<String> },
    Contact { id: String, name: String, lid: Option<String> },
    LoggedOut,
    Banned { seconds: u64 },
    Limited,
    /// Nothing is waiting for this device any more.
    CaughtUp,
    /// A chat emptied on the phone, through this second.
    Cleared { chat: String, until: i64 },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Past {
    id: String,
    name: Option<String>,
    #[serde(default)]
    unread: u32,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    people: Vec<String>,
    messages: Vec<Msg>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Msg {
    #[serde(default)]
    chat: String,
    from: Option<String>,
    #[serde(default)]
    from_me: bool,
    id: String,
    /// Seconds since 1970.
    at: i64,
    push_name: Option<String>,
    text: Option<String>,
    quote: Option<Quoted>,
    #[serde(default)]
    mentions: Vec<String>,
    /// A picture of this width and height.
    image: Option<(u32, u32)>,
    document: Option<String>,
    react: Option<(String, String)>,
    edit: Option<(String, String)>,
    revoke: Option<String>,
    vanish: Option<u32>,
}

#[derive(Deserialize)]
struct Quoted {
    id: String,
    from: String,
    text: String,
}

fn say(text: &str) -> wa::Message {
    built!(wa::Message { conversation: Some(text.into()) })
}

impl Msg {
    fn proto(&self) -> wa::Message {
        use wa::message::protocol_message::Type;
        let key = |id: &str| MessageField::some(built!(wa::MessageKey { id: Some(id.into()) }));
        if let Some((id, emoji)) = &self.react {
            let r = built!(wa::message::ReactionMessage { key: key(id), text: Some(emoji.clone()) });
            return built!(wa::Message { reaction_message: MessageField::some(r) });
        }
        if let Some((id, text)) = &self.edit {
            let p = built!(wa::message::ProtocolMessage { key: key(id), r#type: Some(Type::MESSAGE_EDIT), edited_message: MessageField::some(say(text)) });
            return built!(wa::Message { protocol_message: MessageField::some(p) });
        }
        if let Some(id) = &self.revoke {
            let p = built!(wa::message::ProtocolMessage { key: key(id), r#type: Some(Type::REVOKE) });
            return built!(wa::Message { protocol_message: MessageField::some(p) });
        }
        if let Some((w, h)) = self.image {
            let i = built!(wa::message::ImageMessage { width: Some(w), height: Some(h), caption: self.text.clone() });
            return built!(wa::Message { image_message: MessageField::some(i) });
        }
        if let Some(name) = &self.document {
            let d = built!(wa::message::DocumentMessage { file_name: Some(name.clone()), caption: self.text.clone() });
            return built!(wa::Message { document_message: MessageField::some(d) });
        }
        let text = self.text.clone().unwrap_or_default();
        if self.quote.is_none() && self.mentions.is_empty() {
            return say(&text);
        }
        let mut cx = built!(wa::ContextInfo { mentioned_jid: self.mentions.clone() });
        if let Some(q) = &self.quote {
            cx.stanza_id = Some(q.id.clone());
            cx.participant = Some(q.from.clone());
            cx.quoted_message = MessageField::some(say(&q.text));
        }
        let e = built!(wa::message::ExtendedTextMessage { text: Some(text), context_info: MessageField::some(cx) });
        built!(wa::Message { extended_text_message: MessageField::some(e) })
    }

    fn incoming(&self) -> Incoming {
        Incoming {
            chat: self.chat.clone(),
            sender: self.from.clone().unwrap_or_else(|| self.chat.clone()),
            from_me: self.from_me,
            id: self.id.clone(),
            at: self.at,
            push_name: self.push_name.clone(),
            message: self.proto(),
            vanish: self.vanish,
            ..Incoming::default()
        }
    }
}

fn history(progress: Option<u32>, chats: Vec<Past>, push_names: HashMap<String, String>, aliases: Vec<(String, String)>) -> wa::HistorySync {
    let conversation = |c: Past| built!(wa::Conversation {
        id: c.id.clone(),
        name: c.name,
        unread_count: Some(c.unread),
        archived: Some(c.archived),
        participant: c.people.into_iter().map(|p| built!(wa::GroupParticipant { user_jid: p })).collect(),
        // Newest first, as phones do.
        messages: c
            .messages
            .iter()
            .rev()
            .map(|m| built!(wa::HistorySyncMsg {
                message: MessageField::some(built!(wa::WebMessageInfo {
                    key: MessageField::some(built!(wa::MessageKey { remote_jid: Some(c.id.clone()), from_me: Some(m.from_me), id: Some(m.id.clone()), participant: m.from.clone() })),
                    message: MessageField::some(m.proto()),
                    message_timestamp: u64::try_from(m.at).ok(),
                    push_name: m.push_name.clone() })) }))
            .collect() });
    built!(wa::HistorySync {
        progress: progress,
        conversations: chats.into_iter().map(conversation).collect(),
        pushnames: push_names.into_iter().map(|(id, name)| built!(wa::Pushname { id: Some(id), pushname: Some(name) })).collect(),
        phone_number_to_lid_mappings: aliases.into_iter().map(|(lid, pn)| built!(wa::PhoneNumberToLIDMapping { lid_jid: Some(lid), pn_jid: Some(pn) })).collect() })
}

impl Phone {
    /// `url`: where the harness is. `session`: tells one time a phone is linked from another.
    pub fn new(url: String, session: i64) -> Self {
        Self { url, session, http: reqwest::Client::new(), me: Arc::default(), done: Arc::default() }
    }

    pub fn me(&self) -> Option<Me> {
        // The harness only says so when it's linked, and this may have started again since.
        self.me.lock().unwrap().clone().or(Some(Me { pn: "61400000001@s.whatsapp.net".into(), lid: Some("900@lid".into()) }))
    }

    /// Everything the harness has for this session, in order. The next batch is only asked for
    /// once this one is stored: that's how it knows.
    pub(crate) async fn run(self, d: Arc<Device>) {
        let mut after = 0;
        while !d.is_over() && !self.done.load(Ordering::SeqCst) {
            let got = self.http.get(format!("{}/events?session={}&after={after}", self.url, self.session)).send().await;
            let events = match got {
                Ok(r) => r.json::<Vec<Happening>>().await.unwrap_or_else(|e| {
                    log::error!("the fake WhatsApp sent something odd: {e}");
                    vec![]
                }),
                Err(_) => vec![],
            };
            if events.is_empty() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            for e in events {
                if d.is_over() {
                    break;
                }
                after += 1;
                if let Err(e) = self.happen(&d, e).await {
                    log::error!("the fake WhatsApp's event failed: {e}");
                }
            }
        }
    }

    async fn ask(&self, op: &str, mut what: Value) -> Result<Value> {
        what["op"] = op.into();
        what["session"] = self.session.into();
        if self.done.load(Ordering::SeqCst) {
            return Err(code::FAILED.into());
        }
        let failed = |_| code::FAILED.to_string();
        let r = self.http.post(format!("{}/call", self.url)).json(&what).send().await.map_err(failed)?;
        if !r.status().is_success() {
            return Err(code::FAILED.into());
        }
        r.json().await.map_err(failed)
    }

    pub async fn call(&self, op: &str, what: Value) -> Result<()> {
        self.ask(op, what).await.map(|_| ())
    }

    pub async fn unlink(&self) -> bool {
        let confirmed = self.call("unlink", json!({})).await.is_ok();
        self.done.store(true, Ordering::SeqCst);
        confirmed
    }

    /// What the server says to something that was sent. The harness can have it refuse.
    async fn answer(&self, op: &str, what: Value) -> Result<Option<Ack>> {
        let said = self.ask(op, what).await?;
        Ok(Some(Ack { at: said["at"].as_i64(), error: said["refused"].as_str().map(String::from) }))
    }

    pub async fn sent(&self, op: &str, what: Value) -> Result<()> {
        crate::line::confirmed(self.answer(op, what).await?).map(|_| ())
    }

    pub async fn send(&self, chat: &str, id: &str, m: &wa::Message, vanish: u32) -> Result<Option<Ack>> {
        let cx = m.context_info();
        let quote = cx.and_then(|c| c.stanza_id.clone().map(|id| json!({ "id": id, "from": c.participant, "text": c.quoted_message.as_option().and_then(|m| m.text_content()) })));
        self.answer(
            "send",
            json!({
                "chat": chat, "id": id, "vanish": vanish, "quote": quote,
                "text": m.text_content().or(m.get_caption()),
                "mentions": cx.map(|c| c.mentioned_jid.clone()).unwrap_or_default(),
                "image": m.image_message.as_option().map(|i| json!([i.width, i.height, i.mimetype])),
            }),
        )
        .await
    }

    pub async fn group(&self, id: &str) -> Result<Group> {
        let g = self.ask("group", json!({ "id": id })).await?;
        let people = g["people"].as_array().map(|p| p.iter().filter_map(|p| p.as_str().map(String::from)).collect());
        Ok(Group { id: id.into(), subject: g["subject"].as_str().map(String::from), people, vanish: None })
    }

    pub async fn look_up(&self, number: &str) -> Result<Option<String>> {
        Ok(self.ask("lookUp", json!({ "number": number })).await?["id"].as_str().map(String::from))
    }

    pub async fn download(&self, id: &str) -> Result<Option<Vec<u8>>> {
        let got = self.ask("download", json!({ "id": id })).await?;
        Ok(got["data"].as_str().and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok()))
    }

    async fn happen(&self, d: &Arc<Device>, e: Happening) -> std::result::Result<(), Fault> {
        let refused = |why: &str, until| Event::Refused { why: why.into(), until };
        match e {
            Happening::Code { code } => d.code(&code).await,
            Happening::Linked { pn, lid } => {
                let me = Me { pn, lid };
                *self.me.lock().unwrap() = Some(me.clone());
                d.settle(me).await?;
            }
            Happening::Connected { behind } => {
                d.connected().await;
                if !behind {
                    d.tell(Event::CaughtUp).await?;
                }
            }
            Happening::CaughtUp => d.tell(Event::CaughtUp).await?,
            Happening::Disconnected => d.tell(Event::Disconnected).await?,
            Happening::History { progress, chats, push_names, aliases } => d.history(history(progress, chats, push_names, aliases)).await?,
            Happening::Messages { messages } => d.host()?.arrived(messages.iter().map(Msg::incoming).collect()).await?,
            Happening::Read { chat, ids } => d.tell(Event::Read { chat, messages: ids, until: None }).await?,
            Happening::Contact { id, name, lid } => d.tell(Event::People { people: vec![Person { id, saved: Some(name), push: None, lid }] }).await?,
            Happening::LoggedOut => d.tell(Event::LoggedOut).await?,
            Happening::Banned { seconds } => d.tell(refused(why::BANNED, Some(crate::ids::now() + seconds as i64 * 1000))).await?,
            Happening::Limited => d.tell(refused(why::LIMITED, None)).await?,
            Happening::Cleared { chat, until } => d.tell(Event::Cleared { chat, until: Span { through: until * 1000 + 999, with: vec![] }, whole: false }).await?,
        }
        Ok(())
    }
}
