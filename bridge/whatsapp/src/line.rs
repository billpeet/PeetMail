//! What goes to WhatsApp. One way out for everything PeetMail does there, so it's easy to see
//! that it's no more than a person does: nothing here shows the user as online or typing, or
//! looks up more than one number or group at a time.
//!
//! Debug builds can talk to a stand-in instead (fake.rs), for the tests.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use whatsapp_rust::download::DownloadLimits;
use whatsapp_rust::upload::UploadOptions;
use whatsapp_rust::wacore::download::{Downloadable, MediaType};
use whatsapp_rust::wacore::proto_helpers::MessageExt;
use whatsapp_rust::wacore_binary::JidExt;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{Client, EditRequest, Jid, MessageId, MessageRef, ReceiptVisibility, SendOptions, SendRequest};

use crate::ids::{bare_jid, without_numbers};
use crate::say::{Group, Me, Target, Uploaded};

/// Why something didn't work, as a code: it may have to go through a chat bridge, and the app
/// has the words for it.
pub type Result<T> = std::result::Result<T, String>;

pub mod code {
    /// WhatsApp didn't say whether it took it.
    pub const UNCONFIRMED: &str = "unconfirmed";
    /// They haven't written to the user, and WhatsApp limits messages to those.
    pub const STRANGERS: &str = "strangers";
    pub const LATER: &str = "later";
    pub const REFUSED: &str = "refused";
    /// It didn't get as far as that.
    pub const FAILED: &str = "failed";
    pub const TOO_BIG: &str = "tooBig";
    /// WhatsApp doesn't have that file any more.
    pub const GONE: &str = "gone";
    pub const OFFLINE: &str = "offline";
}

/// What WhatsApp's server said to something that was sent.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ack {
    /// When it took it, in seconds since 1970.
    pub at: Option<i64>,
    /// Why it didn't: a number.
    pub error: Option<String>,
}

/// Matches those answers with what they're to. The library says "sent" as soon as it's on its
/// way, and only mentions a refusal in passing.
#[derive(Default)]
pub struct Acks(Mutex<Waiting>);

#[derive(Default)]
struct Waiting {
    waiting: HashMap<String, tokio::sync::oneshot::Sender<Ack>>,
    /// Answers that came before anybody asked.
    early: VecDeque<(String, Ack)>,
}

impl Acks {
    fn all(&self) -> std::sync::MutexGuard<'_, Waiting> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn heard(&self, id: &str, ack: Ack) {
        let mut all = self.all();
        if let Some(who) = all.waiting.remove(id) {
            let _ = who.send(ack);
            return;
        }
        all.early.push_back((id.into(), ack));
        if all.early.len() > 64 {
            all.early.pop_front();
        }
    }

    /// A message is about to go out under this id. What was said about it before is about an
    /// earlier try, and doesn't count for this one.
    fn expect(&self, id: &str) -> tokio::sync::oneshot::Receiver<Ack> {
        let mut all = self.all();
        all.early.retain(|(e, _)| e != id);
        let (tell, answer) = tokio::sync::oneshot::channel();
        all.waiting.insert(id.into(), tell);
        answer
    }

    async fn answered(&self, id: &str, answer: tokio::sync::oneshot::Receiver<Ack>, most: Duration) -> Option<Ack> {
        let said = tokio::time::timeout(most, answer).await.ok().and_then(std::result::Result::ok);
        self.all().waiting.remove(id);
        said
    }

    /// The answer about this message; None when there's none in time.
    pub async fn wait(&self, id: &str, most: Duration) -> Option<Ack> {
        let answer = {
            let mut all = self.all();
            if let Some(i) = all.early.iter().position(|(e, _)| e == id) {
                return all.early.remove(i).map(|e| e.1);
            }
            let (tell, answer) = tokio::sync::oneshot::channel();
            all.waiting.insert(id.into(), tell);
            answer
        };
        self.answered(id, answer, most).await
    }
}

