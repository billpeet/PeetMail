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

use ids::{Asked, Chat, ChatAccount, ChatMessage, Draft, Folder, Mail, Message, Step};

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
    /// The folders mail can be moved to, and Gmail's labels.
    Folders(Folders),
    /// Archive conversations: out of the inbox, into Done.
    ///
    /// Each is named by its newest message, as `search` (`newest`) and `thread` gave it. If
    /// something has come since, nothing is changed and the answer is `changed`: read it, then
    /// decide again. All of them are one step, which `undo` takes back. That goes for every command
    /// that changes mail.
    Archive(Messages),
    /// Put conversations back in the inbox, from Done, Trash, Junk, Snoozed or a folder.
    Inbox(Messages),
    /// Mark conversations as read.
    Read(Messages),
    /// Mark conversations as unread (their newest message). One that's unread already stays as it is.
    Unread(Messages),
    /// Flag conversations.
    Flag(Messages),
    /// Take the flag off conversations.
    Unflag(Messages),
    /// Snooze conversations: away until a time, then back in the inbox.
    Snooze(Snooze),
    /// Move conversations to a folder. With a Gmail label they get it and leave the inbox.
    Move(Move),
    /// Put a Gmail label on conversations, and leave them where they are.
    Label(Label),
    /// Take a Gmail label off conversations.
    Unlabel(Label),
    /// Move conversations to Trash.
    Trash(Messages),
    /// Write a new email, as a draft. `send` then asks the user to send it.
    ///
    /// Drafts are plain text. The user's signature is added. The answer has the draft as it's
    /// saved: show it to the user.
    DraftNew(DraftNew),
    /// Write a reply, as a draft. Who it goes to and its subject are filled in.
    DraftReply(DraftReply),
    /// Write a forward, as a draft. The message and its files go along when the user sends it.
    DraftForward(DraftForward),
    /// Change a draft: only what you give.
    ///
    /// --text takes the place of all of its text. Formatting, pictures in the text and anything
    /// below the signature go, so give back what should stay.
    DraftEdit(DraftEdit),
    /// Discard a draft. One that was written in Outlook can't be: it wouldn't come back whole.
    DraftDelete(DraftDelete),
    /// Ask the user to send a draft. It goes when they approve it in PeetMail, and never without that.
    ///
    /// Show them the draft first. This waits for their answer, up to 100 seconds. `state` is then
    /// `approved`, `declined`, `taken_over` (they finish it themselves) or `withdrawn`. If it's
    /// still `waiting`, go on with `wait` and the answer's `request`. After `declined`, don't ask
    /// again unless the user tells you to.
    Send(Send),
    /// How something you asked the user to send is doing.
    ///
    /// Once it's `approved`, `delivery` says whether it has gone: `waiting`, `sent`, `failed` or
    /// `taken_back`. Requests are forgotten when PeetMail quits.
    Request(Requested),
    /// Wait for the user's answer, up to another 100 seconds.
    Wait(Requested),
    /// Don't ask the user any more. An email's draft stays.
    Withdraw(Requested),
    /// Take back a step: something a command here changed.
    ///
    /// What was changed again since, by anybody, is left alone (`leftAlone`).
    Undo(Undo),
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
    /// Put a chat in Done, until somebody writes in it. Nobody is told.
    ChatDone(ChatDone),
    /// Snooze a chat: in Done until a time, or until somebody writes in it.
    ChatSnooze(ChatSnooze),
    /// Put a chat back in the inbox.
    ChatInbox(ChatInbox),
    /// Ask the user to send a message in a chat. They see it in PeetMail, and decide there.
    ///
    /// Show them the text first. This waits for their answer, as `send` does, and answers the same.
    /// It goes at once when they approve it.
    ChatSend(ChatSend),
    /// Ask the user to put a reaction on a chat message, or take theirs off. Waits like `send`.
    ChatReact(ChatReact),
    /// Ask the user to mark a chat as read. Waits like `send`.
    ///
    /// The people who wrote can see that it was read. Reading it with `chat` doesn't do this. To
    /// get it out of the inbox use `chat-done`, which nobody is told of.
    ChatMarkRead(ChatMarkRead),
}

