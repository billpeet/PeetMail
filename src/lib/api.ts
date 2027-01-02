// Typed wrappers around the Rust commands in src-tauri/src/commands.rs.
// Keep these in sync by hand for now (tauri-specta codegen is a candidate for later).
import type { Recurrence } from "./recurrence";
import type { Snippet } from "./snippets";
import type { Appearance, Theme, ThemeSettings } from "./themes";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type Account = {
  id: number;
  provider: string;
  email: string;
  displayName: string | null;
  /** False after the client ID changes; the cached mail is kept until the same mailbox signs in again. */
  signedIn: boolean;
  /** The OAuth app it signed in with: the one built into this build, or the user's own. */
  oauthApp: OAuthApp;
  /** A shared mailbox: the account it's opened with. It has mail, but no calendar, chat or contacts of its own. */
  sharedVia: number | null;
  /** Its new mail is announced (as Settings > Notifications says). Off for a shared mailbox until asked for. */
  notify: boolean;
};

/** "builtin": the app compiled into this build. "custom": the user's own (Settings → Advanced). */
export type OAuthApp = "builtin" | "custom";

export type Folder = {
  id: number;
  accountId: number;
  remoteId: string;
  role: string | null;
  name: string;
  deltaLink: string | null;
  lastSyncedAt: string | null;
};

/**
 * A folder mail can be opened from or moved to: custom Outlook ones, and Inbox and Archive. Or a
 * Gmail label, which has ids of its own: a label and a folder can have the same.
 */
export type MailFolder = {
  id: number;
  accountId: number;
  name: string;
  /** The folders it's inside ("Inbox / Clients"), or empty. */
  parentPath: string;
  /** "inbox" or "archive"; null for a custom folder. */
  role: string | null;
  /** Conversations with unread mail in it. */
  unread: number;
  label?: boolean;
  /** A label's, as in Gmail (#rrggbb). */
  color?: string;
};

export type ThreadRow = {
  /** Newest message in the conversation. */
  messageId: number;
  accountId: number;
  conversationId: string;
  subject: string;
  fromName: string | null;
  fromAddress: string | null;
  receivedAt: string;
  preview: string;
  messageCount: number;
  unreadCount: number;
  isFlagged: boolean;
  hasAttachments: boolean;
  /** What the list sorts by: receivedAt, or when a snooze brought it back. */
  sortAt: string;
  /** Back from a snooze. */
  reminder: boolean;
  /** Back because nobody replied by the time you set. */
  noReply: boolean;
  /** Who your mail in it went to ("Priya Nair +2"): in Sent, and when nobody has replied yet. */
  sentTo?: string;
  /** Its Gmail labels, by id. */
  labels?: number[];
  /** A new-message draft shown in the Inbox among the conversations (its local id). */
  draftId?: number;
  /** For a draft row: who it's to. */
  draftTo?: string;
};

/** How a mailing list can be left: one request, an email (`url` is a mailto: link), or a page of its own. */
export type UnsubscribeWay = { kind: "oneClick" | "mail" | "page"; url: string };

/** A snoozed conversation, or one waiting for a reply (`ifNoReply`), and when it comes back (UTC). */
export type SnoozedThread = ThreadRow & { until: string; ifNoReply: boolean };

export type Recipient = { name: string | null; address: string | null };

export type MessageRow = {
  id: number;
  subject: string;
  fromName: string | null;
  fromAddress: string | null;
  to: Recipient[];
  cc: Recipient[];
  receivedAt: string;
  preview: string;
  isRead: boolean;
  hasAttachments: boolean;
  isFlagged: boolean;
  /** Folder holding this copy: inbox, sentitems, archive, ... */
  folderRole: string;
  /** "message", or "eventMessage" for meeting invites and responses. */
  messageType: string;
  /** meetingRequest | meetingCancelled | meetingAccepted | meetingTenativelyAccepted (Graph's spelling) | meetingDeclined */
  meetingMessageType: string | null;
  /** Its Gmail labels, by id. */
  labels?: number[];
  /** The one of its conversation that R, A and F answer unless you're on another. */
  answerThis: boolean;
  /** What each way of answering it starts with. */
  reply: AnswerStart;
  replyAll: AnswerStart;
  forward: AnswerStart;
};
export type AnswerStart = { to: string; cc: string; subject: string };

/**
 * `moveToInbox`: archived or deleted mail back to the inbox (e in Done, # in Trash).
 * `archiveSnoozed`: archive in the Snoozed view, where a "no reply" reminder goes with it.
 * `spam`: to Junk (Gmail: report spam); `notSpam`: from Junk back to the inbox.
 */
export type Action = "archive" | "archiveSnoozed" | "trash" | "moveToInbox" | "spam" | "notSpam" | "markRead" | "markUnread" | "flag" | "unflag";
export type ActionOutcome = { label: string | null; changed: number };
/** A conversation, as the batch commands take it. */
export type ThreadRef = { accountId: number; conversationId: string };
export type DraftKind = "new" | "reply" | "replyAll" | "forward";

/** The mail views the sidebar lists, each across signed-in accounts. */
export type Mailbox = "inbox" | "done" | "sent" | "snoozed" | "all" | "trash" | "junk";
export type SendInput = {
  accountId: number;
  kind: DraftKind;
  referenceMessageId: number | null;
  to: string[];
  cc: string[];
  bcc: string[];
  subject: string;
  /** The text as plain text. */
  body: string;
  /** The text as rich text (the composer's HTML). */
  html: string;
  /** Send later (UTC ISO). Omitted: after the undo delay. */
  sendAt?: string;
  /** Ids of files from `addDraftFile`. */
  attachments?: number[];
  /** Forwards: names of the original's attachments to leave out. */
  droppedAttachments?: string[];
  /** The saved draft this is (sending removes it). */
  draftId?: number | null;
  /** As for `saveDraft`. With a file it doesn't know of, it isn't sent. */
  had?: number[] | null;
  /** The conversation it answers (kept with its draft until it has gone). */
  conversationId?: string | null;
  /** Remind me then (UTC ISO) if nobody has replied. */
  remindAt?: string | null;
};
/** The composer's state as a draft keeps it. */
export type DraftDoc = {
  kind: DraftKind;
  referenceMessageId: number | null;
  conversationId: string | null;
  to: string;
  cc: string;
  bcc: string;
  subject: string;
  body: string;
  html: string;
  attachments: DraftFile[];
  droppedAttachments: string[];
  /** Remind me then (UTC ISO) if nobody has replied. */
  remindAt?: string | null;
  /** Started in Outlook or Gmail (sent through the server's copy). */
  imported?: boolean;
};
/** A saved draft. */
export type SavedDraft = { id: number; accountId: number; updatedAt: string; draft: DraftDoc };
/** A file attached in the composer (its bytes wait in Rust until the message has gone). */
export type DraftFile = {
  id: number;
  name: string;
  mime: string;
  size: number;
  /** A picture in the text, which shows it as `cid:` this. */
  contentId?: string;
};

