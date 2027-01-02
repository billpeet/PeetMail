//! What a helper says, as it goes into the log. The records are its own lines: the PCs
//! understand those already, and what's new in a later version gets through a bridge that doesn't
//! know it. Only what has to be looked at here is.

use std::collections::BTreeMap;

use peetmail_bridge_protocol::file::StoredFile;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// A service a phone can be linked to, and its own helper: signal-helper/, and bridge/whatsapp/.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Service {
    Signal,
    WhatsApp,
}

impl Service {
    pub const ALL: [Self; 2] = [Self::Signal, Self::WhatsApp];

    pub fn name(self) -> &'static str {
        match self {
            Self::Signal => "signal",
            Self::WhatsApp => "whatsapp",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.name() == name)
    }

    /// Whose account it is, out of what the helper says when a phone is linked: their own id, and
    /// what it's called in the app's store.
    pub fn account(self, linked: &Value) -> Option<(String, String)> {
        let me = linked[match self {
            Self::Signal => "aci",
            Self::WhatsApp => "pn",
        }]
        .as_str()?;
        Some((me.into(), format!("{}:{}", self.name(), me.split('@').next()?)))
    }
}

/// Larger pictures come through the bridge when they're opened, like other files.
pub const MAX_PICTURE: u64 = 16 * 1024 * 1024;
/// People in one record: a long list of contacts has to fit.
const PEOPLE: usize = 100;
/// How long to wait before each new try to get a picture, in milliseconds.
const AGAIN: [i64; 4] = [60_000, 15 * 60_000, 3 * 3_600_000, 20 * 3_600_000];

/// What was last said about people and groups. The helper looks them up again after every start.
#[derive(Default, Serialize, Deserialize)]
pub struct Told(BTreeMap<String, Value>);

impl Told {
    /// Whether anything in this is new. Somebody's name can come from one place and their number
    /// from another, so what it doesn't mention stays.
    fn hears(&mut self, about: &Value) -> bool {
        let (Some(id), Some(new)) = (about["id"].as_str(), about.as_object()) else { return true };
        let known = self.0.entry(id.into()).or_insert_with(|| json!({}));
        let mut changed = false;
        for (k, v) in new {
            if known[k] != *v {
                known[k] = v.clone();
                changed = true;
            }
        }
        changed
    }

    /// Something changed in a group. What was last said of it has to keep up, or it would be back
    /// if it's ever said again. False when nothing is known of that group.
    fn changes(&mut self, c: &Value) -> bool {
        let Some(known) = c["chat"].as_str().and_then(|id| self.0.get_mut(id)) else { return false };
        for k in ["subject", "vanish"] {
            if !c[k].is_null() {
                known[k] = c[k].clone();
            }
        }
        if !c["subject"].is_null() && !known["saved"].is_null() {
            known["saved"] = c["subject"].clone();
        }
        if let Some(people) = known["people"].as_array_mut() {
            let gone = c["left"].as_array().cloned().unwrap_or_default();
            people.retain(|p| !gone.contains(p));
            for p in c["came"].as_array().into_iter().flatten() {
                if !people.contains(p) {
                    people.push(p.clone());
                }
            }
        }
        true
    }

    /// All of it once more, for WhatsApp: its helper only says what somebody is called when that
    /// changes.
    pub fn again(&self) -> Vec<Value> {
        let has = |v: &Value, keys: &[&str]| keys.iter().any(|k| !v[*k].is_null());
        let people: Vec<&Value> = self.0.values().filter(|v| has(v, &["saved", "push", "lid"])).collect();
        let groups = self.0.values().filter(|v| has(v, &["subject", "people"])).map(|g| json!({ "type": "group", "group": g }));
        people.chunks(PEOPLE).map(|some| json!({ "type": "people", "people": some })).chain(groups).collect()
    }
}