/// How long WhatsApp's answer to a message may take.
const ANSWER: Duration = Duration::from_secs(30);

/// Whether something got there. Returns when.
pub(crate) fn confirmed(ack: Option<Ack>) -> Result<Option<i64>> {
    let Some(ack) = ack else { return Err(code::UNCONFIRMED.into()) };
    let Some(why) = ack.error else { return Ok(ack.at) };
    log::warn!("WhatsApp: refused something that was sent: {}", without_numbers(&why));
    Err(match why.as_str() {
        "463" => code::STRANGERS,
        "429" | "479" | "503" => code::LATER,
        _ => code::REFUSED,
    }
    .into())
}

/// The real thing.
pub struct Real {
    pub client: Arc<Client>,
    pub acks: Acks,
    /// Whether the user has read receipts turned off, once WhatsApp has been asked. Asked again
    /// after each connection: it may have been changed on the phone in between.
    private: tokio::sync::Mutex<Option<bool>>,
}

impl Real {
    async fn confirmed(&self, sent: whatsapp_rust::SendResult) -> Result<Option<i64>> {
        confirmed(self.acks.wait(sent.message_id.as_ref(), ANSWER).await)
    }

    /// Who hears that messages from one person were read. The library only learns of the
    /// user's setting some time after it connects, and says "everybody" until then.
    async fn readers(&self) -> ReceiptVisibility {
        use whatsapp_rust::wacore::iq::privacy::{PrivacyCategory, PrivacyValue};
        let ask = || async {
            let all = self.client.fetch_privacy_settings().await.map_err(|_| ())?;
            match all.get_value(&PrivacyCategory::ReadReceipts) {
                Some(PrivacyValue::None) => Ok(true),
                Some(PrivacyValue::All) => Ok(false),
                _ => Err(()),
            }
        };
        let mut private = self.private.lock().await;
        if private.is_none() {
            *private = ask().await.ok();
        }
        match *private {
            // Turned off on the phone while connected: that the library does hear of.
            Some(false) => ReceiptVisibility::AccountPrivacy,
            Some(true) | None => ReceiptVisibility::SelfOnly,
        }
    }

    /// Connected, for the first time or again.
    pub async fn anew(&self) {
        *self.private.lock().await = None;
    }
}

#[derive(Clone)]
pub enum Line {
    Real(Arc<Real>),
    #[cfg(debug_assertions)]
    Fake(crate::fake::Phone),
}

/// The library's own words can name accounts.
fn failed(what: &str) -> impl Fn(&dyn std::error::Error) -> String + '_ {
    move |e| {
        log::warn!("WhatsApp: {what} failed: {}", without_numbers(&e.to_string()));
        code::FAILED.into()
    }
}

fn jid(id: &str) -> Result<Jid> {
    id.parse().map_err(|_| code::FAILED.into())
}

fn id_of(id: &str) -> Result<MessageId> {
    MessageId::new(id).map_err(|_| code::FAILED.into())
}

/// The file in a message.
fn file(m: &wa::Message) -> Option<&dyn Downloadable> {
    let m = m.get_base_message();
    if let Some(i) = m.image_message.as_option() {
        return Some(i);
    }
    if let Some(v) = m.video_message.as_option().or(m.ptv_message.as_option()) {
        return Some(v);
    }
    if let Some(a) = m.audio_message.as_option() {
        return Some(a);
    }
    if let Some(d) = m.document_message.as_option() {
        return Some(d);
    }
    m.sticker_message.as_option().map(|s| s as &dyn Downloadable)
}

impl Line {
    pub fn real(client: Arc<Client>) -> Self {
        Self::Real(Arc::new(Real { client, acks: Acks::default(), private: tokio::sync::Mutex::default() }))
    }