/** Shared to PeetMail from another app; the files are already draft attachments. */
export type Shared = { subject: string | null; text: string | null; files: DraftFile[]; failed: string[] };
export type Pending = { shared: Shared | null; mailto: string[]; open: ThreadRow | null; event: CalendarEvent | null };
export type NotificationPermission = "granted" | "denied" | "prompt";
export type SendOutcome = { id: number; sendAt: string; scheduled: boolean };
export type Draft = {
  kind: DraftKind;
  to: string[];
  cc: string[];
  bcc?: string[];
  subject: string;
  body: string;
  /** Missing on drafts queued before the rich-text composer: `body` is all there is. */
  html?: string;
  sendAt?: string;
  referenceMessageId?: number;
  attachments?: DraftFile[];
  droppedAttachments?: string[];
  remindAt?: string;
  /** The saved draft it was, back in Drafts if the send is taken back. */
  draftId?: number;
};
/**
 * An account's signature, keyed by its address. Added to new messages, and to replies and
 * forwards when `replies`. `managed`: the organisation's mail server adds one (CodeTwo,
 * Exclaimer...), so PeetMail adds none.
 */
export type Signature = { address: string; html: string; replies: boolean; managed: boolean };
/** A send that hasn't gone out yet. */
export type QueuedSend = { id: number; accountId: number; sendAt: string; draft: Draft };
/** `source`: people in your mail, in your saved contacts, or in your organisation's directory. */
export type Contact = { name: string | null; address: string; source: "mail" | "contacts" | "directory" };
/** What an account lets PeetMail look in for people to suggest. */
export type PeopleAccess = { contacts: boolean; directory: boolean };
/** `id`: stable through renames and reorders; absent on a split not saved yet. */
export type Split = { id?: string; name: string; query: string };
/** A tab of the split inbox. The first is the built-in Inbox (`builtin`): mail no split claims. */
export type SplitInfo = Split & { builtin: boolean; count: number; unread: number };
export type Attachment = { id: string; name: string; contentType: string; size: number };
export type OutboxStatus = { pending: number; failed: number; lastError: string | null };

export type CacheLimits = { cacheDays: number; bodyCacheMb: number };

export type Layout = "list" | "preview";
export type Preferences = {
  hideEmptySplits: boolean;
  showRightPane: boolean;
  rightPaneWidth: number;
  /** "list": Enter opens a conversation. "preview": list with a reading pane beside it. */
  layout: Layout;
  listWidth: number;
  /** How large messages are shown, in percent. */
  messageZoom: number;
  /** What the right pane shows. */
  rightPaneTab: "recent" | "calendar";
  /** First day of the week: 0 = Sunday, 1 = Monday ... 6 = Saturday. */
  weekStartsOn: number;
  /** Seconds a sent message waits so it can be undone (0: at once). */
  undoSendSecs: number;
  /** What shows once the open conversation is archived, deleted or moved. */
  afterTriage: "next" | "previous" | "list";
  /** New-mail notifications. */
  notify: "off" | "focused" | "all";
  /** New-mail notifications also for mail that arrives in a custom folder. */
  notifyFolders: boolean;
  /** Remind about calendar events. */
  eventReminders: boolean;
  /** Closing the window keeps PeetMail running in the tray. */
  closeToTray: boolean;
  /** Phones: how often to check for mail with PeetMail closed (minutes), or only while open. */
  checkMail: CheckMail;
  /** Notifications for chats. */
  notifyChat: boolean;
};

/** Addresses are lowercase. */
/** `blocked` counts in your own accounts, `blockedIn` in one shared mailbox. */
export type MailRules = { blocked: string[]; blockedIn: { accountId: number; address: string }[]; images: string[]; muted: ThreadRef[] };

export type CheckMail = "15" | "60" | "open";

export type Attendee = { name: string | null; address: string | null; response: string | null; type: string | null };

export type CalendarEvent = {
  id: number;
  accountId: number;
  remoteId: string;
  subject: string;
  /** UTC ISO instant, or YYYY-MM-DD for all-day events. */
  startAt: string;
  /** Exclusive: UTC ISO instant, or YYYY-MM-DD for all-day events. */
  endAt: string;
  isAllDay: boolean;
  location: string | null;
  organizerName: string | null;
  organizerAddress: string | null;
  attendees: Attendee[];
  /** none | organizer | accepted | tentativelyAccepted | declined | notResponded */
  response: string | null;
  isOrganizer: boolean;
  isCancelled: boolean;
  showAs: string | null;
  joinUrl: string | null;
  webLink: string | null;
  preview: string;
  /** "Microsoft Teams", "Zoom", "Google Meet", "Webex" or "Online meeting" (with joinUrl). */
  joinProvider: string | null;
  /** singleInstance | occurrence | exception */
  eventType: string;
  /** The series an occurrence belongs to. */
  seriesMasterId: string | null;
  /** Another of a Google account's calendars than its own, which is null. */
  calendarId: string | null;
  calendarName: string | null;
  /** #rrggbb */
  calendarColor: string | null;
  /** Its calendar is turned on. */
  shown: boolean;
  /** Its calendar is your own, so it takes up your time and its invitations are to you. */
  yours: boolean;
  /** Its calendar lets you change what's in it. */
  canEdit: boolean;
};

/** One of a Google account's calendars. */
export type GoogleCalendar = { accountId: number; id: string; name: string; color: string | null; primary: boolean; shown: boolean; canEdit: boolean; yours: boolean };
/** `needs`: the permission to ask for before they can be seen. */
export type CalendarList = { needs: string | null; calendars: GoogleCalendar[] };

