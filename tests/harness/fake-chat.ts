// Teams chats for the fake Graph server: the endpoints src-tauri/src/chat calls, with the
// rules real Graph enforces (scopes, page sizes, who may edit what, one one-on-one chat per
// person). `receive` is someone else writing.

import { randomUUID } from "node:crypto";
import { PIXEL_PNG } from "./fixtures.ts";

type Json = Record<string, any>;
type Who = { id: string; name: string; mail: string; guest?: boolean };
type Message = Json & { id: string; createdDateTime: string };
type Chat = { id: string; chatType: "oneOnOne" | "group" | "meeting"; topic: string | null; created: string; hidden: boolean; readAt: string; members: Who[]; messages: Message[] };
/** What Graph calls when a chat changes. */
type Subscription = { id: string; resource: string; changeType: string; notificationUrl: string; lifecycleNotificationUrl: string | null; clientState: string | null; expirationDateTime: string; paused: boolean };
type Answer = { status: number; body?: Json; bytes?: Buffer };

export const CHAT_TENANT = "f0f0f0f0-0000-4000-8000-000000000001";
export const SAM_CHAT = "19:sam@unq.gbl.spaces";
export const LAUNCH_CHAT = "19:launch@thread.v2";
export const TRIO_CHAT = "19:trio@thread.v2";
export const MEETING_CHAT = "19:meeting_weekly@thread.v2";
export const HIDDEN_CHAT = "19:hidden@thread.v2";

export const SAM: Who = { id: "5a000000-0000-4000-8000-000000000001", name: "Sam Carter", mail: "sam@contoso.com" };
export const PRIYA: Who = { id: "5a000000-0000-4000-8000-000000000002", name: "Priya Nair", mail: "priya@contoso.com" };
export const JO: Who = { id: "5a000000-0000-4000-8000-000000000003", name: "Jo O'Brien", mail: "jo@contoso.com" };
export const KIM: Who = { id: "5a000000-0000-4000-8000-000000000004", name: "Kim Lind", mail: "kim@fabrikam.io", guest: true };

const error = (status: number, code: string, message: string): Answer => ({ status, body: { error: { code, message } } });
const userRef = (w: Who) => ({ application: null, device: null, user: { "@odata.type": "#microsoft.graph.teamworkUserIdentity", id: w.id, displayName: w.name, userIdentityType: "aadUser", tenantId: CHAT_TENANT } });

export class FakeChats {
  chats = new Map<string, Chat>();
  images = new Map<string, Buffer>();
  readonly people = [SAM, PRIYA, JO, KIM];
  subscriptions = new Map<string, Subscription>();
  /** What Teams says to anyone who subscribes, instead of letting them. */
  refuse: string | null = null;
  /** Calls to webhooks go one after another, as they happened. */
  #calls: Promise<unknown> = Promise.resolve();
  #lastId = 0;
  readonly me: Who;
  readonly base: string;

  constructor(me: Who, base: string) {
    this.me = me;
    this.base = base;
    this.reset();
  }