    /// Whose device this is, once that's known.
    pub fn me(&self) -> Option<Me> {
        match self {
            Self::Real(l) => Some(Me { pn: l.client.pn().and_then(|j| bare_jid(&j))?, lid: l.client.lid().and_then(|j| bare_jid(&j)) }),
            #[cfg(debug_assertions)]
            Self::Fake(p) => p.me(),
        }
    }

    /// Sends a message. Returns when WhatsApp took it, in seconds.
    pub async fn send(&self, chat: &str, id: &str, message: wa::Message, vanish: u32) -> Result<Option<i64>> {
        match self {
            Self::Real(l) => {
                let mut options = SendOptions::default().with_message_id(id_of(id)?);
                if vanish > 0 {
                    options = options.with_ephemeral_expiration(vanish);
                }
                let chat = jid(chat)?;
                let answer = l.acks.expect(id);
                if let Err(e) = l.client.send(SendRequest::new(&chat, message).with_options(options)).await {
                    l.acks.all().waiting.remove(id);
                    return Err(failed("sending")(&e));
                }
                confirmed(l.acks.answered(id, answer, ANSWER).await)
            }
            #[cfg(debug_assertions)]
            Self::Fake(p) => confirmed(p.send(chat, id, &message, vanish).await?),
        }
    }

    /// Returns when WhatsApp took it, in seconds.
    pub async fn react(&self, t: &Target, emoji: &str) -> Result<Option<i64>> {
        match self {
            Self::Real(l) => {
                let (chat, author) = (jid(&t.chat)?, jid(&t.author)?);
                // The library knows what a group may know me by.
                let author = (!t.mine).then_some(&author);
                let target = MessageRef::new(&chat, id_of(&t.id)?, author, t.mine).map_err(|e| failed("reacting")(&e))?;
                let sent = l.client.send_reaction(&target, emoji).await.map_err(|e| failed("reacting")(&e))?;
                l.confirmed(sent).await
            }
            #[cfg(debug_assertions)]
            Self::Fake(p) => p.sent("react", serde_json::json!({ "chat": t.chat, "id": t.id, "author": t.author, "emoji": emoji })).await.map(|()| None),
        }
    }

    pub async fn edit(&self, t: &Target, message: wa::Message) -> Result<()> {
        match self {
            Self::Real(l) => {
                let chat = jid(&t.chat)?;
                let target = MessageRef::new(&chat, id_of(&t.id)?, None, true).map_err(|e| failed("editing")(&e))?;
                let sent = l.client.edit_message(EditRequest::new(target, message)).await.map_err(|e| failed("editing")(&e))?;
                l.confirmed(sent).await.map(|_| ())
            }
            #[cfg(debug_assertions)]
            Self::Fake(p) => p.sent("edit", serde_json::json!({ "chat": t.chat, "id": t.id, "text": message.text_content() })).await,
        }
    }

    pub async fn revoke(&self, t: &Target) -> Result<()> {
        match self {
            Self::Real(l) => {
                let chat = jid(&t.chat)?;
                let target = MessageRef::new(&chat, id_of(&t.id)?, None, true).map_err(|e| failed("deleting")(&e))?;
                let sent = l.client.revoke_message(&target).await.map_err(|e| failed("deleting")(&e))?;
                l.confirmed(sent).await.map(|_| ())
            }
            #[cfg(debug_assertions)]
            Self::Fake(p) => p.sent("revoke", serde_json::json!({ "chat": t.chat, "id": t.id })).await,
        }
    }

    /// Read receipts, unless the user has those turned off in WhatsApp: the library asks.
    pub async fn read(&self, chat: &str, author: &str, ids: &[String]) -> Result<()> {
        match self {
            Self::Real(l) => {
                let (chat, author) = (jid(chat)?, jid(author)?);
                let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
                // Groups show them whatever the setting.
                let who = if chat.is_group() { ReceiptVisibility::AccountPrivacy } else { l.readers().await };
                l.client.mark_as_read_with_visibility(&chat, chat.is_group().then_some(&author), &ids, who).await.map_err(|e| failed("marking as read")(&e))
            }
            #[cfg(debug_assertions)]
            Self::Fake(p) => p.call("read", serde_json::json!({ "chat": chat, "author": author, "ids": ids })).await,
        }
    }