export type Availability = {
  /** `known` false: their calendar can't be seen, so they may be busy. `joined`: meetings that
   * touch are one stretch in `busy`. */
  people: { address: string; known: boolean; joined: boolean; busy: { start: string; end: string; status: "tentative" | "busy" | "oof" }[] }[];
  /** The permission to ask for first. */
  needs: string | null;
  /** This kind of account can't see when others are free. */
  unsupported: boolean;
};

/** What the event popup shows beyond the cached row; fetched when it opens. */
export type EventDetail = {
  bodyHtml: string;
  recurrence: Recurrence | null;
  seriesMasterId: string | null;
  isOccurrence: boolean;
  isException: boolean;
  /** null: no reminder (unless reminderDefault). */
  reminderMinutes: number | null;
  reminderDefault: boolean;
  sensitivity: string;
  categories: string[];
  importance: string;
  /** A join link found in the description (when the event has none). */
  joinUrl: string | null;
  joinProvider: string | null;
};

export type Bootstrap = {
  /** The user's own Microsoft app (Settings → Advanced), if set. */
  clientId: string | null;
  /** The user's own Google OAuth client ID, if set. */
  googleClientId: string | null;
  /** Providers with an app built into this build: signing in needs no setup. */
  builtin: { microsoft: boolean; google: boolean };
  accounts: Account[];
  cacheLimits: CacheLimits;
  preferences: Preferences;
};
export type Provider = "microsoft" | "google";

/** A conversation from the Recent Opens pane: its newest message, plus when it was opened. */
export type RecentOpen = ThreadRow & { openedAt: string };

export type Cursor = { sortAt: string; messageId: number };

export type SyncStatus = { state: "syncing" | "idle" | "error"; message: string | null };

/** What a server search found. */
export type ServerSearchOutcome = {
  /** Messages found, across accounts. */
  found: number;
  /** Accounts searched. */
  searched: number;
  /** Addresses of accounts whose search failed. */
  failed: string[];
};

/** Who gets out-of-office replies: only your organisation, your contacts too, or everyone. */
export type Audience = "none" | "contacts" | "all";

/** Out-of-office replies as the mail server has them. */
export type OutOfOffice = {
  on: boolean;
  /** UTC. Without them it's on until it's turned off. */
  start: string | null;
  end: string | null;
  message: string;
  /** What people outside your organisation get, when it's something else (Outlook). */
  externalMessage: string | null;
  external: Audience;
};

/** A null message stays as it is on the server. `seen`: what the form was filled in from; it isn't
 * saved over anything newer. */
export type OutOfOfficeChange = {
  on: boolean;
  start: string | null;
  end: string | null;
  message: string | null;
  same: boolean;
  externalMessage: string | null;
  external: Audience;
  seen: Pick<OutOfOffice, "message" | "externalMessage" | "external">;
};

