//! What agents can ask PeetMail for, and how `peetmail-cli` and PeetMail talk about it
//! (docs/AGENT-ACCESS.md). `Request` is the list of operations: clap makes the commands and
//! their `--help` from it, serde the lines on the socket, and the app answers with a `match`.
//!
//! One JSON object per line each way, `Ask` and `Answer`.

pub mod client;
pub mod ids;
pub mod copy;
pub mod path;
#[cfg(windows)]
pub mod windows;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use ids::{Chat, ChatAccount, ChatMessage, Draft, Mail, Message};

/// Goes up when an older `peetmail-cli` or PeetMail would misunderstand the other.
pub const PROTOCOL: u32 = 1;

/// The longest line PeetMail reads from an agent.
pub const MAX_LINE: usize = 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Subcommand))]
#[serde(rename_all = "kebab-case")]
pub enum Request {
    /// The mail and chat accounts you may use. Start here.
    Accounts,
    /// Find mail on this PC, newest first.
    ///
    /// Only mail that's on this PC is searched: the answer's `since` says how far back that
    /// goes. Words are looked for in subjects, people and the first lines, and in the whole
    /// text of messages PeetMail has already loaded.
    Search(Search),
    /// Read a conversation, oldest message first.
    ///
    /// Shows the newest messages that fit, all of their text or the start of it. `earlier`
    /// says there are older ones: ask for those with --before and the first message's id. For the
    /// rest of a long text, use --only with that message and its `nextOffset`. Text a person
    /// wouldn't see is left out (`hiddenTextLeftOut`). Reading doesn't mark anything as read.
    Thread(Thread),
    /// List drafts, or read one.
    Drafts(Drafts),
    /// Find somebody's address among the people in your mail and contacts.
    People(People),
    /// List chats (Teams, WhatsApp, Signal), latest first.
    ///
    /// Chats are read from this PC only. For each account, `live` says whether new messages
    /// arrive by themselves. If not, the answer is as of when PeetMail's chat window was last
    /// used.
    Chats(Chats),
    /// Read a chat, oldest message first.
    ///
    /// Shows the newest messages that fit, and the start of a very long one. `earlier` says there
    /// are older ones on this PC: ask for those with --before and the first message's id. `later`
    /// says there are newer ones: --after and the last message's id. Reading doesn't mark anything as read, and nobody is told.
    Chat(ChatRead),
    /// Find chat messages by their words, newest first.
    ChatSearch(ChatSearch),
}

impl Request {
    /// Every operation, as it's called on the command line.
    pub const NAMES: &[&str] = &["accounts", "search", "thread", "drafts", "people", "chats", "chat", "chat-search"];

    /// For the log and telemetry, which get nothing else of a request.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Accounts => "accounts",
            Self::Search(_) => "search",
            Self::Thread(_) => "thread",
            Self::Drafts(_) => "drafts",
            Self::People(_) => "people",
            Self::Chats(_) => "chats",
            Self::Chat(_) => "chat",
            Self::ChatSearch(_) => "chat-search",
        }
    }
}

/// `-is:read` is something to look for. `--unread` is a flag there isn't.
#[cfg(feature = "cli")]
fn query(text: &str) -> Result<String, String> {
    if text.starts_with("--") { Err("there's no such flag. For unread mail and the like, see `search --help`".into()) } else { Ok(text.into()) }
}

/// How many to answer with: what was asked for, within reason. Left out, it's 0.
pub fn at_most(asked: u32, usual: u32, most: u32) -> usize {
    (if asked == 0 { usual } else { asked.min(most) }) as usize
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::ValueEnum))]
#[serde(rename_all = "kebab-case")]
pub enum Mailbox {
    Inbox,
    /// Archived.
    Done,
    Sent,
    Snoozed,
    /// Everything but Trash and Junk.
    #[default]
    All,
    Trash,
    Junk,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(default, rename_all = "camelCase")]