  reset() {
    this.chats.clear();
    this.images.clear();
    this.subscriptions.clear();
    this.refuse = null;
    this.#lastId = 0;
    const now = Date.now();
    const at = (minutes: number) => now - minutes * 60_000;
    const { me } = this;
    const sam = this.#chat(SAM_CHAT, "oneOnOne", null, [me, SAM]);
    // Two pages of history before today's messages.
    for (let i = 1; i <= 60; i++) this.#add(sam, i % 3 ? SAM : me, `<p>History ${i}</p>`, at(3 * 1440 - i));
    this.#add(sam, SAM, "<p>Morning! Did the <strong>signage quote</strong> come back?</p>", at(42));
    const answer = this.#add(sam, me, "<p>Yes, came in under budget</p>", at(40));
    answer.reactions = [this.#reaction("👍", SAM)];
    const file = this.#add(sam, SAM, '<attachment id="plan"></attachment><p>Nice. The latest plan is here</p>', at(12));
    file.attachments = [{ id: "plan", contentType: "reference", contentUrl: "https://contoso.sharepoint.com/Launch%20plan.docx", name: "Launch plan.docx", content: null }];
    sam.readAt = file.createdDateTime;
    this.#add(sam, SAM, '<p>Can you look before lunch? <emoji id="smile" alt="🙂" title="Smile"></emoji></p>', at(4));

    const launch = this.#chat(LAUNCH_CHAT, "group", "Launch crew", [me, SAM, PRIYA, KIM]);
    const added = this.#add(launch, SAM, "<systemEventMessage/>", at(1600));
    Object.assign(added, { from: null, messageType: "systemEventMessage", eventDetail: { "@odata.type": "#microsoft.graph.membersAddedEventMessageDetail", initiator: userRef(SAM), members: [{ id: KIM.id, displayName: KIM.name }] } });
    this.#add(
      launch,
      KIM,
      `<p style="position:fixed" onclick="window.pwned=1">Formatted <em>safely</em></p><script>window.pwned=1</script><img src="x" onerror="window.pwned=1"><iframe src="https://evil.example"></iframe><p><a href="https://example.com/brief">The brief</a></p>`,
      at(1500),
    );
    const shot = this.#add(launch, PRIYA, "", at(95));
    shot.body.content = `<p>New banner</p><p><img src="${this.#host(launch, shot, Buffer.from(PIXEL_PNG, "base64"))}" alt="image" width="1" height="1"></p>`;
    this.#add(launch, PRIYA, `<p>And the old one</p><img src="${this.base.replace(/\/v1\.0$/, "")}/img/banner.png" alt="old banner">`, at(94));
    const named = this.#add(launch, PRIYA, `<p><at id="0">${me.name}</at> can you approve it?</p>`, at(90));
    named.mentions = [{ id: 0, mentionText: me.name, mentioned: userRef(me) }];
    launch.readAt = named.createdDateTime;

    const trio = this.#chat(TRIO_CHAT, "group", null, [me, SAM, JO]);
    trio.readAt = this.#add(trio, me, "<p>Lunch on Friday?</p>", at(1500)).createdDateTime;
    const meeting = this.#chat(MEETING_CHAT, "meeting", "Weekly sync", [me, PRIYA, JO]);
    meeting.readAt = this.#add(meeting, JO, "<p>Notes are in the usual place</p>", at(4000)).createdDateTime;
    const hidden = this.#chat(HIDDEN_CHAT, "group", "Old project", [me, JO, KIM]);
    hidden.hidden = true;
    this.#add(hidden, JO, "<p>Nobody should see this</p>", at(5000));
  }

  /** More one-line group chats, older than the rest: the list has a second page. */
  fill(count: number) {
    for (let i = 1; i <= count; i++) {
      const c = this.#chat(`19:extra${i}@thread.v2`, "group", `Extra ${i}`, [this.me, SAM, JO]);
      c.readAt = this.#add(c, JO, "<p>Hello</p>", Date.now() - (20 * 1440 + i) * 60_000).createdDateTime;
    }
  }

  /** Someone writes in a chat. */
  receive(chatId: string, html: string, from = "Sam Carter"): Message {
    const c = this.chats.get(chatId);
    const who = [this.me, ...this.people].find((p) => p.name === from);
    if (!c || !who) throw new Error(`no chat ${chatId}, or nobody called ${from}`);
    const m = this.#add(c, who, html);
    if (who === this.me) c.readAt = m.createdDateTime;
    this.#tell(c.id, m.id, "created");
    return m;
  }