export const api = {
  bootstrap: () => invoke<Bootstrap>("bootstrap"),
  setClientId: (clientId: string) => invoke<void>("set_client_id", { clientId }),
  /** `oauthApp` unset: the built-in app when the build has one, else the user's own. */
  /** `loginHint`: the address to suggest on the sign-in page (an account from another PC). */
  signIn: (provider: Provider = "microsoft", oauthApp?: OAuthApp, loginHint?: string) =>
    invoke<Account>("sign_in", { provider, oauthApp: oauthApp ?? null, loginHint: loginHint ?? null }),
  setGoogleClient: (clientId: string, clientSecret: string | null) => invoke<void>("set_google_client", { clientId, clientSecret }),
  cancelSignIn: () => invoke<void>("cancel_sign_in"),
  /** Adds a shared mailbox, opened with the account `ownerId` (which asks for the permission in the browser the first time). */
  addSharedMailbox: (ownerId: number, address: string, ownTab: boolean) => invoke<Account>("add_shared_mailbox", { ownerId, address, ownTab }),
  setSharedMailboxNotify: (accountId: number, on: boolean) => invoke<void>("set_shared_mailbox_notify", { accountId, on }),
  /** `everywhere` (settings sync): sign it out on every PC that syncs, not just this one. */
  signOut: (accountId: number, everywhere = false) => invoke<void>("sign_out", { accountId, everywhere }),
  listFolders: (accountId: number) => invoke<Folder[]>("list_folders", { accountId }),
  /** Folders to open or move mail to, and Gmail labels, in every signed-in account. `counted`: with how much is unread in each label. */
  listMailFolders: (counted = false) => invoke<MailFolder[]>("list_mail_folders", { counted }),
  /** Moves conversations to one of their account's folders, as one undo step. `from`: Trash or Junk, when picked there. */
  /** How many of these conversations have each Gmail label any of them has: [label, how many]. */
  labelsOn: (targets: ThreadRef[], from: Mailbox | null = null) => invoke<[number, number][]>("labels_on", { targets, from }),
  /** Puts a Gmail label on conversations (`on`) or takes it off, as one undo step. `archive`: they leave the inbox too. */
  labelThreads: (targets: ThreadRef[], labelId: number, on: boolean, archive: boolean, from: Mailbox | null = null) =>
    invoke<ActionOutcome>("label_threads", { targets, labelId, on, archive, from }),
  /** Makes a label in Gmail (or finds the one of this name) and gives its id. */
  createLabel: (accountId: number, name: string) => invoke<number>("create_label", { accountId, name }),
  moveThreads: (targets: ThreadRef[], folderId: number, from: Mailbox | null = null) => invoke<ActionOutcome>("move_threads", { targets, folderId, from }),
  /**
   * Conversations in `mailbox` (null: all mail, for search). `split` picks a split-inbox tab
   * (0 = Inbox) and wins over both; `query` uses the query language (src-tauri/src/query.rs).
   * `hidden`: accounts toggled off in the footer legend. `folderId`, `labelId`: just that folder or label. `withServer`: a search also lists
   * what the server search (`searchServer`) found.
   */
  listThreads: (mailbox: Mailbox | null, query: string, split: number | null, cursor: Cursor | null, limit: number, hidden: number[] = [], withServer = false, folderId: number | null = null, labelId: number | null = null) =>
    invoke<ThreadRow[]>("list_threads", { mailbox, query, split, cursor, limit, hidden, withServer, folderId, labelId }),
  /** Searches the server for mail outside the cache window; results join the search's list until `clearServerSearch`. */
  searchServer: (query: string, hidden: number[] = []) => invoke<ServerSearchOutcome>("search_server", { query, hidden }),
  /** Fetches the rest of a conversation opened from server results; true when anything came. */
  fetchSearchConversation: (accountId: number, conversationId: string) =>
    invoke<boolean>("fetch_search_conversation", { accountId, conversationId }),
  /** Closes the server search: mail it fetched leaves the cache again. */
  clearServerSearch: () => invoke<void>("clear_server_search"),
  /** `from`: the view it's opened from. Messages in Deleted Items and Junk only show from Trash and Junk. */
  getThread: (accountId: number, conversationId: string, from: Mailbox | null = null) =>
    invoke<MessageRow[]>("get_thread", { accountId, conversationId, from }),
  getMessageBody: (messageId: number) => invoke<string>("get_message_body", { messageId }),
  syncNow: () => invoke<void>("sync_now"),
  setCacheLimits: (limits: CacheLimits) => invoke<void>("set_cache_limits", { limits }),
  setPreferences: (preferences: Preferences) => invoke<void>("set_preferences", { preferences }),
  recordOpen: (accountId: number, conversationId: string) => invoke<void>("record_open", { accountId, conversationId }),
  recentOpens: (limit = 50) => invoke<RecentOpen[]>("recent_opens", { limit }),
  /** Timed events by UTC instants [from, to); all-day events by local dates [fromDate, toDate). */
  listEvents: (from: string, to: string, fromDate: string, toDate: string) =>
    invoke<CalendarEvent[]>("list_events", { from, to, fromDate, toDate }),
  /** Fetches the days of a range outside the synced calendar. Resolves with the accounts that couldn't be asked. */
  fetchEvents: (from: string, to: string, fromDate: string, toDate: string) => invoke<string[]>("fetch_events", { from, to, fromDate, toDate }),
  inviteEvent: (messageId: number) => invoke<Invite | null>("invite_event", { messageId }),
  /** When people and rooms are busy in `[from, to)` (UTC instants), as this account may see it. */
  availability: (accountId: number, addresses: string[], from: string, to: string) => invoke<Availability>("availability", { accountId, addresses, from, to }),
  listRooms: (accountId: number) => invoke<RoomList>("list_rooms", { accountId }),
  /** The online meeting new events on this account can have ("teamsForBusiness", "hangoutsMeet"...), or null. */
  meetingProvider: (accountId: number, calendar: string | null) => invoke<string | null>("meeting_provider", { accountId, calendar }),
  /** Sign a known account in again in place (new tokens, optionally extra permissions); keeps its mail. */
  outOfOffice: (accountId: number) => invoke<{ access: boolean; settings: OutOfOffice | null }>("out_of_office", { accountId }),
  /** Asks for the permission it needs, in the browser. */
  connectOutOfOffice: (accountId: number) => invoke<void>("connect_out_of_office", { accountId }),
  setOutOfOffice: (accountId: number, change: OutOfOfficeChange) => invoke<OutOfOffice>("set_out_of_office", { accountId, change }),
  reconnectAccount: (accountId: number, addScopes?: string[]) => invoke<Account>("reconnect_account", { accountId, addScopes: addScopes ?? null }),
  /** Events with every word of `query`, on this PC. */
  searchEvents: (query: string) => invoke<CalendarEvent[]>("search_events", { query }),
  /** The same from the services; `failed`: accounts that couldn't be asked. `hidden` ones aren't. */
  searchEventsServer: (query: string, hidden: number[]) => invoke<{ events: CalendarEvent[]; failed: string[] }>("search_events_server", { query, hidden }),
  listCalendars: (accountId: number, fresh: boolean) => invoke<CalendarList>("list_calendars", { accountId, fresh }),
  setCalendarShown: (accountId: number, id: string, shown: boolean) => invoke<void>("set_calendar_shown", { accountId, id, shown }),
  createEvent: (accountId: number, event: NewEvent) => invoke<CalendarEvent>("create_event", { accountId, event }),
  eventDetail: (accountId: number, remoteId: string) => invoke<EventDetail>("event_detail", { accountId, remoteId }),
  eventForEdit: (accountId: number, remoteId: string, series: boolean) =>
    invoke<EditableEvent>("event_for_edit", { accountId, remoteId, series, timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone }),
  updateEvent: (accountId: number, remoteId: string, changes: EventChanges) => invoke<void>("update_event", { accountId, remoteId, changes }),
  deleteCalendarEvent: (accountId: number, remoteId: string, cancel: boolean, comment: string | null) =>
    invoke<void>("delete_calendar_event", { accountId, remoteId, cancel, comment }),
  respondToEvent: (accountId: number, eventRemoteId: string, response: Rsvp, series = false) =>
    invoke<void>("respond_to_event", { accountId, eventRemoteId, response, series }),
  snoozeThread: (accountId: number, conversationId: string, until: string, folderId: number | null = null, inSnoozed = false) =>
    invoke<ActionOutcome>("snooze_thread", { accountId, conversationId, until, folderId, inSnoozed }),
  /** Snoozes several conversations as one undo step. */
  snoozeThreads: (targets: ThreadRef[], until: string, folderId: number | null = null, inSnoozed = false) => invoke<ActionOutcome>("snooze_threads", { targets, until, folderId, inSnoozed }),
  unsnoozeThread: (accountId: number, conversationId: string) => invoke<void>("unsnooze_thread", { accountId, conversationId }),
  /** Sets a "no reply" reminder on conversations, or removes it (null), as one undo step. */
  remindThreads: (targets: ThreadRef[], until: string | null) => invoke<ActionOutcome>("remind_threads", { targets, until }),
  listSnoozed: () => invoke<SnoozedThread[]>("list_snoozed"),
  /** How to leave the mailing list a message came from; null if it isn't from one. */
  unsubscribeWay: (accountId: number, messageId: number) => invoke<UnsubscribeWay | null>("unsubscribe_way", { accountId, messageId }),
  /** Leaves it with its one-click request. False: the list turned it down. */
  unsubscribeOneClick: (accountId: number, messageId: number) => invoke<boolean>("unsubscribe_one_click", { accountId, messageId }),
  listSnippets: () => invoke<Snippet[]>("list_snippets"),
  desktopInstallation: () => invoke<"portable" | "installed" | "elsewhere" | null>("desktop_installation"),
  changeDesktopInstallation: (remove: boolean) => invoke<void>("change_desktop_installation", { remove }),
  getAutostart: () => invoke<boolean>("get_autostart"),
  /** Whether email links open in PeetMail; null when they can't (not installed, Android). */
  defaultMailApp: () => invoke<boolean | null>("default_mail_app"),
  makeDefaultMailApp: () => invoke<void>("make_default_mail_app"),
  setAutostart: (enabled: boolean) => invoke<void>("set_autostart", { enabled }),
  quitApp: () => invoke<void>("quit_app"),
  /** Android: send PeetMail to the background, as back on an app's root screen does. */
  moveToBackground: () => invoke<void>("move_to_background"),
  /** What was handed to PeetMail from outside: an email link, a clicked notification, a share (Android). */
  takePending: () => invoke<Pending>("take_pending"),
  /** How times are written here ("2:00 pm" or "14:00"), for reminders to match. */
  setClock: (hour12: boolean) => invoke<void>("set_clock", { hour12 }),
  /** "granted" | "denied" | "prompt"; `ask` shows Android's prompt if it hasn't been answered. */
  notificationPermission: (ask: boolean) => invoke<NotificationPermission>("notification_permission", { ask }),
  openNotificationSettings: () => invoke<void>("open_notification_settings"),
  openBatterySettings: () => invoke<void>("open_battery_settings"),
  /** Opens a link in the browser / mail app (recorded instead in tests). */
  openExternal: (url: string) => invoke<void>("open_external", { url }),
  setSnippets: (snippets: Snippet[]) => invoke<Snippet[]>("set_snippets", { snippets }),
  listSignatures: () => invoke<Signature[]>("list_signatures"),
  setSignatures: (signatures: Signature[]) => invoke<Signature[]>("set_signatures", { signatures }),
  threadAction: (accountId: number, conversationId: string, action: Action, undoable = true, folderId: number | null = null) =>
    invoke<ActionOutcome>("thread_action", { accountId, conversationId, action, undoable, folderId }),
  /** Acts on several conversations (a selection) as one undo step. */
  threadsAction: (targets: ThreadRef[], action: Action, folderId: number | null = null) => invoke<ActionOutcome>("threads_action", { targets, action, folderId }),
  /** Marks every conversation in a view (what `listThreads` lists for the same arguments) as read, as one undo step. */
  markViewRead: (mailbox: Mailbox | null, query: string, split: number | null, hidden: number[], withServer: boolean, folderId: number | null = null, labelId: number | null = null) =>
    invoke<ActionOutcome>("mark_view_read", { mailbox, query, split, hidden, withServer, folderId, labelId }),
  /** Blocked senders, muted conversations, and senders whose pictures always load. */
  mailRules: () => invoke<MailRules>("mail_rules"),
  /** Mutes conversations (archiving them) or unmutes them, as one undo step. */
  muteThreads: (targets: ThreadRef[], on: boolean, folderId: number | null = null) => invoke<ActionOutcome>("mute_threads", { targets, on, folderId }),
  /** Blocks a message's sender, whose mail goes to Junk. Returns their address. */
  blockSender: (accountId: number, messageId: number) => invoke<string>("block_sender", { accountId, messageId }),
  unblockSender: (address: string, accountId: number | null = null) => invoke<void>("unblock_sender", { accountId, address }),
  alwaysLoadImages: (address: string, on: boolean) => invoke<void>("always_load_images", { address, on }),
  /** `kept`: conversations left alone, as an agent has changed them since. */
  undo: () => invoke<{ label: string; kept: number } | null>("undo"),
  outboxStatus: () => invoke<OutboxStatus>("outbox_status"),
  sendMessage: (input: SendInput) => invoke<SendOutcome>("send_message", { input }),
  /** Hands a file's bytes to Rust as the raw request body. `inText`: a picture for the text. */
  addDraftFile: async (file: File, inText = false) =>
    invoke<DraftFile>("add_draft_file", new Uint8Array(await file.arrayBuffer()), {
      headers: { "x-file-name": encodeURIComponent(file.name), "x-file-type": file.type, ...(inText ? { "x-file-inline": "1" } : {}) },
    }),
  /** A picture in a draft's text, as a data URI. */
  draftPicture: (id: number) => invoke<string>("draft_picture", { id }),
  removeDraftFiles: (ids: number[]) => invoke<void>("remove_draft_files", { ids }),
  /** Saves (or updates, with its id) a draft. Returns its id. */
  /** `had`: the ids of the files it had when it was last saved or opened. What a sync attached to it
   * since, or took out, stays that way. */
  saveDraft: (id: number | null, accountId: number, draft: DraftDoc, had: number[] | null) => invoke<number>("save_draft", { id, accountId, draft, had }),
  /** The draft you're writing in just now (null: none). Agents leave it alone. */
  writingDraft: (id: number | null) => invoke<void>("writing_draft", { id }),
  listDrafts: () => invoke<SavedDraft[]>("list_drafts"),
  /** Discards a draft and its files. */
  deleteDraft: (id: number) => invoke<boolean>("delete_draft", { id }),
  /** Removes a draft with nothing left in it, but not its files. `had` as for `saveDraft`: with a file
   * attached elsewhere since, it stays. Returns whether it went. */
  dropEmptyDraft: (id: number, had: number[] | null) => invoke<boolean>("delete_draft", { id, keepFiles: true, had }),
  cancelSend: (id: number) => invoke<QueuedSend | null>("cancel_send", { id }),
  scheduledSends: () => invoke<QueuedSend[]>("scheduled_sends"),
  /** People from your mail and saved contacts, on this PC. */
  suggestContacts: (prefix: string) => invoke<Contact[]>("suggest_contacts", { prefix }),
  /** People in the account's organisation; nobody if it hasn't allowed that or can't be asked. */
  searchPeople: (accountId: number, text: string) => invoke<Contact[]>("search_people", { accountId, text }),
  peopleAccess: (accountId: number) => invoke<PeopleAccess>("people_access", { accountId }),
  /** Asks for the permissions in the browser, then fetches the contacts. */
  connectPeople: (accountId: number) => invoke<PeopleAccess>("connect_people", { accountId }),
  /** `folderId` null: the unified inbox (every signed-in account). */
  listSplits: (folderId: number | null, hidden: number[] = []) => invoke<SplitInfo[]>("list_splits", { folderId, hidden }),
  setSplits: (splits: Split[]) => invoke<void>("set_splits", { splits }),
  getMessageBodyWithImages: (messageId: number) => invoke<string>("get_message_body_with_images", { messageId }),
  listAttachments: (messageId: number) => invoke<Attachment[]>("list_attachments", { messageId }),
  privacy: () => invoke<Privacy>("privacy"),
  setCrashReports: (enabled: boolean) => invoke<void>("set_crash_reports", { enabled }),
  dismissPrivacyNotice: () => invoke<void>("dismiss_privacy_notice"),
  changelogSeen: () => invoke<string[] | null>("changelog_seen"),
  setChangelogSeen: (ids: string[]) => invoke<void>("set_changelog_seen", { ids }),
  setUsageData: (enabled: boolean) => invoke<void>("set_usage_data", { enabled }),
  uiEvents: (events: import("./perf").UiEvent[]) => invoke<void>("ui_events", { events }),
  reportError: (name: string, message: string, stack: string | null, mechanism: string) =>
    invoke<void>("report_error", { name, message, stack, mechanism }),
  updateStatus: () => invoke<UpdateStatus>("update_status"),
  checkForUpdates: () => invoke<UpdateStatus>("check_for_updates"),
  installUpdate: () => invoke<void>("install_update"),
  cancelUpdate: () => invoke<UpdateStatus>("cancel_update"),
  updatePreferences: (automatic: boolean, metered: boolean) => invoke<UpdateStatus>("update_preferences", { automatic, metered }),
  setUpdateChannel: (channel: UpdateChannel) => invoke<UpdateStatus>("set_update_channel", { channel }),
  downloadAttachment: (messageId: number, attachmentId: string, name: string) =>
    invoke<string>("download_attachment", { messageId, attachmentId, name }),
  /** An attachment's bytes, to show it here. */
  attachmentPreview: (messageId: number, attachmentId: string) => invoke<ArrayBuffer>("attachment_preview", { messageId, attachmentId }),
  /** Saves all of a message's attachments to Downloads. */
  saveAllAttachments: (messageId: number) => invoke<{ saved: string[]; failed: string[]; error: string | null }>("save_all_attachments", { messageId }),
  /** Where a message is on Outlook's or Gmail's own site. */
  messageWebLink: (messageId: number) => invoke<string>("message_web_link", { messageId }),
  /** Opens an attachment in its default app (refused for files that run programs). */
  openAttachment: (messageId: number, attachmentId: string, name: string) =>
    invoke<void>("open_attachment", { messageId, attachmentId, name }),
  healthIssues: () => invoke<HealthIssue[]>("health_issues"),
  feedbackOptions: () => invoke<FeedbackOptions>("feedback_options"),
  /** Saves the diagnostics zip to Downloads; returns its path. */
  exportDiagnostics: () => invoke<string>("export_diagnostics"),
  sendFeedback: (message: string, email: string | null, includeDiagnostics: boolean) =>
    invoke<void>("send_feedback", { message, email, includeDiagnostics }),
};