impl Request {
    /// Every operation, as it's called on the command line.
    pub const NAMES: &[&str] = &["accounts", "search", "thread", "drafts", "people", "folders", "archive", "inbox", "read", "unread", "flag", "unflag", "snooze", "move", "label", "unlabel", "trash", "draft-new", "draft-reply", "draft-forward", "draft-edit", "draft-delete", "send", "request", "wait", "withdraw", "undo", "chats", "chat", "chat-search", "chat-done", "chat-snooze", "chat-inbox", "chat-send", "chat-react", "chat-mark-read"];

    /// For the log and telemetry, which get nothing else of a request.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Accounts => "accounts",
            Self::Search(_) => "search",
            Self::Thread(_) => "thread",
            Self::Drafts(_) => "drafts",
            Self::People(_) => "people",
            Self::Folders(_) => "folders",
            Self::Archive(_) => "archive",
            Self::Inbox(_) => "inbox",
            Self::Read(_) => "read",
            Self::Unread(_) => "unread",
            Self::Flag(_) => "flag",
            Self::Unflag(_) => "unflag",
            Self::Snooze(_) => "snooze",
            Self::Move(_) => "move",
            Self::Label(_) => "label",
            Self::Unlabel(_) => "unlabel",
            Self::Trash(_) => "trash",
            Self::DraftNew(_) => "draft-new",
            Self::DraftReply(_) => "draft-reply",
            Self::DraftForward(_) => "draft-forward",
            Self::DraftEdit(_) => "draft-edit",
            Self::DraftDelete(_) => "draft-delete",
            Self::Send(_) => "send",
            Self::Request(_) => "request",
            Self::Wait(_) => "wait",
            Self::Withdraw(_) => "withdraw",
            Self::Undo(_) => "undo",
            Self::Chats(_) => "chats",
            Self::Chat(_) => "chat",
            Self::ChatSearch(_) => "chat-search",
            Self::ChatDone(_) => "chat-done",
            Self::ChatSnooze(_) => "chat-snooze",
            Self::ChatInbox(_) => "chat-inbox",
            Self::ChatSend(_) => "chat-send",
            Self::ChatReact(_) => "chat-react",
            Self::ChatMarkRead(_) => "chat-mark-read",
        }
    }
}

/// How long PeetMail lets an agent wait for the user. Agents' shells give up on a command after
/// about two minutes.
pub const WAIT: std::time::Duration = std::time::Duration::from_secs(100);

impl Request {
    /// It's the user who answers, and not PeetMail.
    pub fn waits(&self) -> bool {
        matches!(self, Self::Send(_) | Self::Wait(_) | Self::ChatSend(_) | Self::ChatReact(_) | Self::ChatMarkRead(_))
    }
}

/// `-is:read` is something to look for. `--unread` is a flag there isn't.
#[cfg(feature = "cli")]
fn query(text: &str) -> Result<String, String> {
    if text.starts_with("--") { Err("there's no such flag. For unread mail and the like, see `search --help`".into()) } else { Ok(text.into()) }
}

/// A message's text. `-` is what comes in, for one that's long or has quotes in it.
#[cfg(feature = "cli")]
fn text(given: &str) -> Result<String, String> {
    if given != "-" {
        return Ok(given.into());
    }
    let mut all = String::new();
    std::io::Read::read_to_string(&mut std::io::stdin(), &mut all).map_err(|e| format!("what came in can't be read: {e}"))?;
    Ok(all)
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(default, rename_all = "camelCase")]
pub struct Folders {
    /// One account, as `accounts` names it (mail:1).
    #[cfg_attr(feature = "cli", arg(long))]
    pub account: Option<Mail>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(rename_all = "camelCase")]
pub struct Messages {
    /// Their newest messages (msg:12 msg:15), up to 200.
    #[cfg_attr(feature = "cli", arg(required = true, num_args = 1..))]
    pub messages: Vec<Message>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(rename_all = "camelCase")]