/// What to write down of something the helper has said. Empty when there's nothing new in it.
pub fn records(mut v: Value, told: &mut Told) -> Vec<Value> {
    if let Some(o) = v.as_object_mut() {
        o.remove("tell");
    }
    match v["type"].as_str() {
        Some("people") => {
            let Value::Array(all) = v["people"].take() else { return vec![] };
            let new: Vec<Value> = all.into_iter().filter(|p| told.hears(p)).collect();
            new.chunks(PEOPLE).map(|some| json!({ "type": "people", "people": some })).collect()
        }
        Some("changed") => {
            told.changes(&v["change"]);
            vec![v]
        }
        Some("group") => if told.hears(&v["group"]) { vec![v] } else { vec![] },
        // One message in each, so that a deleted one takes nothing else along. What goes for all
        // of them comes last: until then a PC waits.
        Some("past") => {
            let Value::Array(all) = std::mem::replace(&mut v["past"]["messages"], json!([])) else { return vec![v] };
            let chat = v["past"]["chat"].clone();
            let one = |m| json!({ "type": "past", "more": true, "past": { "chat": chat, "messages": [m] } });
            all.into_iter().map(one).chain([v.clone()]).collect()
        }
        _ => vec![v],
    }
}

/// What a message goes by: when it was sent, and by whom.
fn name(from: &Value, at: &Value) -> Option<String> {
    Some(format!("{}.{}", at.as_u64()?, from.as_str()?.split('@').next()?))
}

/// A picture to fetch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Job {
    /// The account it's in, by its number here.
    pub account: u64,
    pub chat: String,
    pub message: String,
    pub n: usize,
    pub file: Value,
    /// From the phone's history: what's new goes first.
    pub past: bool,
    pub tries: usize,
    /// When to try next, in milliseconds since 1970.
    pub due: i64,
    /// What it's stored as. Made once, so that trying again doesn't leave another behind.
    pub stored: Option<StoredFile>,
}

impl Job {
    /// It didn't work. False when that's how it stays.
    pub fn again(&mut self, now: i64) -> bool {
        let wait = AGAIN.get(self.tries);
        self.tries += 1;
        self.due = now + wait.copied().unwrap_or_default();
        wait.is_some()
    }
}

/// The pictures in what a record says.
pub fn pictures(service: Service, account: u64, v: &Value) -> Vec<Job> {
    let past = v["type"] == "past";
    let m = match v["type"].as_str() {
        Some("message") => &v["message"],
        Some("past") => &v["past"]["messages"][0],
        _ => return vec![],
    };
    if service == Service::WhatsApp {
        // A message has one at most, and is what the helper needs to get it.
        let (Some(chat), Some(id)) = (m["chat"].as_str(), m["id"].as_str()) else { return vec![] };
        if !m["picture"].is_object() || m["picture"]["size"].as_u64().unwrap_or(0) > MAX_PICTURE {
            return vec![];
        }
        let file = json!({ "type": m["picture"]["type"], "message": m["message"], "id": id, "past": past });
        return vec![Job { account, chat: chat.into(), message: id.into(), n: 0, file, past, tries: 0, due: 0, stored: None }];
    }
    let (Some(chat), Some(message)) = (m["chat"].as_str(), name(&m["from"], &m["at"])) else { return vec![] };
    let files = m["said"]["files"].as_array().or_else(|| m["edit"]["new"]["files"].as_array());
    let wanted = |f: &Value| matches!(f["kind"].as_str(), Some("image" | "sticker")) && f["pointer"].as_str().is_some_and(|p| !p.is_empty()) && f["size"].as_u64().unwrap_or(0) <= MAX_PICTURE;
    let job = |(n, f): (usize, &Value)| Job { account, chat: chat.into(), message: message.clone(), n, file: f.clone(), past, tries: 0, due: 0, stored: None };
    files.into_iter().flatten().enumerate().filter(|(_, f)| wanted(f)).map(job).collect()
}