/** Something outside PeetMail the startup health checks found (health.rs). */
export interface HealthIssue {
  id: "db_integrity" | "disk_space" | "data_dir" | "clock" | "webview";
  severity: "error" | "warning";
  title: string;
  detail: string;
}

export const onHealthChanged = (cb: (issues: HealthIssue[]) => void): Promise<UnlistenFn> =>
  listen<HealthIssue[]>("health-changed", (e) => cb(e.payload));

/** What Help → Report a problem can do in this build. */
export interface FeedbackOptions {
  /** Feedback can be sent to the developers from the app. */
  sentry: boolean;
  /** The address "Prefer email?" writes to, if this build has one. */
  email: string | null;
}

export const onMailChanged = (cb: (p: { accountId: number; folderId: number }) => void): Promise<UnlistenFn> =>
  listen<{ accountId: number; folderId: number }>("mail-changed", (e) => cb(e.payload));

/** Something was handed to PeetMail from outside: `api.takePending` has it. */
export const onHandoff = (cb: () => void): Promise<UnlistenFn> => listen("handoff", () => cb());
/** An event was saved without the Google Meet it asked for: the account can't add one. */
export const onSavedWithoutMeet = (cb: () => void): Promise<UnlistenFn> => listen("saved-without-meet", () => cb());
export const onOutbox = (cb: (s: OutboxStatus) => void): Promise<UnlistenFn> =>
  listen<OutboxStatus>("outbox-changed", (e) => cb(e.payload));