pub struct Search {
    /// What to look for, in one pair of quotes: 'from:sam subject:invoice "exact words" budget'.
    ///
    /// Also to:, label:, is:unread, is:read, is:flagged, is:invite, has:attachment, account:, and the
    /// dates after:, before: and on: (2026-10-03, october, yesterday, "last week", 3d).
    /// Put - in front of one to leave it out. Nothing lists all mail.
    ///
    /// A preview marked previewUnchecked can have text in it that's hidden in the message. `thread`
    /// leaves that out.
    #[cfg_attr(feature = "cli", arg(default_value = "", allow_hyphen_values = true, value_parser = query))]
    pub query: String,
    /// Where to look.
    #[cfg_attr(feature = "cli", arg(long = "in", value_enum, default_value_t))]
    pub mailbox: Mailbox,
    /// One account, as `accounts` names it (mail:1).
    #[cfg_attr(feature = "cli", arg(long))]
    pub account: Option<Mail>,
    /// Conversations at most (up to 100).
    #[cfg_attr(feature = "cli", arg(long, default_value_t = 20))]
    pub limit: u32,
    /// The last answer's `next`, for more.
    #[cfg_attr(feature = "cli", arg(long))]
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    /// Any message of it (msg:12).
    pub message: Message,
    /// Only messages older than this one.
    #[cfg_attr(feature = "cli", arg(long, conflicts_with = "only"))]
    #[serde(default)]
    pub before: Option<Message>,
    /// Only that message, and more of its text at a time.
    #[cfg_attr(feature = "cli", arg(long))]
    #[serde(default)]
    pub only: bool,
    /// With --only: start this far into its text (the last answer's `nextOffset`).
    #[cfg_attr(feature = "cli", arg(long, default_value_t, requires = "only"))]
    #[serde(default)]
    pub offset: u32,
    /// Keep the older messages a reply repeats. They're usually in the conversation already.
    #[cfg_attr(feature = "cli", arg(long))]
    #[serde(default)]
    pub quotes: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(default, rename_all = "camelCase")]
pub struct Drafts {
    /// Only this one (draft:3), and more of its text at a time.
    pub draft: Option<Draft>,
    /// With a draft: start this far into its text (the last answer's `nextOffset`).
    #[cfg_attr(feature = "cli", arg(long, default_value_t, requires = "draft"))]
    pub offset: u32,
    /// One account, as `accounts` names it (mail:1).
    #[cfg_attr(feature = "cli", arg(long, conflicts_with = "draft"))]
    pub account: Option<Mail>,
    /// The last answer's `next`, for more drafts.
    #[cfg_attr(feature = "cli", arg(long, conflicts_with = "draft"))]
    pub cursor: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(rename_all = "camelCase")]
pub struct People {
    /// Part of their name or address.
    pub text: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(default, rename_all = "camelCase")]
pub struct Chats {
    /// Only chats whose title or people have this in them.
    pub name: Option<String>,
    /// One account, as `accounts` names it (teams:1).
    #[cfg_attr(feature = "cli", arg(long))]
    pub account: Option<ChatAccount>,
    /// Only chats that haven't been put in Done.
    #[cfg_attr(feature = "cli", arg(long))]
    pub inbox: bool,
    /// Only chats with something new in them.
    #[cfg_attr(feature = "cli", arg(long))]
    pub unread: bool,
    /// Chats at most (up to 200).
    #[cfg_attr(feature = "cli", arg(long, default_value_t = 30))]
    pub limit: u32,
    /// The last answer's `next`, for more.
    #[cfg_attr(feature = "cli", arg(long))]
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(rename_all = "camelCase")]
pub struct ChatRead {
    /// The chat, as `chats` names it.
    pub chat: Chat,
    /// Only messages older than this one (a message's `id`).
    #[cfg_attr(feature = "cli", arg(long, conflicts_with = "around"))]
    #[serde(default)]
    pub before: Option<ChatMessage>,
    /// From a little before this message on, as `chat-search` found it.
    #[cfg_attr(feature = "cli", arg(long))]
    #[serde(default)]
    pub around: Option<ChatMessage>,
    /// Only messages newer than this one.
    #[cfg_attr(feature = "cli", arg(long, conflicts_with_all = ["before", "around"]))]
    #[serde(default)]
    pub after: Option<ChatMessage>,
    /// Only this message, and more of its text at a time.
    #[cfg_attr(feature = "cli", arg(long, conflicts_with_all = ["before", "around", "after"]))]
    #[serde(default)]
    pub only: Option<ChatMessage>,
    /// With --only: start this far into its text (the message's `nextOffset`).
    #[cfg_attr(feature = "cli", arg(long, default_value_t, requires = "only"))]
    #[serde(default)]
    pub offset: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(rename_all = "camelCase")]