/// What a PC had done, as the service would have told of it if another device had: none of them
/// tells one what it did itself. `got` is the helper's answer.
pub fn done(service: Service, op: &str, me: &str, what: &Value, got: &mut Value, now: i64) -> Option<Value> {
    if service == Service::WhatsApp {
        // That helper says it itself. A chat is read here, also when nobody could be told.
        if op == "read" && got.is_null() {
            return Some(json!({ "type": "read", "chat": what["chat"], "messages": what["messages"] }));
        }
        return got.get_mut("event").filter(|e| e.is_object()).map(Value::take);
    }
    let message = |more: Value| {
        let mut m = json!({ "chat": what["chat"], "from": me, "at": what["at"] });
        m.as_object_mut()?.extend(more.as_object()?.clone());
        Some(json!({ "type": "message", "message": m }))
    };
    let timer = |mut said: Value| {
        for k in ["lasts", "version"] {
            if let Some(n) = what["timer"][k].as_u64().filter(|n| *n > 0) {
                said[k] = n.into();
            }
        }
        said
    };
    let or_none = |v: &Value| if v.is_null() { json!([]) } else { v.clone() };
    match op {
        "send" => {
            let mut said = json!({ "text": what["text"], "ranges": or_none(&what["ranges"]), "files": or_none(&got["files"]) });
            if what["quote"].is_object() {
                said["quote"] = what["quote"].clone();
            }
            // If it disappears, it does so from now on.
            message(json!({ "said": timer(said), "began": now }))
        }
        "edit" => message(json!({ "edit": { "at": what["target"]["at"], "new": timer(json!({ "text": what["text"], "ranges": or_none(&what["ranges"]) })) } })),
        "react" => message(json!({ "react": { "from": what["target"]["from"], "at": what["target"]["at"], "emoji": what["emoji"], "remove": what["remove"] == true } })),
        "delete" => message(json!({ "delete": { "from": what["target"]["from"], "at": what["target"]["at"], "admin": false } })),
        "read" => {
            let all: Vec<Value> = what["at"].as_array()?.iter().map(|at| json!({ "from": what["from"], "at": at })).collect();
            Some(json!({ "type": "read", "messages": all, "at": now }))
        }
        "lookUp" if got.is_object() => Some(json!({ "type": "people", "people": [got] })),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(at: u64, files: Value) -> Value {
        json!({ "chat": "c@signal", "from": "s@signal", "at": at, "said": { "text": "hi", "files": files } })
    }

    #[test]
    fn a_part_of_the_history_is_taken_apart_with_what_goes_for_all_last() {
        let v = json!({ "type": "past", "tell": 4, "past": { "chat": "c@signal", "messages": [said(1, json!([])), said(2, json!([]))], "archived": true, "last": true, "done": 1, "total": 2, "new": "kept" } });
        let all = records(v, &mut Told::default());
        assert_eq!(all.len(), 3);
        assert_eq!((&all[0]["more"], &all[0]["past"]["messages"][0]["at"], &all[1]["past"]["messages"][0]["at"]), (&json!(true), &json!(1), &json!(2)));
        assert_eq!(all[2], json!({ "type": "past", "past": { "chat": "c@signal", "messages": [], "archived": true, "last": true, "done": 1, "total": 2, "new": "kept" } }));
        assert_eq!(records(json!({ "type": "past", "past": { "chat": "c", "messages": [] } }), &mut Told::default()).len(), 1);
    }

    #[test]
    fn people_and_groups_are_only_told_when_something_changed() {
        let mut told = Told::default();
        let people = |all: Value| json!({ "type": "people", "tell": 1, "people": all });
        assert_eq!(records(people(json!([{ "id": "a", "name": "Ann" }, { "id": "b", "number": "+1" }])), &mut told).len(), 1);
        // The same again, and something that says less.
        assert!(records(people(json!([{ "id": "b", "number": "+1" }, { "id": "a", "name": "Ann" }])), &mut told).is_empty());
        let new = records(people(json!([{ "id": "a", "profile": "ann" }, { "id": "b", "number": "+1" }])), &mut told);
        assert_eq!(new, [json!({ "type": "people", "people": [{ "id": "a", "profile": "ann" }] })]);
        assert!(records(people(json!([{ "id": "a", "name": "Ann" }])), &mut told).is_empty(), "nothing was forgotten");
        let many: Vec<Value> = (0..250).map(|i| json!({ "id": format!("p{i}") })).collect();
        assert_eq!(records(people(many.into()), &mut told).iter().map(|r| r["people"].as_array().unwrap().len()).collect::<Vec<_>>(), [100, 100, 50]);
        let group = json!({ "type": "group", "tell": 2, "group": { "id": "g", "title": "Crew", "members": ["a"] } });
        assert_eq!(records(group.clone(), &mut told).len(), 1);
        assert!(records(group, &mut told).is_empty());
        assert_eq!(records(json!({ "type": "group", "group": { "id": "g", "title": "Crew", "members": [] } }), &mut told).len(), 1);
    }

    #[test]
    fn something_from_a_newer_helper_goes_through_as_it_is() {
        assert_eq!(records(json!({ "type": "hologram", "tell": 9, "x": [1] }), &mut Told::default()), [json!({ "type": "hologram", "x": [1] })]);
    }

    #[test]
    fn pictures_and_stickers_that_can_be_had_are_fetched() {
        let files = json!([
            { "kind": "file", "pointer": "p" }, { "kind": "image", "pointer": "p", "size": 5 }, { "kind": "image" },
            { "kind": "sticker", "pointer": "s" }, { "kind": "image", "pointer": "p", "size": MAX_PICTURE + 1 },
        ]);
        let found = pictures(Service::Signal, 3, &json!({ "type": "message", "message": said(7, files.clone()) }));
        assert_eq!(found.iter().map(|j| (j.account, j.chat.as_str(), j.message.as_str(), j.n, j.past)).collect::<Vec<_>>(), [(3, "c@signal", "7.s", 1, false), (3, "c@signal", "7.s", 3, false)]);
        assert!(pictures(Service::Signal, 3, &json!({ "type": "past", "past": { "messages": [said(7, files.clone())] } }))[0].past);
        let edit = json!({ "type": "message", "message": { "chat": "c@signal", "from": "s@signal", "at": 9, "edit": { "at": 7, "new": { "files": files } } } });
        assert_eq!(pictures(Service::Signal, 3, &edit)[0].message, "9.s");
        assert!(pictures(Service::Signal, 3, &json!({ "type": "read" })).is_empty());
    }

    #[test]
    fn a_picture_that_doesnt_come_is_given_up_after_a_day() {
        let mut j = pictures(Service::Signal, 1, &json!({ "type": "message", "message": said(7, json!([{ "kind": "image", "pointer": "p" }])) })).remove(0);
        let mut now = 0;
        while j.again(now) {
            now = j.due;
        }
        assert!((20 * 3_600_000..30 * 3_600_000).contains(&now), "{now}");
    }

    #[test]
    fn what_a_pc_did_is_told_as_if_it_had_been_heard() {
        let what = json!({ "chat": "g@group", "at": 5, "text": "hi", "ranges": [{ "start": 0, "length": 1, "who": "k@signal" }], "quote": { "from": "s@signal", "at": 4, "text": "q" }, "timer": { "lasts": 60, "version": 2 }, "images": [{ "data": "big" }] });
        let v = done(Service::Signal, "send", "me@signal", &what, &mut json!({ "files": [{ "kind": "image", "pointer": "p" }], "missed": 1 }), 9).unwrap();
        assert_eq!(v, json!({ "type": "message", "message": { "chat": "g@group", "from": "me@signal", "at": 5, "began": 9, "said": {
            "text": "hi", "ranges": [{ "start": 0, "length": 1, "who": "k@signal" }], "files": [{ "kind": "image", "pointer": "p" }], "quote": { "from": "s@signal", "at": 4, "text": "q" }, "lasts": 60, "version": 2 } } }));
        let plain = done(Service::Signal, "send", "me@signal", &json!({ "chat": "g@group", "at": 5, "text": "hi", "quote": null, "timer": { "lasts": 0 } }), &mut Value::Null, 9).unwrap();
        assert_eq!(plain["message"]["said"], json!({ "text": "hi", "ranges": [], "files": [] }));
        let target = json!({ "chat": "g@group", "at": 6, "target": { "from": "me@signal", "at": 5 }, "text": "ho", "emoji": "👍", "remove": true });
        assert_eq!(done(Service::Signal, "edit", "me@signal", &target, &mut Value::Null, 9).unwrap()["message"]["edit"], json!({ "at": 5, "new": { "text": "ho", "ranges": [] } }));
        assert_eq!(done(Service::Signal, "react", "me@signal", &target, &mut Value::Null, 9).unwrap()["message"]["react"], json!({ "from": "me@signal", "at": 5, "emoji": "👍", "remove": true }));
        assert_eq!(done(Service::Signal, "delete", "me@signal", &target, &mut Value::Null, 9).unwrap()["message"]["delete"]["at"], 5);
        assert_eq!(done(Service::Signal, "read", "me@signal", &json!({ "from": "s@signal", "at": [1, 2] }), &mut Value::Null, 9).unwrap(), json!({ "type": "read", "messages": [{ "from": "s@signal", "at": 1 }, { "from": "s@signal", "at": 2 }], "at": 9 }));
        assert!(done(Service::Signal, "lookUp", "me@signal", &json!({}), &mut Value::Null, 9).is_none(), "nobody there");
        assert!(done(Service::Signal, "download", "me@signal", &json!({}), &mut json!({}), 9).is_none());
    }

    #[test]
    fn whatsapps_messages_are_taken_apart_the_same_way() {
        let m = |id: &str, picture: Value| json!({ "chat": "c@g.us", "id": id, "message": "AA==", "picture": picture });
        let pic = json!({ "type": "image/jpeg", "size": 9 });
        let past = json!({ "type": "past", "tell": 1, "past": { "chat": "c@g.us", "conversation": "BB==", "messages": [m("A", pic.clone()), m("B", Value::Null)] } });
        let all = records(past, &mut Told::default());
        assert_eq!(all.len(), 3);
        assert_eq!((&all[2]["past"]["conversation"], &all[0]["more"], &all[2]["more"]), (&json!("BB=="), &json!(true), &Value::Null));
        let found = pictures(Service::WhatsApp, 3, &all[0]);
        assert_eq!((found.len(), found[0].message.as_str(), &found[0].file), (1, "A", &json!({ "type": "image/jpeg", "message": "AA==", "id": "A", "past": true })));
        assert!(pictures(Service::WhatsApp, 3, &all[1]).is_empty());
        assert!(pictures(Service::WhatsApp, 3, &json!({ "type": "message", "message": m("A", json!({ "size": MAX_PICTURE + 1 })) })).is_empty());
    }

    #[test]
    fn what_whatsapps_helper_wont_say_again_isnt_forgotten() {
        let mut told = Told::default();
        records(json!({ "type": "people", "people": [{ "id": "a", "saved": "Ann" }, { "id": "a", "push": "ann" }, { "id": "g@g.us", "saved": "Crew" }] }), &mut told);
        records(json!({ "type": "group", "group": { "id": "g@g.us", "subject": "Crew", "people": ["a"], "vanish": null } }), &mut told);
        let again = told.again();
        assert_eq!(again.len(), 2);
        assert_eq!(again[0]["people"][0], json!({ "id": "a", "saved": "Ann", "push": "ann" }));
        assert_eq!((again[0]["people"].as_array().unwrap().len(), &again[1]["group"]["people"]), (2, &json!(["a"])));
        // As it is by then, and not as it was looked up.
        let change = |more: Value| {
            let mut c = json!({ "chat": "g@g.us", "subject": null, "came": [], "left": [], "vanish": null });
            c.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            json!({ "type": "changed", "change": c })
        };
        assert_eq!(records(change(json!({ "subject": "Team" })), &mut told).len(), 1);
        records(change(json!({ "came": ["b"], "left": ["a"] })), &mut told);
        let again = told.again();
        assert_eq!((&again[1]["group"]["subject"], &again[1]["group"]["people"], &again[0]["people"][1]["saved"]), (&json!("Team"), &json!(["b"]), &json!("Team")));
    }

    #[test]
    fn whatsapps_helper_says_itself_what_a_pc_did() {
        let mut got = json!({ "at": 5, "event": { "type": "unread", "chat": "c" } });
        assert_eq!(done(Service::WhatsApp, "flag", "", &json!({}), &mut got, 9), Some(json!({ "type": "unread", "chat": "c" })));
        assert_eq!(got, json!({ "at": 5, "event": null }));
        let what = json!({ "chat": "c", "author": "a", "messages": ["A"] });
        assert_eq!(done(Service::WhatsApp, "read", "", &what, &mut Value::Null, 9), Some(json!({ "type": "read", "chat": "c", "messages": ["A"] })));
        assert_eq!(done(Service::WhatsApp, "send", "", &what, &mut Value::Null, 9), None);
        assert_eq!(Service::WhatsApp.account(&json!({ "pn": "614@s.whatsapp.net" })), Some(("614@s.whatsapp.net".into(), "whatsapp:614".into())));
        assert_eq!(Service::Signal.account(&json!({ "aci": "ab@signal" })), Some(("ab@signal".into(), "signal:ab".into())));
    }
}