export type Rsvp = "accept" | "tentative" | "decline";
/** A new event: timed ones as UTC ISO instants, all-day ones as YYYY-MM-DD (end exclusive). */
export type NewEvent = {
  subject: string;
  start: string;
  end: string;
  allDay: boolean;
  location: string | null;
  /** IANA zone the all-day dates belong to. */
  timeZone: string;
  /** Another of a Google account's calendars than its own. */
  calendar?: string;
  /** A full event's other fields (the editor). */
  details?: EventChanges;
};

export type EventTimes = {
  /** Timed: UTC ISO instants. All-day: YYYY-MM-DD (end exclusive). */
  start: string;
  end: string;
  allDay: boolean;
  timeZone: string;
  /** Wall-clock start/end in timeZone (YYYY-MM-DDTHH:MM:SS), sent for a series so it keeps its local time. */
  localStart?: string;
  localEnd?: string;
};
export type EditAttendee = { name: string | null; address: string; optional: boolean; response?: string | null; /** A room being booked. */ resource?: boolean };
/** A meeting room of a Microsoft 365 tenant. */
export type Room = { name: string; address: string; capacity: number | null; building: string | null };
/** Rooms, or (when there are none) the permission that would list them. */
export type RoomList = { rooms: Room[]; needs: { scope: string; admin: boolean } | null };
/** What an edit changes; missing fields stay as they are. */
export type EventChanges = {
  subject?: string;
  times?: EventTimes;
  /** "" clears it. */
  location?: string;
  /** The room's mailbox when the location is a room. */
  locationEmail?: string;
  descriptionHtml?: string;
  attendees?: EditAttendee[];
  showAs?: string;
  reminder?: { minutes: number | null };
  sensitivity?: "normal" | "private";
  /** null stops it repeating. */
  recurrence?: Recurrence | null;
  /** Adds an online meeting from this provider (see `meetingProvider`). */
  onlineMeeting?: string;
};
/** The event the editor works on (fresh from the server). */
export type EditableEvent = {
  remoteId: string;
  subject: string;
  times: EventTimes;
  location: string;
  locationEmail: string | null;
  descriptionHtml: string;
  attendees: EditAttendee[];
  showAs: string;
  reminderMinutes: number | null;
  reminderDefault: boolean;
  sensitivity: "normal" | "private";
  recurrence: Recurrence | null;
  /** It already has an online meeting (Teams, Meet...). */
  onlineMeeting: boolean;
  isOrganizer: boolean;
  series: boolean;
};
/** The calendar event behind a meeting-invite message. */
export type Invite = {
  meetingMessageType: string | null;
  /** newMeetingRequest | fullUpdate | informationalUpdate | silentUpdate | outdated | ... */
  meetingRequestType: string | null;
  /** Where an updated meeting used to be (UTC instants / text). */
  previousStart: string | null;
  previousEnd: string | null;
  previousLocation: string | null;
  /** How the series repeats; `event` is then the series master (its first occurrence's times). */
  recurrence: Recurrence | null;
  event: CalendarEvent;
  /** For a series: its next meeting in the cached calendar (what the sidebar shows). */
  next: CalendarEvent | null;
};