    /// Shows a chat as read or unread on the user's other devices. Nobody else hears of it.
    pub async fn flag(&self, chat: &str, unread: bool) -> Result<()> {
        match self {
            Self::Real(l) => l.client.chat_actions().mark_chat_as_read(&jid(chat)?, !unread, None).await.map_err(|e| failed("marking")(&e)),
            #[cfg(debug_assertions)]
            Self::Fake(p) => p.call("flag", serde_json::json!({ "chat": chat, "unread": unread })).await,
        }
    }

    /// Whether a group goes by ids that hide people's numbers; None when that isn't known. The
    /// library has to know before it sends anything there, so this is no extra request.
    pub async fn hides(&self, chat: &str) -> Result<Option<bool>> {
        match self {
            Self::Real(l) => {
                let chat = jid(chat)?;
                if !chat.is_group() {
                    return Ok(None);
                }
                let group = l.client.groups().routing_info(&chat).await.map_err(|e| failed("looking up a group")(&e))?;
                Ok(Some(matches!(group.addressing_mode, whatsapp_rust::wacore::types::message::AddressingMode::Lid)))
            }
            #[cfg(debug_assertions)]
            Self::Fake(_) => Ok(None),
        }
    }

    pub async fn group(&self, id: &str) -> Result<Group> {
        match self {
            Self::Real(l) => {
                let g = l.client.groups().fetch_metadata(&jid(id)?).await.map_err(|e| failed("looking up a group")(&e))?;
                Ok(Group {
                    id: id.into(),
                    subject: g.subject,
                    people: Some(g.participants.iter().map(|p| p.phone_number.as_ref().unwrap_or(&p.jid).to_non_ad_string()).collect()),
                    vanish: Some(g.ephemeral.and_then(|e| e.expiration).unwrap_or(0)),
                })
            }
            #[cfg(debug_assertions)]
            Self::Fake(p) => p.group(id).await,
        }
    }

    /// Whether somebody with this number is on WhatsApp, and the id they go by.
    pub async fn look_up(&self, number: &str) -> Result<Option<String>> {
        match self {
            Self::Real(l) => {
                let found = l.client.contacts().is_on_whatsapp(&[Jid::pn(number)]).await.map_err(|e| failed("looking up the number")(&e))?;
                Ok(found.into_iter().find(|r| r.is_registered).map(|r| r.pn_jid.unwrap_or(r.jid).to_non_ad_string()))
            }
            #[cfg(debug_assertions)]
            Self::Fake(p) => p.look_up(number).await,
        }
    }

    /// The file in a message; None when WhatsApp doesn't have it any more, or there's none.
    /// `id` is for the stand-in only.
    pub async fn download(&self, m: &wa::Message, id: &str, most: u64) -> Result<Option<Vec<u8>>> {
        use whatsapp_rust::download::ClientDownloadError as E;
        let Some(file) = file(m) else { return Ok(None) };
        if file.file_length().is_some_and(|n| n > most) {
            return Err(code::TOO_BIG.into());
        }
        #[cfg(not(debug_assertions))]
        let _ = id;
        match self {
            Self::Real(l) => match l.client.download(file, DownloadLimits::new(most + 1024, most)).await {
                Ok(bytes) => Ok(Some(bytes)),
                Err(E::ReferenceRejected(_) | E::NoHostsAfterRefresh(_) | E::Preparation(_)) => Ok(None),
                Err(e) => Err(failed("downloading")(&e)),
            },
            #[cfg(debug_assertions)]
            Self::Fake(p) => p.download(id).await,
        }
    }