  /** As `receive`, but Graph announces it before it has it to give. */
  receiveLate(chatId: string, html: string, from = "Sam Carter") {
    const c = this.chats.get(chatId)!;
    const who = this.people.find((p) => p.name === from)!;
    const at = (this.#lastId = Math.max(Date.now(), this.#lastId + 1));
    this.#tell(chatId, String(at), "created");
    setTimeout(() => this.#add(c, who, html, at), 800);
  }

  // ---------- subscriptions ----------

  #live = () => [...this.subscriptions.values()].filter((s) => Date.parse(s.expirationDateTime) > Date.now());

  #post(url: string, body: Json) {
    this.#calls = this.#calls.then(() => fetch(url, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) })).catch(() => {});
  }

  #tell(chatId: string, messageId: string, changeType: "created" | "updated" | "deleted") {
    const resource = `chats('${chatId}')/messages('${messageId}')`;
    for (const s of this.#live()) {
      // What happens while it waits for a new token is lost.
      if (s.paused || !s.changeType.split(",").includes(changeType)) continue;
      const base = { subscriptionId: s.id, clientState: s.clientState, tenantId: CHAT_TENANT, subscriptionExpirationDateTime: s.expirationDateTime };
      this.#post(s.notificationUrl, { value: [{ ...base, changeType, resource, resourceData: { id: messageId, "@odata.type": "#Microsoft.Graph.chatMessage", "@odata.id": resource } }] });
    }
  }

  /** Microsoft wants the subscriptions looked at: a new token, or they're gone. */
  lifecycle(lifecycleEvent: "reauthorizationRequired" | "subscriptionRemoved") {
    for (const s of this.#live()) {
      if (lifecycleEvent === "subscriptionRemoved") this.subscriptions.delete(s.id);
      else s.paused = true;
      if (s.lifecycleNotificationUrl) this.#post(s.lifecycleNotificationUrl, { value: [{ subscriptionId: s.id, clientState: s.clientState, tenantId: CHAT_TENANT, subscriptionExpirationDateTime: s.expirationDateTime, lifecycleEvent }] });
    }
  }