export const onScheduledChanged = (cb: () => void): Promise<UnlistenFn> => listen("scheduled-changed", () => cb());

/** A sync brought drafts in from Outlook or Gmail (new, changed or deleted there). */
export const onDraftsChanged = (cb: () => void): Promise<UnlistenFn> => listen("drafts-changed", () => cb());

export const onCalendarChanged = (cb: () => void): Promise<UnlistenFn> => listen("calendar-changed", () => cb());

/** Settings → Privacy (src-tauri/src/crash.rs). */
export type Privacy = {
  configured: boolean;
  crashReports: boolean;
  usageConfigured: boolean;
  usageData: boolean;
  installId: string;
  noticeSeen: boolean;
};

/** Automatic updates (src-tauri/src/update.rs). */
export type UpdateChannel = "stable" | "canary";
export type UpdateStatus = {
  /** Increases with every change; a lower one is stale. */
  seq: number;
  state: "disabled" | "idle" | "checking" | "available" | "waiting" | "downloading" | "verifying" | "installing" | "ready" | "upToDate" | "error";
  channel: UpdateChannel;
  installedChannel: UpdateChannel;
  automatic: boolean;
  metered: boolean;
  restarted: boolean;
  downloaded: number;
  total: number | null;
  currentVersion: string;
  /** The version found (downloading or ready). */
  version: string | null;
  notes: string | null;
  message: string | null;
  lastCheck: string | null;
};

export const onUpdateStatus = (cb: (s: UpdateStatus) => void): Promise<UnlistenFn> =>
  listen<UpdateStatus>("update-status", (e) => cb(e.payload));

export const onSyncStatus = (cb: (s: SyncStatus) => void): Promise<UnlistenFn> =>
  listen<SyncStatus>("sync-status", (e) => cb(e.payload));

// ---------- themes (src-tauri/src/themes.rs) ----------

export const themesApi = {
  get: () => invoke<ThemeSettings>("get_themes"),
  /** Saves only what's given. */
  set: (choice: { theme?: string; appearance?: Appearance }) => invoke<void>("set_theme", choice),
  /** Saves one of the user's own; an empty id makes a new one. Returns its id. */
  save: (theme: Theme) => invoke<string>("save_theme", { theme }),
  delete: (id: string) => invoke<void>("delete_theme", { id }),
  /** The window's own background follows the page's (and so do Android's status bar icons). `keep`: the next start opens in it. */
  paintWindow: (background: string, dark: boolean, keep: boolean) => invoke<void>("paint_window", { background, dark, keep }),
};

/** The theme, or the user's own ones, changed in some window of this PC. */
export const onThemesChanged = (cb: () => void): Promise<UnlistenFn> => listen("themes-changed", () => cb());

// ---------- settings sync (src-tauri/src/sync, docs/SYNC.md) ----------

/** How a mail account stands with the sync account. */
export type SyncLinkState = "linked" | "elsewhere" | "unlinked" | "failed" | "pending";
export type SettingsSyncStatus = {
  state: "off" | "idle" | "syncing" | "error";
  server: string | null;
  lastSyncedAt: string | null;
  error: string | null;
  /** A sign-in waiting for its next step. */
  pending: "join" | "create" | null;
  accounts: { accountId: number; email: string; state: SyncLinkState }[];
};
export type SyncConnected = { next: "join" | "create"; accounts: { id: number; email: string }[] };
export type SyncDevice = { id: number; name: string; createdAt: string; lastSeenAt: string; current: boolean };
export type SyncIdentity = { id: number; provider: "microsoft" | "google"; email: string | null; linkedAt: string };

/** An account or shared mailbox another PC syncs that this one doesn't have. `via`: the account that opens the mailbox. */
export type ElsewhereAccount = { provider: Provider | "shared"; email: string; oauthApp: OAuthApp; displayName: string | null; via: string | null };

/** Settings → Agents: who may read what through `peetmail-cli`. */
export type Agents = {
  on: boolean;
  /** They may change things, not only read. */
  changes: boolean;
  accounts: { id: string; kind: "mail" | "teams" | "whatsapp" | "signal"; name: string; shared: boolean; ticked: boolean; connected: boolean }[];
  /** Null while it's off. */
  program: { state: "ready" | "inTheWay" | "failed"; path: string; data: string | null; onPath: boolean; problem: string | null } | null;
  /** It's on, but agents can't get in. Or the accounts can't be listed. */
  problem: string | null;
};

/** Something an agent changed. */
export type AgentStep = { id: number; at: string; label: string; subjects: string[]; things: number; undone: boolean; kept: number };

/** An agent changed something, or (null) a step of theirs was undone. */
export const onAgentStep = (cb: (step: { id: number; label: string } | null) => void): Promise<UnlistenFn> =>
  listen<{ id: number; label: string } | null>("agent-step", (e) => cb(e.payload));