    pub async fn upload(&self, jpeg: Vec<u8>) -> Result<Uploaded> {
        match self {
            Self::Real(l) => {
                let u = l.client.upload(jpeg, MediaType::Image, UploadOptions::default()).await.map_err(|e| failed("sending the picture")(&e))?;
                Ok(Uploaded {
                    url: u.url,
                    direct_path: u.direct_path,
                    media_key: u.media_key.to_vec(),
                    file_enc_sha256: u.file_enc_sha256.to_vec(),
                    file_sha256: u.file_sha256.to_vec(),
                    file_length: u.file_length,
                    media_key_timestamp: u.media_key_timestamp,
                })
            }
            #[cfg(debug_assertions)]
            Self::Fake(_) => Ok(Uploaded { file_length: jpeg.len() as u64, ..Uploaded::default() }),
        }
    }

    /// The phone has said yes to this device, whatever's been made of that here.
    pub fn paired(&self) -> bool {
        match self {
            Self::Real(l) => l.client.pn().is_some(),
            #[cfg(debug_assertions)]
            Self::Fake(_) => false,
        }
    }

    /// Done once the session's file isn't held open any more.
    pub fn released(&self) -> Option<whatsapp_rust::StoreRelease> {
        match self {
            Self::Real(l) => Some(l.client.store_release()),
            #[cfg(debug_assertions)]
            Self::Fake(_) => None,
        }
    }

    /// Takes this device off the phone's list. False when WhatsApp didn't confirm it. Either way
    /// the library is done after this, and says that it was logged out: whoever goes on has to open
    /// the session anew, and hears then whether it's still linked.
    pub async fn unlink(&self) -> bool {
        match self {
            Self::Real(l) => {
                use whatsapp_rust::client::DeregistrationOutcome;
                let done = tokio::time::timeout(Duration::from_secs(15), l.client.logout()).await;
                done.is_ok_and(|r| matches!(r.deregistration, DeregistrationOutcome::Confirmed))
            }
            #[cfg(debug_assertions)]
            Self::Fake(p) => p.unlink().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_answer_finds_its_message_whichever_comes_first() {
        let acks = Acks::default();
        let short = Duration::from_millis(20);
        let took = Ack { at: Some(5), error: None };
        acks.heard("before", took.clone());
        assert_eq!(acks.wait("before", short).await, Some(took.clone()));
        assert_eq!(acks.wait("before", short).await, None, "one answer each");
        let (a, ()) = tokio::join!(acks.wait("after", Duration::from_secs(5)), async {
            acks.heard("another", Ack::default());
            acks.heard("after", took.clone());
        });
        assert_eq!(a, Some(took));
        assert!(acks.all().waiting.is_empty());
        for n in 0..200 {
            acks.heard(&n.to_string(), Ack::default());
        }
        assert_eq!(acks.all().early.len(), 64);
    }

    #[tokio::test]
    async fn a_late_answer_to_one_try_isnt_taken_for_the_next() {
        let acks = Acks::default();
        let no = Ack { at: None, error: Some("503".into()) };
        assert_eq!(acks.answered("m", acks.expect("m"), Duration::from_millis(5)).await, None);
        acks.heard("m", no);
        let again = acks.expect("m");
        let took = Ack { at: Some(9), error: None };
        acks.heard("m", took.clone());
        assert_eq!(acks.answered("m", again, Duration::from_secs(5)).await, Some(took));
    }

    #[test]
    fn only_what_whatsapp_took_counts_as_sent() {
        assert_eq!(confirmed(Some(Ack { at: Some(7), error: None })).unwrap(), Some(7));
        assert_eq!(confirmed(None).unwrap_err(), code::UNCONFIRMED);
        let refused = |why: &str| confirmed(Some(Ack { at: Some(7), error: Some(why.into()) })).unwrap_err();
        assert_eq!(["463", "503", "404"].map(refused), [code::STRANGERS, code::LATER, code::REFUSED]);
    }
}