pub struct Snooze {
    /// Their newest messages (msg:12 msg:15), up to 200.
    #[cfg_attr(feature = "cli", arg(required = true, num_args = 1..))]
    pub messages: Vec<Message>,
    /// When they come back: 2026-10-05T09:00, on this PC's clock.
    #[cfg_attr(feature = "cli", arg(long))]
    pub until: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(rename_all = "camelCase")]
pub struct Move {
    /// Their newest messages (msg:12 msg:15), up to 200.
    #[cfg_attr(feature = "cli", arg(required = true, num_args = 1..))]
    pub messages: Vec<Message>,
    /// A folder or label of the same account, as `folders` names it (folder:4, label:2).
    #[cfg_attr(feature = "cli", arg(long))]
    pub to: Folder,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(rename_all = "camelCase")]
pub struct Label {
    /// Their newest messages (msg:12 msg:15), up to 200.
    #[cfg_attr(feature = "cli", arg(required = true, num_args = 1..))]
    pub messages: Vec<Message>,
    /// A label of the same account, as `folders` names it (label:2).
    #[cfg_attr(feature = "cli", arg(long))]
    pub label: Folder,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(rename_all = "camelCase")]
pub struct Undo {
    /// The `step` of the answer that made it (step:7).
    pub step: Step,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(rename_all = "camelCase")]
pub struct DraftNew {
    /// The account it's from, as `accounts` names it (mail:1).
    #[cfg_attr(feature = "cli", arg(long))]
    pub account: Mail,
    /// An address it goes to. Repeat it, or put commas in between, for more.
    #[cfg_attr(feature = "cli", arg(long, value_delimiter = ','))]
    #[serde(default)]
    pub to: Vec<String>,
    /// An address in Cc.
    #[cfg_attr(feature = "cli", arg(long, value_delimiter = ','))]
    #[serde(default)]
    pub cc: Vec<String>,
    /// An address in Bcc.
    #[cfg_attr(feature = "cli", arg(long, value_delimiter = ','))]
    #[serde(default)]
    pub bcc: Vec<String>,
    /// Its subject.
    #[cfg_attr(feature = "cli", arg(long, default_value = "", allow_hyphen_values = true))]
    #[serde(default)]
    pub subject: String,
    /// What it says, as plain text, without a signature. `-` reads it from standard input.
    #[cfg_attr(feature = "cli", arg(long, allow_hyphen_values = true, value_parser = text))]
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(rename_all = "camelCase")]
pub struct DraftReply {
    /// The message it answers (msg:12).
    pub message: Message,
    /// To everybody the message went to, not only who wrote it.
    #[cfg_attr(feature = "cli", arg(long))]
    #[serde(default)]
    pub all: bool,
    /// What it says, as plain text, without a signature. `-` reads it from standard input.
    #[cfg_attr(feature = "cli", arg(long, allow_hyphen_values = true, value_parser = text))]
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(rename_all = "camelCase")]
pub struct DraftForward {
    /// The message to forward (msg:12).
    pub message: Message,
    /// An address it goes to. Repeat it, or put commas in between, for more.
    #[cfg_attr(feature = "cli", arg(long, value_delimiter = ','))]
    #[serde(default)]
    pub to: Vec<String>,
    /// What it says above the message, as plain text. `-` reads it from standard input.
    #[cfg_attr(feature = "cli", arg(long, default_value = "", allow_hyphen_values = true, value_parser = text))]
    #[serde(default)]
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(rename_all = "camelCase")]
pub struct DraftEdit {
    /// Which one (draft:3).
    pub draft: Draft,
    /// Its `version`, as you read it. If it has changed since, nothing is done.
    #[cfg_attr(feature = "cli", arg(long))]
    pub version: i64,
    /// Who it goes to now, in place of who was there.
    #[cfg_attr(feature = "cli", arg(long, value_delimiter = ','))]
    #[serde(default)]
    pub to: Option<Vec<String>>,
    /// Who is in Cc now.
    #[cfg_attr(feature = "cli", arg(long, value_delimiter = ','))]
    #[serde(default)]
    pub cc: Option<Vec<String>>,
    /// Who is in Bcc now.
    #[cfg_attr(feature = "cli", arg(long, value_delimiter = ','))]
    #[serde(default)]
    pub bcc: Option<Vec<String>>,
    /// Its new subject.
    #[cfg_attr(feature = "cli", arg(long, allow_hyphen_values = true))]
    #[serde(default)]
    pub subject: Option<String>,
    /// Its new text, all of it, as plain text. Leave out the draft's `signature`: it stays. `-` reads the text from standard input.
    #[cfg_attr(feature = "cli", arg(long, allow_hyphen_values = true, value_parser = text))]
    #[serde(default)]
    pub text: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(rename_all = "camelCase")]