  /** https://learn.microsoft.com/en-us/graph/api/resources/subscription */
  async handleSubscriptions(method: string, id: string | undefined, b: Json, granted: string[]): Promise<Answer> {
    if (!granted.includes("chat.readwrite")) return error(403, "Forbidden", "Missing scope permissions on the request.");
    // The secret isn't given back.
    const shape = ({ paused: _, ...s }: Subscription) => ({ ...s, clientState: null, resource: s.resource.replace(/^\//, "") });
    if (!id && method === "GET") return { status: 200, body: { value: this.#live().map(shape) } };
    if (id && method === "GET") return error(400, "BadRequest", "Not served");
    const expiry = (): string | Answer => {
      const minutes = (Date.parse(b.expirationDateTime) - Date.now()) / 60_000;
      if (!(minutes > 0)) return error(400, "ValidationError", "Subscription expiration must be in the future.");
      if (minutes > 4320) return error(400, "ValidationError", "Subscription expiration can only be 4320 minutes in the future.");
      return new Date(Date.now() + Math.max(45, minutes) * 60_000).toISOString();
    };
    if (id) {
      const s = this.#live().find((x) => x.id === id);
      if (!s) return error(404, "ResourceNotFound", "The object was not found.");
      if (method === "DELETE") return (this.subscriptions.delete(id), { status: 204 });
      const until = expiry();
      if (typeof until !== "string") return until;
      Object.assign(s, { expirationDateTime: until, paused: false });
      return { status: 200, body: shape(s) };
    }
    if (this.refuse) return error(403, "Forbidden", this.refuse);
    if (String(b.resource).replace(/^\//, "") !== `users/${this.me.id}/chats/getAllMessages`) return error(403, "Forbidden", "Only your own chats.");
    const until = expiry();
    if (typeof until !== "string") return until;
    if (Date.parse(b.expirationDateTime) - Date.now() > 3_600_000 && !b.lifecycleNotificationUrl) return error(400, "ValidationError", "lifecycleNotificationUrl is required for subscriptions longer than an hour.");
    for (const url of new Set([b.notificationUrl, b.lifecycleNotificationUrl].filter(Boolean))) {
      // Real Graph takes only https, and could never reach this machine.
      if (!/^http:\/\/127\.0\.0\.1:/.test(url)) return error(400, "ValidationError", "The notification URL must be https.");
      const token = `Validation: Testing client application reachability <${randomUUID()}>`;
      const said = await fetch(`${url}?${new URLSearchParams({ validationToken: token })}`, { method: "POST", headers: { "Content-Type": "text/plain; charset=utf-8" } }).catch(() => null);
      if (said?.status !== 200 || !said.headers.get("content-type")?.startsWith("text/plain") || (await said.text()) !== token) return error(400, "ValidationError", "Subscription validation request failed.");
    }
    const same = this.#live().find((s) => s.changeType === b.changeType && s.resource === b.resource);
    if (same) return error(409, "ExtensionError", `Subscription Id ${same.id} already exists for the requested combination`);
    const s: Subscription = { id: randomUUID(), resource: b.resource, changeType: b.changeType, notificationUrl: b.notificationUrl, lifecycleNotificationUrl: b.lifecycleNotificationUrl ?? null, clientState: b.clientState ?? null, expirationDateTime: until, paused: false };
    this.subscriptions.set(s.id, s);
    return { status: 201, body: { ...shape(s), clientState: s.clientState } };
  }

  /** Someone changes a message elsewhere: an edit, a reaction. */
  change(chatId: string, messageId: string, edit: (m: Message) => void) {
    const m = this.messages(chatId).find((x) => x.id === messageId)!;
    edit(m);
    this.#touch(m);
  }

  react(chatId: string, messageId: string, type: string, who: Who) {
    this.change(chatId, messageId, (m) => m.reactions.push(this.#reaction(type, who)));
  }

  /** Edits, deletes and reactions all count as a change. */
  #touch(m: Message) {
    m.lastModifiedDateTime = new Date(Math.max(Date.now(), Date.parse(m.lastModifiedDateTime) + 1)).toISOString();
    this.#tell(m.chatId, m.id, m.deletedDateTime ? "deleted" : "updated");
  }

  messages(chatId: string): Message[] {
    return this.chats.get(chatId)?.messages ?? [];
  }

  #chat(id: string, chatType: Chat["chatType"], topic: string | null, members: Who[]): Chat {
    const c: Chat = { id, chatType, topic, created: new Date(Date.now() - 40 * 86_400_000).toISOString(), hidden: false, readAt: "0001-01-01T00:00:00Z", members, messages: [] };
    this.chats.set(id, c);
    return c;
  }

  #add(c: Chat, from: Who, html: string, at?: number): Message {
    // Teams' message ids are the time in milliseconds. New ones never share one, so the
    // order they came in is the order they list in.
    const id = at ?? Math.max(Date.now(), this.#lastId + 1);
    if (at === undefined) this.#lastId = id;
    const when = new Date(id).toISOString();
    const m: Message = {
      id: String(id), replyToId: null, etag: String(id), messageType: "message", createdDateTime: when, lastModifiedDateTime: when, lastEditedDateTime: null, deletedDateTime: null,
      chatId: c.id, importance: "normal", locale: "en-us", from: userRef(from), body: { contentType: "html", content: html }, attachments: [], mentions: [], reactions: [], eventDetail: null,
    };
    c.messages.push(m);
    c.messages.sort((a, b) => Date.parse(a.createdDateTime) - Date.parse(b.createdDateTime));
    return m;
  }

  #reaction(type: string, who: Who) {
    return { reactionType: type, displayName: null, createdDateTime: new Date().toISOString(), user: { application: null, device: null, user: { id: who.id, displayName: null, userIdentityType: "aadUser" } } };
  }

  /** Keeps a picture with a message; returns where Graph serves it. */
  #host(c: Chat, m: Message, bytes: Buffer): string {
    const id = Buffer.from(randomUUID()).toString("base64url");
    this.images.set(`${c.id}/${m.id}/${id}`, bytes);
    return `${this.base}/chats/${c.id}/messages/${m.id}/hostedContents/${id}/$value`;
  }

  #page<T>(all: T[], path: string, params: URLSearchParams, max: number, shape: (x: T) => Json): Answer {
    const top = Number(params.get("$top") ?? 20);
    if (!(top > 0 && top <= 50)) return error(400, "BadRequest", "The limit of '50' for Top query has been exceeded.");
    const skip = Number(params.get("$skiptoken") ?? 0);
    const size = Math.min(top, max);
    const body: Json = { value: all.slice(skip, skip + size).map(shape) };
    if (skip + size < all.length) {
      const next = new URLSearchParams(params);
      next.set("$skiptoken", String(skip + size));
      body["@odata.nextLink"] = `${this.base}${path}?${next}`;
    }
    return { status: 200, body };
  }

  #shape(c: Chat, expand = ""): Json {
    const last = c.messages.at(-1);
    const out: Json = {
      id: c.id, topic: c.topic, chatType: c.chatType, createdDateTime: c.created, lastUpdatedDateTime: c.created, tenantId: CHAT_TENANT,
      webUrl: `https://teams.microsoft.com/l/chat/${encodeURIComponent(c.id)}/0?tenantId=${CHAT_TENANT}`,
      viewpoint: { isHidden: c.hidden, lastMessageReadDateTime: c.readAt },
    };
    if (expand.includes("members")) {
      out.members = c.members.map((w) => ({ "@odata.type": "#microsoft.graph.aadUserConversationMember", id: `m-${w.id}`, roles: [w.guest ? "guest" : "owner"], displayName: w.name, userId: w.id, email: w.mail, tenantId: CHAT_TENANT }));
    }
    if (expand.includes("lastMessagePreview")) {
      out.lastMessagePreview = last ? { id: last.id, createdDateTime: last.createdDateTime, isDeleted: !!last.deletedDateTime, messageType: last.messageType, eventDetail: last.eventDetail, body: last.deletedDateTime ? { contentType: "text", content: "" } : last.body, from: last.from } : null;
    }
    return out;
  }

  /** Deleted messages keep their place and lose their content. */
  #shapeMessage = (m: Message): Json => (m.deletedDateTime ? { ...m, body: { contentType: "html", content: "" }, attachments: [], mentions: [], reactions: [] } : m);

  handle(method: string, p: string, params: URLSearchParams, body: Json, granted: string[]): Answer {
    const path = p.split("/").filter(Boolean).map(decodeURIComponent);
    if (path[0] === "users" && path.length === 1 && method === "GET") return this.#users(params, granted);
    if (!granted.includes("chat.readwrite")) return error(403, "Forbidden", "Missing scope permissions on the request. API requires one of 'Chat.Read, Chat.ReadWrite'.");

    if (path[0] === "me" && path.length === 2 && method === "GET") {
      const order = params.get("$orderby");
      if (order && order !== "lastMessagePreview/createdDateTime desc") return error(400, "BadRequest", `Can't order by ${order}`);
      const at = (c: Chat) => Date.parse(c.messages.at(-1)?.createdDateTime ?? c.created);
      const expand = params.get("$expand") ?? "";
      return this.#page([...this.chats.values()].sort((a, b) => at(b) - at(a)), p, params, expand.includes("members") ? 25 : 50, (c) => this.#shape(c, expand));
    }
    if (path[0] === "chats" && path.length === 1 && method === "POST") return this.#create(body);

    // Deleting is under /users/{me}; everything else is under /chats.
    const own = path[0] === "users";
    if (own && path[1] !== this.me.id) return error(403, "Forbidden", "Only your own messages.");
    const [, chatId, what, messageId, action, imageId, value] = own ? path.slice(2) : path;
    const c = this.chats.get(chatId);
    if (!c) return error(404, "NotFound", "No such chat");

    if (!own && (what === "markChatReadForUser" || what === "markChatUnreadForUser") && method === "POST") {
      if (body.user?.id !== this.me.id || body.user?.tenantId !== CHAT_TENANT) return error(400, "BadRequest", "user.id and user.tenantId are required.");
      // Unread starts at the last message, unless told where.
      const last = Date.parse(c.messages.at(-1)?.createdDateTime ?? c.created);
      c.readAt = new Date(what === "markChatReadForUser" ? last : last - 1).toISOString();
      return { status: 204 };
    }
    if (what !== "messages") return error(400, "BadRequest", `Not served: ${method} ${p}`);
    if (!messageId) {
      if (method === "POST") return this.#send(c, body);
      return this.#list(c, p, params);
    }
    if (messageId === "replyWithQuote" && method === "POST") {
      const quoted = c.messages.find((m) => m.id === body.messageIds?.[0]);
      if (!quoted || body.messageIds.length > 10) return error(400, "BadRequest", "messageIds must name messages in this chat.");
      return this.#send(c, body.replyMessage ?? {}, quoted);
    }
    const m = c.messages.find((x) => x.id === messageId);
    if (!m) return error(404, "NotFound", "No such message");
    if (action === "hostedContents" && value === "$value" && method === "GET") {
      const bytes = this.images.get(`${c.id}/${m.id}/${imageId}`);
      return bytes ? { status: 200, bytes } : error(404, "NotFound", "No such picture");
    }
    const mine = m.from?.user?.id === this.me.id;
    if (!action && method === "PATCH" && !own) {
      if (!mine) return error(403, "Forbidden", "Only the sender can change a message.");
      if (m.deletedDateTime) return error(404, "NotFound", "The message was deleted.");
      const bad = this.#checkBody(body);
      if (bad) return bad;
      m.body = { contentType: body.body.contentType ?? "text", content: body.body.content };
      m.lastEditedDateTime = new Date().toISOString();
      this.#touch(m);
      return { status: 204 };
    }
    if (own && method === "POST" && (action === "softDelete" || action === "undoSoftDelete")) {
      if (!mine) return error(403, "Forbidden", "Only the sender can delete a message.");
      m.deletedDateTime = action === "softDelete" ? new Date().toISOString() : null;
      this.#touch(m);
      return { status: 204 };
    }
    if (!own && method === "POST" && (action === "setReaction" || action === "unsetReaction")) {
      if (!body.reactionType) return error(400, "BadRequest", "reactionType is required.");
      m.reactions = m.reactions.filter((r: Json) => !(r.reactionType === body.reactionType && r.user.user.id === this.me.id));
      if (action === "setReaction") m.reactions.push(this.#reaction(body.reactionType, this.me));
      this.#touch(m);
      return { status: 204 };
    }
    return error(400, "BadRequest", `Not served: ${method} ${p}`);
  }

  /** Newest first by one of two times, optionally only those before or after one. */
  #list(c: Chat, p: string, params: URLSearchParams): Answer {
    const by = (params.get("$orderby") ?? "lastModifiedDateTime desc").match(/^(createdDateTime|lastModifiedDateTime) desc$/)?.[1];
    if (!by) return error(400, "BadRequest", "Only createdDateTime desc or lastModifiedDateTime desc.");
    const filter = params.get("$filter");
    const f = filter?.match(/^(createdDateTime|lastModifiedDateTime) (gt|lt) (\d{4}-\d\d-\d\dT[\d:.]+Z)$/);
    if (filter && (!f || f[1] !== by || (by === "createdDateTime" && f[2] === "gt"))) return error(400, "BadRequest", "$filter has to be on the property in $orderby; createdDateTime takes only lt.");
    const at = (m: Message) => Date.parse(m[by]);
    const hit = (m: Message) => !f || (f[2] === "gt" ? at(m) > Date.parse(f[3]) : at(m) < Date.parse(f[3]));
    return this.#page([...c.messages].reverse().filter(hit).sort((a, b) => at(b) - at(a)), p, params, 50, this.#shapeMessage);
  }

  #checkBody(b: Json): Answer | null {
    const content = b.body?.content;
    if (typeof content !== "string" || !content.trim()) return error(400, "BadRequest", "Missing body content");
    const used = [...content.matchAll(/<at id="(\d+)">/g)].map((x) => Number(x[1])).sort();
    const given = (b.mentions ?? []).map((x: Json) => x.id).sort();
    if (JSON.stringify(used) !== JSON.stringify(given)) return error(400, "BadRequest", "Mentions in the body and in mentions don't match.");
    return null;
  }

  #send(c: Chat, b: Json, quoted?: Message): Answer {
    const bad = this.#checkBody(b);
    if (bad) return bad;
    const m = this.#add(c, this.me, "");
    let html: string = b.body.content;
    if (b.body.contentType !== "html") html = html.replace(/&/g, "&amp;").replace(/</g, "&lt;");
    for (const h of b.hostedContents ?? []) {
      html = html.replaceAll(`../hostedContents/${h["@microsoft.graph.temporaryId"]}/$value`, this.#host(c, m, Buffer.from(h.contentBytes, "base64")));
    }
    if (html.includes("../hostedContents/")) {
      c.messages = c.messages.filter((x) => x !== m);
      return error(400, "BadRequest", "The body names a hosted content that wasn't sent.");
    }
    if (quoted) {
      html = `<attachment id="${quoted.id}"></attachment>${html}`;
      const preview = quoted.body.content.replace(/<[^>]*>/g, "");
      m.attachments = [{ id: quoted.id, contentType: "messageReference", contentUrl: null, name: null, content: JSON.stringify({ messageId: quoted.id, messagePreview: preview, messageSender: quoted.from }) }];
    }
    m.body.content = html;
    m.mentions = b.mentions ?? [];
    c.readAt = m.createdDateTime;
    this.#tell(c.id, m.id, "created");
    return { status: 201, body: m };
  }

  #create(b: Json): Answer {
    const members: Who[] = [];
    for (const m of b.members ?? []) {
      const id = String(m["user@odata.bind"] ?? "").match(/\/users\('([^']+)'\)$/)?.[1];
      const who = [this.me, ...this.people].find((w) => w.id === id);
      if (!who) return error(400, "BadRequest", `No such user: ${id}`);
      if (m.roles?.[0] !== (who.guest ? "guest" : "owner")) return error(400, "BadRequest", "Invalid role specified for member.");
      members.push(who);
    }
    if (!members.includes(this.me)) return error(403, "Forbidden", "The caller must be a member of the chat.");
    if (b.chatType === "oneOnOne") {
      if (members.length !== 2) return error(400, "BadRequest", "A oneOnOne chat has two members.");
      if ("topic" in b) return error(400, "BadRequest", "Topic can't be set on a oneOnOne chat.");
      const have = [...this.chats.values()].find((c) => c.chatType === "oneOnOne" && members.every((w) => c.members.includes(w)));
      if (have) return { status: 201, body: this.#shape(have) };
    } else if (members.length < 3) return error(400, "BadRequest", "A group chat has at least three members here.");
    const c = this.#chat(`19:${randomUUID()}@${b.chatType === "oneOnOne" ? "unq.gbl.spaces" : "thread.v2"}`, b.chatType, b.topic ?? null, members);
    c.created = new Date().toISOString();
    return { status: 201, body: this.#shape(c) };
  }

  #users(params: URLSearchParams, granted: string[]): Answer {
    if (!granted.includes("user.readbasic.all")) return error(403, "Authorization_RequestDenied", "Insufficient privileges to complete the operation.");
    const row = (w: Who) => ({ id: w.id, displayName: w.name, givenName: w.name.split(" ")[0], surname: w.name.split(" ")[1], mail: w.mail, userPrincipalName: w.guest ? `${w.mail.replace("@", "_")}#EXT#@contoso.com` : w.mail });
    // startswith(field,'text') or ...: quotes inside are doubled.
    const tests = (params.get("$filter") ?? "").split(" or ").map((t) => t.match(/^startswith\((\w+),'((?:[^']|'')*)'\)$/));
    if (tests.some((t) => !t)) return error(400, "Request_UnsupportedQuery", "Unsupported filter");
    const hit = (u: Json) => tests.some((t) => String(u[t![1]] ?? "").toLowerCase().startsWith(t![2].replaceAll("''", "'").toLowerCase()));
    const fields = (params.get("$select") ?? "id,displayName").split(",");
    const value = [this.me, ...this.people].map(row).filter(hit).slice(0, Number(params.get("$top") ?? 100));
    return { status: 200, body: { value: value.map((u: Json) => Object.fromEntries(fields.map((f) => [f, u[f]]))) } };
  }
}