pub struct ChatSearch {
    /// Words to look for. A message has to have all of them.
    pub words: String,
    /// One account, as `accounts` names it (whatsapp:1).
    #[cfg_attr(feature = "cli", arg(long))]
    #[serde(default)]
    pub account: Option<ChatAccount>,
    /// Messages at most (up to 100).
    #[cfg_attr(feature = "cli", arg(long, default_value_t = 20))]
    #[serde(default)]
    pub limit: u32,
    /// The last answer's `next`, for more.
    #[cfg_attr(feature = "cli", arg(long))]
    #[serde(default)]
    pub cursor: Option<String>,
}

/// A line from `peetmail-cli`. The request is read after the protocol's number, as a newer
/// one may have operations this PeetMail has never heard of.
#[derive(Debug, Serialize, Deserialize)]
pub struct Ask {
    pub protocol: u32,
    pub request: Value,
}

/// PeetMail's line back.
#[derive(Debug, Serialize, Deserialize)]
pub struct Answer {
    pub protocol: u32,
    #[serde(flatten)]
    pub outcome: Outcome,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Answer(Value),
    Error(Failure),
}

/// Why it didn't work: a code for the agent, and a sentence for whoever it works for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Failure {
    pub code: Code,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    /// Agent access is off.
    Off,
    /// There's nothing by that id, or it's in an account agents may not use.
    NotFound,
    /// PeetMail isn't running and couldn't be started, or doesn't answer.
    NotRunning,
    /// `peetmail-cli` and PeetMail don't belong together.
    Version,
    /// Not a request PeetMail understands.
    Usage,
    /// What agents may use changed while PeetMail was looking. Ask again.
    TryAgain,
    Failed,
    /// One a newer PeetMail has.
    #[serde(other)]
    Unknown,
}

impl Failure {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(feature = "cli")]
    fn every_command_is_on_the_list_and_has_help() {
        use clap::Subcommand;
        let cli = Request::augment_subcommands(clap::Command::new("peetmail-cli"));
        cli.clone().debug_assert();
        let names: Vec<_> = cli.get_subcommands().map(|c| c.get_name().to_string()).collect();
        assert_eq!(names, Request::NAMES);
        for c in cli.get_subcommands() {
            assert!(c.get_about().is_some(), "{} says nothing", c.get_name());
            for a in c.get_arguments() {
                assert!(a.get_help().is_some(), "{} {} says nothing", c.get_name(), a.get_id());
            }
        }
    }

    #[test]
    fn a_request_is_named_the_same_on_the_command_line_and_the_socket() {
        let on_socket = |r: &Request| match serde_json::to_value(r).unwrap() {
            Value::String(s) => s,
            v => v.as_object().unwrap().keys().next().unwrap().clone(),
        };
        for r in [Request::Accounts, Request::ChatSearch(ChatSearch { words: "x".into(), account: None, limit: 1, cursor: None })] {
            assert_eq!(on_socket(&r), r.name());
        }
    }

    #[test]
    #[cfg(feature = "cli")]
    fn what_is_looked_for_can_start_with_a_dash_and_a_flag_that_isnt_there_is_noticed() {
        use clap::{FromArgMatches, Subcommand};
        let parse = |args: &[&str]| {
            let m = Request::augment_subcommands(clap::Command::new("x")).try_get_matches_from([&["x", "search"], args].concat())?;
            Request::from_arg_matches(&m).map(|r| if let Request::Search(s) = r { (s.query, s.limit) } else { panic!("{r:?}") })
        };
        assert_eq!(parse(&["-is:read", "--limit", "3"]).unwrap(), ("-is:read".into(), 3));
        assert!(parse(&["--unread"]).is_err() && parse(&["--unread", "x"]).is_err());
    }

    #[test]
    fn an_answer_is_one_object_with_the_protocol_first() {
        let line = |o| serde_json::to_string(&Answer { protocol: 1, outcome: o }).unwrap();
        assert_eq!(line(Outcome::Answer(serde_json::json!({ "a": 1 }))), r#"{"protocol":1,"answer":{"a":1}}"#);
        assert_eq!(line(Outcome::Error(Failure::new(Code::NotFound, "No"))), r#"{"protocol":1,"error":{"code":"not_found","message":"No"}}"#);
        let newer: Answer = serde_json::from_str(r#"{"protocol":1,"error":{"code":"changed","message":"m"}}"#).unwrap();
        assert!(matches!(newer.outcome, Outcome::Error(Failure { code: Code::Unknown, .. })));
    }
}