export const agentsApi = {
  change: (on: boolean) => invoke<Agents>("let_agents_change", { on }),
  /** The latest, up to `most`. */
  steps: (most: number) => invoke<{ steps: AgentStep[]; more: boolean }>("agent_steps", { most }),
  undo: (id: number) => invoke<{ label: string; undone: number; kept: number; already: boolean }>("undo_agent_step", { id }),
  status: () => invoke<Agents>("agents"),
  set: (on: boolean) => invoke<Agents>("set_agents", { on }),
  tick: (id: string, on: boolean) => invoke<Agents>("tick_agents", { id, on }),
};

/** Something an agent asks you to send, or do in a chat. */
export type AgentWaiting = { id: string } & ({ what: "mail"; to: string[]; subject: string } | { what: "chat"; chat: string; act: AgentChatAct; text: string });
export type AgentChatAct = "send" | "react" | "read";
export type AgentCard = AgentMailCard | AgentChatCard;
/** All of an email, as it would go. */
export type AgentMailCard = {
  what: "mail";
  id: string;
  draft: number;
  kind: DraftKind;
  askedAt: string;
  /** The address it's from. */
  account: string;
  shared: boolean;
  to: AgentRecipient[];
  cc: AgentRecipient[];
  bcc: AgentRecipient[];
  subject: string;
  text: string;
  /** It has text that doesn't show. */
  hidden: boolean;
  /** It may have. */
  unsure: boolean;
  files: { name: string; size: number; picture: boolean; forwarded: boolean }[];
  remindAt: string | null;
  /** What it answers or forwards, which goes along. */
  original: { from: string; at: string; to: string[]; subject: string; text: string; hidden: boolean; unsure: boolean } | null;
  /** Why it can't be approved from here. */
  problem: string | null;
  /** Stands for all of this. */
  token: string;
};
/** What would be done in a chat. */
export type AgentChatCard = {
  what: "chat";
  id: string;
  askedAt: string;
  act: AgentChatAct;
  /** `whatsapp:1`. */
  accountId: string;
  /** What you know the account by. */
  account: string;
  chat: string;
  group: boolean;
  /** Everybody else in it, or the first of them. */
  people: { name: string; address: string | null }[];
  peopleCount: number;
  /** Nothing of yours is in it, as far as this PC has it. */
  neverWritten: boolean;
  text: string | null;
  emoji: string | null;
  /** Put on, and not taken off. */
  on: boolean;
  /** The reaction of yours it replaces. */
  insteadOf: string | null;
  /** The message that's answered or reacted to. */
  about: AgentChatLine | null;
  /** How the chat ends. That it goes on is no reason to look at the card again. */
  recent: AgentChatLine[];
  /** There's more that's new before those. */
  moreUnread: boolean;
  /** Somebody wrote in it since the agent read it. */
  writtenSince: boolean;
  problem: string | null;
  token: string;
};
export type AgentChatLine = { from: string; mine: boolean; at: string; text: string; event: boolean; unread: boolean };
/** `neverWritten`: nothing you sent them is on this PC. `added`: they aren't on the message it answers. */
export type AgentRecipient = { address: string; neverWritten: boolean; added: boolean };

export const onAgentRequests = (cb: () => void): Promise<UnlistenFn> => listen("agent-requests", cb);
/** Something came in a chat, or one changed. */
export const onChatsArrived = (cb: () => void): Promise<UnlistenFn> => listen("chat-live", cb);

/** The card (agentRequests.svelte.ts). Only the main window may decide. */
export const requestsApi = {
  waiting: () => invoke<AgentWaiting[]>("agent_requests"),
  card: (id: string) => invoke<AgentCard | null>("agent_request", { id }),
  /** Sends it, if `token` is still what it says. */
  approve: (id: string, token: string) => invoke<SendOutcome>("approve_agent_request", { id, token }),
  /** The same, in a chat. Returns why a reaction or marking it read didn't work, if it didn't. */
  approveInChat: (id: string, token: string) => invoke<string | null>("approve_agent_request_in_chat", { id, token }),
  decline: (id: string) => invoke<void>("decline_agent_request", { id }),
  /** An email's draft, for the composer. A chat message goes to the chat window by itself. */
  takeOver: (id: string) => invoke<number | null>("take_over_agent_request", { id }),
};

export const settingsSyncApi = {
  status: () => invoke<SettingsSyncStatus>("settings_sync_status"),
  /** Accounts on other PCs that sync, not on this one (none while sync is off). */
  elsewhere: () => invoke<ElsewhereAccount[]>("synced_accounts"),
  dismissElsewhere: (provider: ElsewhereAccount["provider"], email: string) => invoke<void>("dismiss_synced_account", { provider, email }),
  connect: (server: string) => invoke<SyncConnected>("settings_sync_connect", { server }),
  /** The passphrase or the recovery key. */
  join: (secret: string) => invoke<SettingsSyncStatus>("settings_sync_join", { secret }),
  create: (accountId: number, passphrase: string) => invoke<{ recoveryKey: string }>("settings_sync_create", { accountId, passphrase }),
  cancel: () => invoke<void>("settings_sync_cancel"),
  syncNow: () => invoke<SettingsSyncStatus>("settings_sync_now"),
  devices: () => invoke<SyncDevice[]>("settings_sync_devices"),
  revoke: (deviceId: number) => invoke<void>("settings_sync_revoke", { deviceId }),
  identities: () => invoke<SyncIdentity[]>("settings_sync_identities"),
  unlink: (identityId: number) => invoke<void>("settings_sync_unlink", { identityId }),
  changePassphrase: (passphrase: string) => invoke<void>("settings_sync_change_passphrase", { passphrase }),
  recoveryKey: () => invoke<string>("settings_sync_recovery_key"),
  disable: () => invoke<void>("settings_sync_disable"),
  deleteAccount: () => invoke<void>("settings_sync_delete_account"),
};

export const onSettingsSyncStatus = (cb: (s: SettingsSyncStatus) => void): Promise<UnlistenFn> =>
  listen<SettingsSyncStatus>("settings-sync-status", (e) => cb(e.payload));

/** Settings another device changed (`keys`), so whatever shows them reloads. */
export const onSettingsChanged = (cb: (keys: string[]) => void): Promise<UnlistenFn> =>
  listen<{ keys: string[] }>("settings-changed", (e) => cb(e.payload.keys));