pub struct DraftDelete {
    /// Which one (draft:3).
    pub draft: Draft,
    /// Its `version`, as you read it. If it has changed since, nothing is done.
    #[cfg_attr(feature = "cli", arg(long))]
    pub version: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(rename_all = "camelCase")]
pub struct Send {
    /// Which draft (draft:3).
    pub draft: Draft,
    /// Its `version`, as you read it. If it has changed since, the user isn't asked.
    #[cfg_attr(feature = "cli", arg(long))]
    pub version: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(rename_all = "camelCase")]
pub struct Requested {
    /// The `request` of the answer that made it (k4f9x2).
    pub request: Asked,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(rename_all = "camelCase")]
pub struct ChatDone {
    /// The chat, as `chats` names it.
    pub chat: Chat,
    /// The chat's `last`, as `chats` or `chat` gave it. If something was written since, nothing is done.
    #[cfg_attr(feature = "cli", arg(long))]
    pub last: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(rename_all = "camelCase")]
pub struct ChatSnooze {
    /// The chat, as `chats` names it.
    pub chat: Chat,
    /// The chat's `last`, as `chats` or `chat` gave it. If something was written since, nothing is done.
    #[cfg_attr(feature = "cli", arg(long))]
    pub last: String,
    /// When it comes back: 2026-10-05T09:00, on this PC's clock.
    #[cfg_attr(feature = "cli", arg(long))]
    pub until: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(rename_all = "camelCase")]
pub struct ChatInbox {
    /// The chat, as `chats` names it.
    pub chat: Chat,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(rename_all = "camelCase")]
pub struct ChatSend {
    /// The chat, as `chats` names it.
    pub chat: Chat,
    /// The chat's `last`, as `chats` or `chat` gave it. If something was written since, the user isn't asked.
    #[cfg_attr(feature = "cli", arg(long))]
    pub last: String,
    /// What to say, in plain text. `-` reads it from standard input.
    #[cfg_attr(feature = "cli", arg(long, allow_hyphen_values = true, value_parser = text))]
    pub text: String,
    /// The `id` of a message in it to answer. It's quoted above the text.
    #[cfg_attr(feature = "cli", arg(long))]
    #[serde(default)]
    pub answer: Option<ChatMessage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(rename_all = "camelCase")]
pub struct ChatReact {
    /// The chat, as `chats` names it.
    pub chat: Chat,
    /// The message's `id`.
    pub message: ChatMessage,
    /// One emoji. WhatsApp and Signal keep one from each person, so it replaces theirs there.
    pub emoji: String,
    /// Take it off.
    #[cfg_attr(feature = "cli", arg(long))]
    #[serde(default)]
    pub off: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(rename_all = "camelCase")]
pub struct ChatMarkRead {
    /// The chat, as `chats` names it.
    pub chat: Chat,
    /// The chat's `last`, as `chats` or `chat` gave it. If something was written since, the user isn't asked.
    #[cfg_attr(feature = "cli", arg(long))]
    pub last: String,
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
    /// Agents may read, and not change anything.
    ReadOnly,
    /// A conversation isn't as the agent saw it. Nothing was done.
    Changed,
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
        let newer: Answer = serde_json::from_str(r#"{"protocol":1,"error":{"code":"from_later","message":"m"}}"#).unwrap();
        assert!(matches!(newer.outcome, Outcome::Error(Failure { code: Code::Unknown, .. })));
    }
}
