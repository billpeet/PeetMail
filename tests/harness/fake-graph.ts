// Fake Microsoft identity platform + Graph mail API for tests and offline dev.
// No dependencies. Implements just what PeetMail calls, with real semantics where
// it matters: PKCE verification, token expiry and refresh, delta paging with
// next/delta links, partial and @removed delta items, 429 throttling, 410 resync.
//
// Run standalone:  node tests/harness/fake-graph.ts [--port 4010]
// Control API (JSON): see `controlRoutes` below, or GET /_test for a summary.

import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import { createHash, createSign, generateKeyPairSync, randomBytes } from "node:crypto";
import { pathToFileURL } from "node:url";
import {
  ACCOUNT,
  defaultMailbox,
  FOLDER_IDS,
  makeMessage,
  ME,
  PIXEL_PNG,
  type FakeAttachment,
  type FolderName,
  type GraphMessage,
  type Sender,
} from "./fixtures.ts";
import { defaultCalendar, makeEvent, type GraphEvent } from "./calendar-fixtures.ts";
import { FakeChats } from "./fake-chat.ts";

/** The only client ID the fake authority accepts. Anything else never redirects back, like Entra. */
/** The account's saved contacts (/me/contacts), nobody you've had mail from. */
export const CONTACTS = [
  { displayName: "Dr Olive Marsh", emailAddresses: [{ name: "Olive Marsh", address: "Olive@marshdental.example" }] },
  { displayName: "Pat (old Exchange entry)", emailAddresses: [{ name: "Pat", address: "/o=Contoso/ou=Exchange/cn=Recipients/cn=pat" }] },
  { displayName: "Theo Lindqvist", emailAddresses: [{ name: "Theo", address: "theo@home.example" }] },
];
/** The tenant's meeting rooms (findRooms). */
export const ROOMS = [
  { name: "Boardroom", address: "boardroom@contoso.com" },
  { name: "Huddle 1", address: "huddle1@contoso.com" },
  { name: "Room 4", address: "room4@contoso.com" },
];

export const CLIENT_ID = "11111111-2222-3333-4444-555555555555";
export const INBOX_ID = FOLDER_IDS.inbox;

const FOLDER_NAMES: Record<FolderName, string> = {
  inbox: "Inbox",
  sentitems: "Sent Items",
  archive: "Archive",
  deleteditems: "Deleted Items",
  junkemail: "Junk Email",
};

const b64url = (buf: Uint8Array) => Buffer.from(buf).toString("base64url");

// ---------- OpenID id_tokens ----------
// Signed like Entra's (RS256, a published key set), so the real sync server can check them.
// One key for the whole process: the two-mailbox proxy's fakes share it, and the issuer is a
// fixed template rather than a fake's own address, so tokens from either verify the same way.

/** Entra's multi-tenant issuer form; `{tenantid}` is the token's own `tid`. */
export const ID_ISSUER_TEMPLATE = "https://login.fake.test/{tenantid}/v2.0";
export const TEST_TENANT = "f0f0f0f0-0000-4000-8000-000000000001";
const ID_KEY = generateKeyPairSync("rsa", { modulusLength: 2048 });
const ID_KID = "fake-graph-key";
export const ID_JWKS = { keys: [{ ...ID_KEY.publicKey.export({ format: "jwk" }), kid: ID_KID, alg: "RS256", use: "sig" }] };

/** The object id a fake gives an account: stable for its address, like a real directory. */
export function objectId(mail: string) {
  const h = createHash("sha256").update(mail.toLowerCase()).digest("hex");
  return `${h.slice(0, 8)}-${h.slice(8, 12)}-${h.slice(12, 16)}-${h.slice(16, 20)}-${h.slice(20, 32)}`;
}

export function signIdToken(claims: Record<string, unknown>) {
  const header = b64url(Buffer.from(JSON.stringify({ alg: "RS256", kid: ID_KID, typ: "JWT" })));
  const payload = b64url(Buffer.from(JSON.stringify(claims)));
  const sig = createSign("RSA-SHA256").update(`${header}.${payload}`).sign(ID_KEY.privateKey);
  return `${header}.${payload}.${b64url(sig)}`;
}

type Json = Record<string, any>;
type FakeFolder = { id: string; displayName: string; isHidden: boolean; parentFolderId: string; isSearch?: boolean };
const ROOT_FOLDER = "AAMkAGI2-root";
/** Outlook's own folders that hold no mail to show, named as in a German mailbox: only the well-known name tells. */
const SYSTEM_FOLDERS: Record<string, { id: string; displayName: string }> = {
  drafts: { id: "AAMkAGI2-drafts", displayName: "Entwürfe" },
  outbox: { id: "AAMkAGI2-outbox", displayName: "Postausgang" },
  conversationhistory: { id: "AAMkAGI2-history", displayName: "Aufgezeichnete Unterhaltungen" },
};
/** A message being put together (POST /me/messages, createReply...), not yet sent. */
type Draft = { kind: string; from?: Json; messageId?: string; conversationId?: string; subject: string; html: string; to: Json[]; cc: Json[]; bcc: Json[]; attachments: FakeAttachment[]; modified?: string; going?: boolean };
/** An attachment upload session: the chunks received so far. */
type Upload = { draftId: string; name: string; contentType: string; isInline: boolean; contentId?: string; size: number; chunks: Buffer[]; received: number; ranges: string[] };
/** A shared mailbox the account may be able to open: a fake of its own, reached at /users/{address}. */
export type SharedMailbox = {
  fake: { graphUrl: string; account: { displayName: string; mail: string }; state: any; control(route: string, body?: Json): Promise<any>; close(): Promise<void> };
  /** Everything in it (Full Access), just its inbox, or nothing. */
  access: "full" | "inbox" | "none";
  /** Whether mail may be sent as it. */
  sendAs: boolean;
};
type ChangeKind = "upsert" | "partial" | "remove";
type Change = { seq: number; id: string; kind: ChangeKind; fields?: Json; folders: string[] };
type Session = { items: Json[]; pageSize: number; deltaLink: string };
type Reply = { (status: number, body: Json | string, headers?: Record<string, string>): void; bytes: (status: number, bytes: Buffer, contentType: string) => void };

export type RequestRecord = { method: string; path: string; query: string; status: number; at: number };

export type FakeConfig = {
  /** findRooms is refused unless the token was granted this scope (like some real tenants). */
  roomsNeedScope?: string;
  /** Scopes the user can't consent to (admin approval): asking for one comes back access_denied. */
  denyScopes?: string[];
  /** Return 400 for the delta `$filter`, like a tenant that doesn't support it. */
  rejectDeltaFilter: boolean;
  /** Next delta-link request returns 410 SyncStateNotFound (one-shot). */
  expireDelta: boolean;
  /** Access token lifetime in seconds. */
  tokenTtl: number;
  /** Delay added to every Graph response. */
  latencyMs: number;
  /** Message body requests return 500. */
  failBody: boolean;
  /** Invite lookups (a message with its event expanded) return 500. */
  failInvite: boolean;
  /** What GET /me/calendar says about online meetings. */
  meetingProviders: { allowedOnlineMeetingProviders: string[]; defaultOnlineMeetingProvider: string };
  /** Every write (PATCH, move, send) fails with this status; 0 = off. */
  failWrites: number;
  /** Graph answers nothing until this settles (from tests, not over /_test/config). */
  hold?: Promise<void> | null;
  /** Only requests whose path matches wait for it. */
  holdOnly?: RegExp | null;
  /** Requests whose path matches are carried out at once, but the answer travels until this settles. */
  lateAnswers?: { only: RegExp; until: Promise<void> } | null;
  /** The next N writes get their connection cut with no response, like a dropped socket. */
  dropWrites: number;
  /** The message delta of the folder with this id returns 400 ("": none). */
  failDelta: string;
  /** The next N message lookups inside a `$batch` are throttled, each on its own (the batch succeeds). */
  throttleBatched: number;
  /** Messages a fresh message delta leaves out, though they're there (Graph lists 5,000 at most). */
  unlisted: string[];
  /** Most messages a fresh message delta with a date filter lists, newest first (Graph: 5,000); 0 = all. */
  deltaCap: number;
  /** After the next page of an ordinary folder listing, this many of its messages are deleted (one-shot). */
  tidyWhileListing: number;
  /** Next calendar delta-link request returns 410 (one-shot). */
  expireCalendarDelta: boolean;
  /** Listing days outside the synced window (/me/calendarView) fails. */
  failCalendarView: boolean;
  /** Message delta leaves out "@odata.type" (the app must rely on meetingMessageType). */
  omitODataType: boolean;
  /** Message delta rejects the derived-type select (eventMessage/meetingMessageType) with 400. */
  rejectMeetingSelect: boolean;
  /** Adding an attachment to a draft fails with this status; 0 = off. */
  failAttachments: number;
  /** The next N sends go out, but their response is lost (the connection drops). */
  dropSendResponse: number;
  /** The next draft send goes out, but answers 503; the N after it are turned down with 429. */
  busySend: number;
  /** The next N draft sends answer 503 without going out. */
  refuseSend: number;
  /** ...and someone changes the draft in Outlook just then (also with throttleSend): its text
   * and recipient, or its last file, for another of the same name. */
  editRefused: "" | "text" | "file";
  /** The next N draft sends answer 500 and go out a little later: it's still a draft until the
   * next write to it, which finds it gone. */
  slowSend: number;
  /** The next N draft sends are turned down with 429. */
  throttleSend: number;
  /** The next N times someone asks whether a message is still a draft fail with a 500. */
  failDraftLookup: number;
  /** The next N draft sends lose both the draft (gone, not sent) and their response. */
  loseSend: number;
  /** The next N attachments added to a draft fail, as you send it from Outlook just then. */
  sentMeanwhile: number;
  /** The next N attachments added to a draft lose their response, and every request after
   * them fails too until `offline` is false. */
  offlineAtAttachment: number;
  /** The next N attachments added to a draft are there, but their response is lost. */
  loseAttachmentAnswer: number;
  /** ...and here they get a 503. */
  busyAttachment: number;
  /** How long an attachment that was added takes to answer, in ms. */
  slowAttachment: number;
  /** Attachments of a received message listed per answer (0: all), the rest behind a nextLink. */
  attachmentPage: number;
  /** Downloading the received attachment with this name fails. */
  failDownload: string;
  /** Every Graph request's connection drops. */
  offline: boolean;
  /** getSchedule: when people are busy (UTC instants). Whoever isn't here can't be seen. */
  schedules: Record<string, { start: string; end: string; status?: string }[]>;
  /** getSchedule fails. */
  failSchedule: boolean;
  /** The account is a personal one (Outlook.com): a short id, and no Teams. */
  personal?: boolean;
};

export type FakeOptions = {
  port?: number;
  mailbox?: GraphMessage[];
  count?: number;
  seed?: number;
  verbose?: boolean;
  /** Whose mailbox this is (default: the fixtures' ACCOUNT). */
  account?: { displayName: string; mail: string };
  /** Prefix for codes and tokens, so a proxy can tell two fakes' tokens apart (fake-pair.ts). */
  prefix?: string;
  /** Calendar events (default: the fixtures' calendar). */
  calendar?: GraphEvent[];
};

export async function startFakeGraph({ port = 0, mailbox, count, seed, verbose = false, account = ACCOUNT, prefix = "", calendar }: FakeOptions = {}) {
  const sharedMailboxes = new Map<string, SharedMailbox>();
  const state = {
    messages: new Map<string, GraphMessage>(),
    seq: 0,
    changes: [] as Change[],
    sessions: new Map<string, Session>(),
    codes: new Map<string, { challenge: string; redirectUri: string; scopes: string[] }>(),
    accessTokens: new Map<string, number>(), // token -> expiresAt (ms)
    /** What each access and refresh token was granted (lowercase). */
    tokenScopes: new Map<string, string[]>(),
    /** The query of each sign-in page opened (login_hint, scope...). */
    authorizations: [] as Record<string, string>[],
    refreshTokens: new Set<string>(),
    throttle: [] as { status: number; retryAfter: number }[],
    config: { rejectDeltaFilter: false, expireDelta: false, unlisted: [], deltaCap: 0, tidyWhileListing: 0, failDelta: "", throttleBatched: 0, tokenTtl: 3600, latencyMs: 0, failBody: false, failInvite: false, meetingProviders: { allowedOnlineMeetingProviders: ["teamsForBusiness"], defaultOnlineMeetingProvider: "teamsForBusiness" }, failWrites: 0, dropWrites: 0, expireCalendarDelta: false, failCalendarView: false, omitODataType: false, rejectMeetingSelect: false, failAttachments: 0, dropSendResponse: 0, busySend: 0, refuseSend: 0, editRefused: "", slowSend: 0, throttleSend: 0, sentMeanwhile: 0, failDraftLookup: 0, loseSend: 0, offlineAtAttachment: 0, loseAttachmentAnswer: 0, busyAttachment: 0, slowAttachment: 0, attachmentPage: 0, failDownload: "", schedules: {}, failSchedule: false, offline: false } as FakeConfig,
    requests: [] as RequestRecord[],
    events: new Map<string, GraphEvent>(),
    /** mailboxSettings.automaticRepliesSetting. */
    automaticReplies: {
      status: "disabled", externalAudience: "all", internalReplyMessage: "", externalReplyMessage: "",
      scheduledStartDateTime: { dateTime: "2026-01-01T00:00:00.0000000", timeZone: "UTC" }, scheduledEndDateTime: { dateTime: "2026-01-02T00:00:00.0000000", timeZone: "UTC" },
    } as Json,
    eventSeq: 0,
    eventChanges: [] as { seq: number; id: string; removed: boolean }[],
    /** Writes the app made: sends, replies, moves, patches. */
    sent: [] as Json[],
    /** Messages being put together before sending, by id. */
    drafts: new Map<string, Draft>(),
    uploads: new Map<string, Upload>(),
    /** Folders beyond the well-known ones: created by the app (POST /me/mailFolders) or a test, by id. */
    extraFolders: new Map<string, FakeFolder>(),
  };

  const defaults = { count, seed };
  function reset({ count = defaults.count, seed = defaults.seed, messages }: { count?: number; seed?: number; messages?: GraphMessage[] } = {}) {
    state.messages.clear();
    state.changes = [];
    state.events.clear();
    state.eventChanges = [];
    state.eventSeq = 0;
    for (const e of calendar ?? defaultCalendar()) state.events.set(e.id, e);
    state.sent = [];
    state.drafts.clear();
    state.uploads.clear();
    state.extraFolders.clear();
    state.sessions.clear();
    state.seq = 0;
    for (const m of messages ?? mailbox ?? defaultMailbox({ count, seed })) state.messages.set(m.id, m);
  }
  reset();

  const server = createServer((req, res) => handle(req, res).catch((e) => send(res, 500, { error: { message: String(e) } })));
  await new Promise<void>((r) => server.listen(port, "127.0.0.1", r));
  const origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;

  /** Teams chats (fake-chat.ts). */
  const chats = new FakeChats({ id: objectId(account.mail), name: account.displayName, mail: account.mail }, `${origin}/v1.0`);


  function send(res: ServerResponse, status: number, body: unknown, headers: Record<string, string> = {}) {
    const isHtml = typeof body === "string";
    res.writeHead(status, { "Content-Type": isHtml ? "text/html" : "application/json", ...headers });
    res.end(isHtml ? body : JSON.stringify(body));
  }

  async function readBody(req: IncomingMessage): Promise<Json> {
    const chunks: Buffer[] = [];
    for await (const c of req) chunks.push(c);
    const raw = Buffer.concat(chunks).toString();
    if (!raw) return {};
    if ((req.headers["content-type"] ?? "").includes("application/x-www-form-urlencoded")) {
      return Object.fromEntries(new URLSearchParams(raw));
    }
    return JSON.parse(raw);
  }

  function record(req: IncomingMessage, url: URL, status: number) {
    state.requests.push({ method: req.method ?? "GET", path: url.pathname, query: url.search, status, at: Date.now() });
    if (verbose) console.log(`${status} ${req.method} ${url.pathname}${url.search}`);
  }

  async function handle(req: IncomingMessage, res: ServerResponse) {
    const url = new URL(req.url ?? "/", origin);
    const p = url.pathname;
    const reply = ((status, body, headers) => {
      if (!p.startsWith("/_test")) record(req, url, status);
      const late = state.config.lateAnswers;
      if (late?.only.test(req.url ?? "")) void late.until.then(() => send(res, status, body, headers));
      else send(res, status, body, headers);
    }) as Reply;
    reply.bytes = (status, bytes, contentType) => {
      record(req, url, status);
      res.writeHead(status, { "Content-Type": contentType });
      res.end(bytes);
    };

    if (p.startsWith("/_test")) return control(req, res, url);
    if (p.startsWith("/oauth/")) return oauth(req, url, reply);
    if (p.startsWith("/img/")) {
      // Stand-in for a sender's image host (load-images tests).
      record(req, url, 200);
      res.writeHead(200, { "Content-Type": "image/png" });
      return res.end(Buffer.from(PIXEL_PNG, "base64"));
    }
    if (p.startsWith("/list/")) {
      // Stand-in for a mailing list's one-click unsubscribe (RFC 8058); /list/broken turns it down.
      let text = "";
      for await (const chunk of req) text += chunk;
      state.sent.push({ kind: "list", method: req.method, path: p, body: text, type: req.headers["content-type"], cookie: req.headers.cookie, authorization: req.headers.authorization });
      record(req, url, 200);
      res.writeHead(p === "/list/broken" ? 302 : 200, p === "/list/broken" ? { Location: `${origin}/list/elsewhere` } : {});
      return res.end();
    }
    if (p.startsWith("/upload/")) return uploadChunk(req, url, reply);
    if (p.startsWith("/v1.0/") || p.startsWith("/beta/")) {
      if (state.config.hold && (!state.config.holdOnly || state.config.holdOnly.test(req.url ?? ""))) await state.config.hold;
      if (state.config.latencyMs) await new Promise((r) => setTimeout(r, state.config.latencyMs));
      return graph(req, url, reply);
    }
    reply(404, { error: { code: "NotFound", message: p } });
  }

  // ---------- identity platform ----------

  async function oauth(req: IncomingMessage, url: URL, reply: Reply) {
    // OpenID discovery, as the sync server reads it (its MICROSOFT_DISCOVERY_URL points here).
    if (url.pathname === "/oauth/v2.0/.well-known/openid-configuration") {
      return reply(200, { issuer: ID_ISSUER_TEMPLATE, jwks_uri: `http://${req.headers.host}/oauth/discovery/keys` });
    }
    if (url.pathname === "/oauth/discovery/keys") return reply(200, ID_JWKS);
    if (url.pathname === "/oauth/authorize") {
      const q = url.searchParams;
      if (q.get("client_id") !== CLIENT_ID) {
        // Entra shows an error page and never redirects for an unknown application.
        return reply(400, `<h1>AADSTS700016</h1><p>Application with identifier '${q.get("client_id")}' was not found.</p>`);
      }
      if (q.get("code_challenge_method") !== "S256" || !q.get("code_challenge")) {
        return reply(400, "<h1>PKCE required</h1>");
      }
      const code = prefix + b64url(randomBytes(16));
      const redirectUri = q.get("redirect_uri") ?? "";
      const scopes = (q.get("scope") ?? "").toLowerCase().split(/\s+/).filter(Boolean);
      state.authorizations.push(Object.fromEntries(q));
      const back = new URL(redirectUri);
      const denied = (state.config.denyScopes ?? []).find((s) => scopes.includes(s.toLowerCase()));
      if (denied) {
        back.searchParams.set("error", "access_denied");
        back.searchParams.set("error_description", `AADSTS90094: Admin approval required for ${denied}.`);
        back.searchParams.set("state", q.get("state") ?? "");
        return reply(302, "", { Location: back.toString() });
      }
      state.codes.set(code, { challenge: q.get("code_challenge") ?? "", redirectUri, scopes });
      back.searchParams.set("code", code);
      back.searchParams.set("state", q.get("state") ?? "");
      return reply(302, "", { Location: back.toString() });
    }

    if (url.pathname === "/oauth/token" && req.method === "POST") {
      const f = await readBody(req);
      if (f.client_id !== CLIENT_ID) return reply(400, { error: "unauthorized_client", error_description: "bad client" });
      if (f.grant_type === "authorization_code") {
        const entry = state.codes.get(f.code);
        state.codes.delete(f.code);
        if (!entry) return reply(400, { error: "invalid_grant", error_description: "unknown code" });
        if (entry.redirectUri !== f.redirect_uri) return reply(400, { error: "invalid_grant", error_description: "redirect_uri mismatch" });
        const expected = b64url(createHash("sha256").update(f.code_verifier ?? "").digest());
        if (expected !== entry.challenge) return reply(400, { error: "invalid_grant", error_description: "PKCE verification failed" });
        return reply(200, issueTokens(entry.scopes));
      }
      if (f.grant_type === "refresh_token") {
        if (!state.refreshTokens.has(f.refresh_token)) return reply(400, { error: "invalid_grant", error_description: "refresh token revoked" });
        // Like Entra: a refresh may not ask for anything the user never consented to.
        const granted = state.tokenScopes.get(f.refresh_token) ?? [];
        const asked = (f.scope ?? "").toLowerCase().split(/\s+/).filter(Boolean);
        const missing = asked.filter((s: string) => !granted.includes(s));
        if (granted.length && missing.length) {
          return reply(400, { error: "invalid_grant", error_description: `AADSTS65001: The user or administrator has not consented to use the application (${missing.join(" ")}).` });
        }
        state.refreshTokens.delete(f.refresh_token); // rotate, like Entra
        return reply(200, issueTokens(granted));
      }
      return reply(400, { error: "unsupported_grant_type" });
    }
    reply(404, { error: "not_found" });
  }

  function issueTokens(scopes: string[]) {
    const access = `${prefix}at-${b64url(randomBytes(12))}`;
    const refresh = `${prefix}rt-${b64url(randomBytes(12))}`;
    state.accessTokens.set(access, Date.now() + state.config.tokenTtl * 1000);
    state.refreshTokens.add(refresh);
    state.tokenScopes.set(access, scopes);
    state.tokenScopes.set(refresh, scopes);
    const now = Math.floor(Date.now() / 1000);
    const oid = objectId(account.mail);
    const id_token = signIdToken({
      iss: ID_ISSUER_TEMPLATE.replace("{tenantid}", TEST_TENANT),
      aud: CLIENT_ID,
      sub: `pairwise-${oid}`,
      tid: TEST_TENANT,
      oid,
      preferred_username: account.mail,
      name: account.displayName,
      iat: now,
      exp: now + 3600,
    });
    return { token_type: "Bearer", access_token: access, refresh_token: refresh, id_token, expires_in: state.config.tokenTtl, scope: "Mail.ReadWrite" };
  }

  // ---------- graph ----------

  function graphError(reply: Reply, status: number, code: string, message: string, headers?: Record<string, string>) {
    reply(status, { error: { code, message } }, headers);
  }

  async function graph(req: IncomingMessage, url: URL, reply: Reply) {
    const token = (req.headers.authorization ?? "").replace(/^Bearer /, "");
    const exp = state.accessTokens.get(token);
    if (!exp || exp < Date.now()) return graphError(reply, 401, "InvalidAuthenticationToken", "Access token has expired or is not yet valid.");

    const t = state.throttle.shift();
    if (t) return graphError(reply, t.status, "TooManyRequests", "Throttled by test", { "Retry-After": String(t.retryAfter) });

    // Beta is served only where the app uses it (findRooms).
    const granted = state.tokenScopes.get(token) ?? [];
    if (url.pathname.startsWith("/beta/")) {
      if (url.pathname === "/beta/me/findRooms") {
        const need = state.config.roomsNeedScope?.toLowerCase();
        if (need && !granted.includes(need)) return graphError(reply, 403, "ErrorAccessDenied", "Access is denied. Check credentials and try again.");
        return reply(200, { value: ROOMS.map((r) => ({ name: r.name, address: r.address })) });
      }
      return graphError(reply, 400, "BadRequest", `Not in beta: ${url.pathname}`);
    }
    // The Places API needs Place.Read.All (admin consent).
    if (url.pathname === "/v1.0/places/microsoft.graph.room") {
      if (!granted.includes("place.read.all")) return graphError(reply, 403, "ErrorAccessDenied", "Access is denied. Check credentials and try again.");
      return reply(200, { value: ROOMS.map((r) => ({ displayName: r.name, emailAddress: r.address })) });
    }
    const p = url.pathname.replace(/^\/v1\.0/, "");
    const method = req.method ?? "GET";
    const isWrite = method !== "GET";
    if (state.config.offline) {
      req.socket.destroy();
      return;
    }
    if (method === "GET" && state.config.failDraftLookup > 0 && /^\/me\/messages\/[^/]+$/.test(p) && url.searchParams.get("$select")?.startsWith("isDraft")) {
      state.config.failDraftLookup--;
      return graphError(reply, 500, "ErrorInternalServerError", "Lookup failed (test)");
    }
    if (isWrite && state.config.dropWrites > 0) {
      state.config.dropWrites--;
      record(req, url, 0);
      req.socket.destroy();
      return;
    }
    if (isWrite && state.config.failWrites) {
      return graphError(reply, state.config.failWrites, "ErrorInternalServerError", "Write failed (test)");
    }

    if (p === "/me") return reply(200, { id: state.config.personal ? "0f1e2d3c4b5a6978" : objectId(account.mail), ...account, userPrincipalName: account.mail });
    const inShared = p.match(/^\/users\/([^/]+@[^/]+?)(\/.*)?$/);
    if (inShared) return sharedRequest(req, url, reply, decodeURIComponent(inShared[1]).toLowerCase(), inShared[2] ?? "", granted);
    if (/^\/(me\/chats|chats|users)(\/|$)/.test(p)) {
      const r = chats.handle(method, p, url.searchParams, isWrite ? await readBody(req) : {}, granted);
      if (r.bytes) return reply.bytes(200, r.bytes, "image/png");
      return reply(r.status, r.body ?? "");
    }
    if (p === "/me/contacts" && method === "GET") {
      if (!granted.includes("contacts.read")) return graphError(reply, 403, "ErrorAccessDenied", "Access is denied. Check credentials and try again.");
      // Pages can be any size.
      const skip = Number(url.searchParams.get("$skip") ?? 0);
      const next = new URL(url);
      next.searchParams.set("$skip", String(skip + 2));
      return reply(200, { value: CONTACTS.slice(skip, skip + 2), ...(CONTACTS.length > skip + 2 ? { "@odata.nextLink": next.toString() } : {}) });
    }
    if (/^\/subscriptions(\/|$)/.test(p)) {
      const r = await chats.handleSubscriptions(method, p.split("/")[2], method === "POST" || method === "PATCH" ? await readBody(req) : {}, granted);
      return reply(r.status, r.body ?? "");
    }
    if (p === "/me/mailboxSettings" || p === "/me/mailboxSettings/automaticRepliesSetting") {
      if (!granted.includes("mailboxsettings.readwrite")) return graphError(reply, 403, "ErrorAccessDenied", "Access is denied. Check credentials and try again.");
      if (method === "GET") return reply(200, p.endsWith("Setting") ? state.automaticReplies : { automaticRepliesSetting: state.automaticReplies });
      if (method !== "PATCH" || p.endsWith("Setting")) return graphError(reply, 405, "BadRequest", "Only PATCH /me/mailboxSettings changes them");
      const set = (await readBody(req)).automaticRepliesSetting as Json;
      if (set.status === "scheduled" && !(set.scheduledStartDateTime?.dateTime < set.scheduledEndDateTime?.dateTime)) return graphError(reply, 400, "ErrorInvalidParameter", "The scheduled time isn't valid");
      Object.assign(state.automaticReplies, set);
      state.sent.push({ kind: "automatic-replies", ...set });
      return reply(200, { automaticRepliesSetting: state.automaticReplies });
    }
    if (p === "/me/calendarView/delta") return calendarDelta(req, url, reply);
    // Unlike delta: every event in full, occurrences included, and no series masters.
    if (p === "/me/calendarView" && method === "GET") {
      const from = url.searchParams.get("startDateTime") ?? "", to = url.searchParams.get("endDateTime") ?? "";
      if (!from || !to) return graphError(reply, 400, "ErrorInvalidParameter", "startDateTime and endDateTime are required");
      if (state.config.failCalendarView) return graphError(reply, 500, "InternalServerError", "Calendar view failed (test)");
      const top = 1; // Pages can be any size.
      const skip = Number(url.searchParams.get("$skip") ?? 0);
      const inside = [...state.events.values()].filter((e) => e.type !== "seriesMaster" && eventInstant(e.start, e.isAllDay) < to && eventInstant(e.end, e.isAllDay) > from);
      const next = new URL(url);
      next.searchParams.set("$skip", String(skip + top));
      return reply(200, { value: inside.slice(skip, skip + top).map(fullForm), ...(skip + top < inside.length ? { "@odata.nextLink": `${origin}/v1.0${p}${next.search}` } : {}) });
    }

    // Searching: only contains(subject,'…') and …; series as themselves, without their occurrences.
    if (p === "/me/events" && method === "GET") {
      const filter = url.searchParams.get("$filter") ?? "";
      const words = [...filter.matchAll(/contains\(subject,'((?:[^']|'')*)'\)/g)].map((m) => m[1].replaceAll("''", "'").toLowerCase());
      if (!words.length || filter.replace(/contains\(subject,'(?:[^']|'')*'\)/g, "").replaceAll(" and ", "")) return graphError(reply, 400, "ErrorInvalidUrlQueryFilter", "The query filter isn't valid");
      if (state.config.failCalendarView) return graphError(reply, 500, "InternalServerError", "Event search failed (test)");
      const found = [...state.events.values()].filter((e) => e.type !== "occurrence" && words.every((w) => String(e.subject ?? "").toLowerCase().includes(w)));
      return reply(200, { value: found.map(fullForm) });
    }

    if (p === "/$batch" && method === "POST") {
      // GETs of folders, which is all the app batches. Answers come back in any order.
      const b = await readBody(req);
      if ((b.requests ?? []).length > 20) return graphError(reply, 400, "BadRequest", "Too many requests in the batch");
      const shared = new Map<string, Json>();
      for (const r of b.requests as Json[]) {
        const m = String(r.url).match(/^\/users\/([^/]+@[^/]+?)(\/.*)$/);
        if (!m) continue;
        const inside = await toShared(decodeURIComponent(m[1]).toLowerCase(), m[2], granted, { method: "GET" });
        shared.set(r.id, { status: inside.status, body: JSON.parse(inside.text()) });
      }
      const throttled = (url: string) => url.includes("/me/messages/") && state.config.throttleBatched > 0 && state.config.throttleBatched-- && { status: 429, headers: { "Retry-After": "1" }, body: { error: { code: "TooManyRequests", message: "Too many" } } };
      const responses = (b.requests as Json[]).map((r) => ({ id: r.id, ...(shared.get(r.id) || throttled(String(r.url)) || (folderGet(new URL(`${origin}${r.url}`)) ?? whereabouts(r.url as string) ?? { status: 404, body: { error: { code: "NotFound", message: r.url } } })) }));
      return reply(200, { responses: responses.reverse() });
    }
    if (method === "GET") {
      const f = folderGet(new URL(`${origin}${p}${url.search}`));
      if (f) return reply(f.status, f.body);
    }
    if (p === "/me/mailFolders" && method === "POST") {
      const b = await readBody(req);
      const f = { id: `folder-${++folderCount}`, displayName: String(b.displayName ?? ""), isHidden: !!b.isHidden, parentFolderId: ROOT_FOLDER };
      state.extraFolders.set(f.id, f);
      state.sent.push({ kind: "create-folder", ...f });
      return reply(201, f);
    }
    const deltaMatch = p.match(/^\/me\/mailFolders\/([^/]+)\/messages\/delta$/);
    if (deltaMatch) {
      const id = folderId(decodeURIComponent(deltaMatch[1]));
      if (!id) return graphError(reply, 404, "ErrorFolderNotFound", "Folder not found");
      return delta(req, url, reply, id);
    }

    if (method === "POST" && p === "/me/messages") {
      const m = await readBody(req);
      const id = `draft-${++draftCount}`;
      state.drafts.set(id, { kind: "new", from: m.from, subject: m.subject ?? "", html: m.body?.content ?? "", to: m.toRecipients ?? [], cc: m.ccRecipients ?? [], bcc: m.bccRecipients ?? [], attachments: [], modified: stamp(), conversationId: `conv-${id}` });
      state.sent.push({ kind: "draft-create", id });
      return reply(201, { id, subject: m.subject ?? "", conversationId: `conv-${id}`, internetMessageId: `<${id}@fake>` });
    }
    // The Drafts folder, listed (draft sync).
    if (p === "/me/mailFolders/drafts/messages" && method === "GET") {
      return reply(200, { value: [...state.drafts.entries()].map(([id, d]) => ({ id, lastModifiedDateTime: d.modified ?? "" })) });
    }
    // A folder's messages since a date, newest first, in pages.
    const folderList = p.match(/^\/me\/mailFolders\/([^/]+)\/messages$/);
    if (folderList && method === "GET") {
      const id = folderId(decodeURIComponent(folderList[1]));
      if (!id) return graphError(reply, 404, "ErrorFolderNotFound", "Folder not found");
      const [, cutoff, before] = url.searchParams.get("$filter")?.match(/^receivedDateTime ge (\S+)(?: and receivedDateTime lt (\S+))?$/) ?? [];
      if (!cutoff || url.searchParams.get("$orderby") !== "receivedDateTime desc") return graphError(reply, 400, "BadRequest", "Only receivedDateTime filters, newest first, are supported here");
      const top = Number(url.searchParams.get("$top") ?? 10);
      const skip = Number(url.searchParams.get("$skip") ?? 0);
      const inside = [...state.messages.values()].filter((m) => m.parentFolderId === id && m.receivedDateTime >= cutoff && (!before || m.receivedDateTime < before)).sort((a, b) => b.receivedDateTime.localeCompare(a.receivedDateTime));
      const body: Json = { value: inside.slice(skip, skip + top).map((m) => deltaMessage(m, (url.searchParams.get("$select") ?? "").includes("eventMessage/meetingMessageType"))) };
      if (inside.length > skip + top) {
        const next = new URL(url);
        next.searchParams.set("$skip", String(skip + top));
        body["@odata.nextLink"] = next.toString();
      }
      for (const m of inside.slice(skip, skip + state.config.tidyWhileListing)) {
        state.messages.delete(m.id);
        change(m.id, "remove");
      }
      state.config.tidyWhileListing = 0;
      return reply(200, body);
    }
    const draftRoute = p.match(/^\/me\/messages\/(draft-[^/]+)(?:\/(.*))?$/);
    if (draftRoute?.[2] === "send" && state.config.busySend > 0 && state.messages.has(decodeURIComponent(draftRoute[1]))) {
      state.config.busySend--;
      return graphError(reply, 429, "TooManyRequests", "Busy (test)");
    }
    // A sent draft keeps its immutable id: from then on it's an ordinary message.
    if (draftRoute && !state.messages.has(decodeURIComponent(draftRoute[1]))) return draftRequest(req, method, decodeURIComponent(draftRoute[1]), draftRoute[2] ?? "", reply);

    /** A one-call send went out: says so, or loses the answer. */
    const sentAtOnce = () => {
      if (state.config.dropSendResponse > 0) {
        state.config.dropSendResponse--;
        req.socket.destroy();
        return;
      }
      return reply(202, "");
    };
    if (method === "POST" && p === "/me/sendMail") {
      const b = await readBody(req);
      const m = b.message ?? {};
      sendCopy({ kind: "new", subject: m.subject ?? "", html: m.body?.content ?? "", to: m.toRecipients ?? [], cc: m.ccRecipients ?? [], bcc: m.bccRecipients ?? [] });
      return sentAtOnce();
    }

    const action = p.match(/^\/me\/messages\/([^/]+)\/(reply|replyAll|forward|move|createReply|createReplyAll|createForward)$/);
    if (action && method === "POST") {
      const msg = state.messages.get(decodeURIComponent(action[1]));
      if (!msg) return graphError(reply, 404, "ErrorItemNotFound", "The specified object was not found in the store.");
      const b = await readBody(req);
      if (action[2] === "move") {
        const dest = folderId(b.destinationId ?? "");
        if (!dest) return graphError(reply, 400, "ErrorInvalidIdMalformed", "Bad destinationId");
        const from = msg.parentFolderId;
        msg.parentFolderId = dest;
        change(msg.id, "upsert", undefined, [from, dest]);
        state.sent.push({ kind: "move", messageId: msg.id, destination: b.destinationId });
        return reply(201, metadata(msg));
      }
      const create = action[2].startsWith("create");
      const kind = (create ? action[2][6].toLowerCase() + action[2].slice(7) : action[2]) as "reply" | "replyAll" | "forward";
      const others = (list: GraphMessage["toRecipients"]) => list.filter((r) => r.emailAddress.address !== account.mail);
      const to =
        b.toRecipients ?? b.message?.toRecipients ??
        (kind === "forward" ? [] : kind === "reply" ? [msg.from] : [msg.from, ...others(msg.toRecipients)]);
      const cc = b.message?.ccRecipients ?? (kind === "replyAll" ? others(msg.ccRecipients) : []);
      const prefix = kind === "forward" ? "FW: " : "RE: ";
      const fields = {
        kind,
        from: b.message?.from as Json | undefined,
        messageId: msg.id,
        conversationId: msg.conversationId,
        subject: prefix + msg.subject.replace(/^(re|fw):\s*/i, ""),
        html: `${b.comment ?? ""}<hr><blockquote>${msg.body.content}</blockquote>`,
        to,
        cc,
        bcc: (b.message?.bccRecipients ?? []) as Json[],
      };
      if (create) {
        // Like Graph, a forward starts with the original's attachments (inline ones too).
        const id = `draft-${++draftCount}`;
        const attachments = kind === "forward" ? (msg.attachments ?? []).map((a, i) => ({ ...a, id: `${id}-fwd-${i}` })) : [];
        state.drafts.set(id, { ...fields, attachments, modified: stamp() });
        state.sent.push({ kind: "draft-create", id, from: action[2] });
        return reply(201, { id, subject: fields.subject, conversationId: fields.conversationId, internetMessageId: `<${id}@fake>` });
      }
      sendCopy(fields);
      return sentAtOnce();
    }

    // The calendar's online meeting providers (the editor's Teams toggle).
    if (p === "/me/calendar" && method === "GET") {
      return reply(200, { id: "cal-default", ...state.config.meetingProviders });
    }

    if (p === "/me/calendar/getSchedule" && method === "POST") {
      const b = await readBody(req);
      if (state.config.personal) return graphError(reply, 403, "ErrorAccessDenied", "Access is denied. Check credentials and try again.");
      if (state.config.failSchedule) return graphError(reply, 500, "InternalServerError", "Schedule lookup failed (test)");
      if (b.schedules.length > 20) return graphError(reply, 400, "ErrorInvalidParameter", "At most 20 schedules at once");
      const [from, to] = [`${b.startTime.dateTime}Z`, `${b.endTime.dateTime}Z`];
      if (Date.parse(to) - Date.parse(from) > 62 * 86_400_000) return graphError(reply, 400, "ErrorInvalidParameter", "The period is too long");
      const at = (iso: string) => ({ dateTime: `${new Date(iso).toISOString().slice(0, 19)}.0000000`, timeZone: "UTC" });
      return reply(200, {
        value: (b.schedules as string[]).map((scheduleId) => {
          const theirs = state.config.schedules[scheduleId.toLowerCase()];
          if (!theirs) return { scheduleId, error: { message: "Unable to resolve e-mail address to an Active Directory object.", responseCode: "ErrorMailRecipientNotFound" } };
          const items = theirs.filter((x) => Date.parse(x.start) < Date.parse(to) && Date.parse(x.end) > Date.parse(from));
          return { scheduleId, availabilityView: "0", scheduleItems: items.map((x) => ({ status: x.status ?? "busy", start: at(x.start), end: at(x.end) })) };
        }),
      });
    }

    if (p === "/me/events" && method === "POST") {
      const b = await readBody(req);
      if (!b.subject || !b.start?.dateTime || !b.end?.dateTime) return graphError(reply, 400, "ErrorInvalidRequest", "subject, start and end are required");
      // Timed events arrive in UTC; all-day ones as midnights in the user's zone (local here).
      const when = (t: { dateTime: string; timeZone: string }) => (t.timeZone === "UTC" ? new Date(`${t.dateTime}Z`) : new Date(t.dateTime));
      const e = makeEvent({
        id: `evt-created-${++createdCount}`,
        subject: b.subject,
        start: when(b.start),
        end: when(b.end),
        allDay: !!b.isAllDay,
        location: b.location?.displayName,
        showAs: b.showAs,
      });
      if (b.location) e.location = b.location;
      // A full event from the editor: guests, description, reminder, privacy, repeat.
      if (b.attendees) e.attendees = b.attendees.map((a: any) => ({ emailAddress: a.emailAddress, status: { response: "none" }, type: a.type ?? "required" }));
      if (b.body) e.body = b.body;
      if ("isReminderOn" in b) e.isReminderOn = b.isReminderOn;
      if (b.reminderMinutesBeforeStart !== undefined) e.reminderMinutesBeforeStart = b.reminderMinutesBeforeStart;
      if (b.sensitivity) e.sensitivity = b.sensitivity;
      if (b.recurrence) {
        e.recurrence = b.recurrence;
        e.type = "seriesMaster";
      }
      addOnlineMeeting(e, b);
      state.events.set(e.id, e);
      eventChange(e.id);
      state.sent.push({ kind: "create-event", id: e.id, body: b });
      return reply(201, fullForm(e));
    }

    const eventGet = p.match(/^\/me\/events\/([^/]+)$/);
    if (eventGet && method === "GET") {
      const e = state.events.get(decodeURIComponent(eventGet[1]));
      if (!e) return graphError(reply, 404, "ErrorItemNotFound", "The specified object was not found in the store.");
      return reply(200, fullForm(e));
    }
    if (eventGet && method === "PATCH") {
      const e = state.events.get(decodeURIComponent(eventGet[1]));
      if (!e) return graphError(reply, 404, "ErrorItemNotFound", "The specified object was not found in the store.");
      const b = await readBody(req);
      // UTC as is; all-day as its date; a local time in a zone (a series) converted, taking the
      // zone as this machine's (the app under test runs in the same one).
      const allDay = b.isAllDay ?? e.isAllDay;
      const utc = (t: { dateTime: string; timeZone: string }) =>
        t.timeZone === "UTC"
          ? { dateTime: `${t.dateTime}.0000000`, timeZone: "UTC" }
          : allDay
            ? { dateTime: `${t.dateTime.slice(0, 10)}T00:00:00.0000000`, timeZone: "UTC" }
            : { dateTime: `${new Date(t.dateTime).toISOString().slice(0, 19)}.0000000`, timeZone: "UTC" };
      const { start, end, attendees, ...rest } = b;
      Object.assign(e, rest);
      if (start) e.start = utc(start);
      if (end) e.end = utc(end);
      if (attendees) e.attendees = attendees.map((a: any) => ({ emailAddress: a.emailAddress, status: { response: "none" }, type: a.type ?? "required" }));
      if (b.recurrence === null) delete e.recurrence;
      addOnlineMeeting(e, b);
      if (e.type === "occurrence" && (start || end || b.subject)) e.type = "exception";
      e.bare = false;
      eventChange(e.id);
      state.sent.push({ kind: "update-event", id: e.id, body: b });
      return reply(200, fullForm(e));
    }
    if (eventGet && method === "DELETE") {
      const id = decodeURIComponent(eventGet[1]);
      if (!state.events.has(id)) return graphError(reply, 404, "ErrorItemNotFound", "The specified object was not found in the store.");
      for (const ev of [...state.events.values()]) {
        if (ev.id === id || ev.seriesMasterId === id) {
          state.events.delete(ev.id);
          eventChange(ev.id, true);
        }
      }
      state.sent.push({ kind: "delete-event", id });
      return reply(204, "");
    }
    const cancel = p.match(/^\/me\/events\/([^/]+)\/cancel$/);
    if (cancel && method === "POST") {
      const id = decodeURIComponent(cancel[1]);
      const e = state.events.get(id);
      if (!e) return graphError(reply, 404, "ErrorItemNotFound", "The specified object was not found in the store.");
      if (!e.isOrganizer) return graphError(reply, 400, "ErrorAccessDenied", "Your request can't be completed. You need to be an organizer to cancel a meeting.");
      const b = await readBody(req);
      for (const ev of [...state.events.values()]) {
        if (ev.id === id || ev.seriesMasterId === id) {
          state.events.delete(ev.id);
          eventChange(ev.id, true);
        }
      }
      state.sent.push({ kind: "cancel-event", id, comment: b.Comment ?? b.comment ?? "" });
      return reply(202, "");
    }

    const rsvp = p.match(/^\/me\/events\/([^/]+)\/(accept|tentativelyAccept|decline)$/);
    if (rsvp && method === "POST") {
      const e = state.events.get(decodeURIComponent(rsvp[1]));
      if (!e) return graphError(reply, 404, "ErrorItemNotFound", "The specified object was not found in the store.");
      const b = await readBody(req);
      const status = { accept: "accepted", tentativelyAccept: "tentativelyAccepted", decline: "declined" }[rsvp[2]]!;
      e.responseStatus = { response: status, time: new Date().toISOString() };
      eventChange(e.id);
      state.sent.push({ kind: "rsvp", eventId: e.id, response: status, sendResponse: b.sendResponse });
      return reply(202, "");
    }

    const attachmentValue = p.match(/^\/me\/messages\/([^/]+)\/attachments\/([^/]+)\/\$value$/);
    if (attachmentValue) {
      const msg = state.messages.get(decodeURIComponent(attachmentValue[1]));
      const att = msg?.attachments?.find((a) => a.id === decodeURIComponent(attachmentValue[2]));
      if (!att) return graphError(reply, 404, "ErrorItemNotFound", "Attachment not found");
      if (att.name === state.config.failDownload) return graphError(reply, 400, "ErrorAttachmentFailed", "Can't be downloaded (test)");
      return reply.bytes(200, Buffer.from(att.contentBytes, "base64"), att.contentType);
    }
    const attachments = p.match(/^\/me\/messages\/([^/]+)\/attachments$/);
    if (attachments) {
      const msg = state.messages.get(decodeURIComponent(attachments[1]));
      if (!msg) return graphError(reply, 404, "ErrorItemNotFound", "The specified object was not found in the store.");
      let list = msg.attachments ?? [];
      if ((url.searchParams.get("$filter") ?? "").includes("isInline eq true")) list = list.filter((a) => a.isInline);
      const select = url.searchParams.get("$select");
      const value = list.map((a) => ({
        "@odata.type": "#microsoft.graph.fileAttachment",
        ...(select ? Object.fromEntries(Object.entries(a).filter(([k]) => select.split(",").includes(k))) : a),
      }));
      const size = state.config.attachmentPage;
      if (!size) return reply(200, { value });
      const skip = Number(url.searchParams.get("$skip") ?? 0);
      const next = new URL(url);
      next.searchParams.set("$skip", String(skip + size));
      return reply(200, { value: value.slice(skip, skip + size), ...(skip + size < value.length ? { "@odata.nextLink": `${origin}/v1.0${p}${next.search}` } : {}) });
    }

    // The whole mailbox: $search (KQL) or a conversation ($filter=conversationId eq '...').
    if (p === "/me/messages" && method === "GET") {
      const search = url.searchParams.get("$search");
      const filter = url.searchParams.get("$filter") ?? "";
      const byMessageId = filter.match(/^internetMessageId eq '((?:[^']|'')*)'$/)?.[1];
      if (byMessageId) return reply(200, { value: [...state.messages.values()].filter((x) => x.internetMessageId === byMessageId).map((x) => ({ id: x.id, isDraft: false })) });
      const conversation = filter.match(/^conversationId eq '((?:[^']|'')*)'$/)?.[1]?.replace(/''/g, "'");
      if (!search && conversation === undefined) return graphError(reply, 400, "BadRequest", "Only $search or a conversationId $filter is supported here");
      const matches = search ? kqlMatcher(search) : (msg: GraphMessage) => msg.conversationId === conversation;
      const top = Number(url.searchParams.get("$top") ?? 10);
      const skip = Number(url.searchParams.get("$skip") ?? 0);
      const found = [...state.messages.values()].filter(matches).sort((a, b) => b.receivedDateTime.localeCompare(a.receivedDateTime));
      const next = new URL(url);
      next.searchParams.set("$skip", String(skip + top));
      return reply(200, { value: found.slice(skip, skip + top).map(metadata), ...(skip + top < found.length ? { "@odata.nextLink": `${origin}/v1.0${p}${next.search}` } : {}) });
    }

    const m = p.match(/^\/me\/messages\/([^/]+)$/);
    if (m) {
      const msg = state.messages.get(decodeURIComponent(m[1]));
      if (!msg) return graphError(reply, 404, "ErrorItemNotFound", "The specified object was not found in the store.");
      if (method === "PATCH") {
        const b = await readBody(req);
        const fields: Json = {};
        if ("isRead" in b) fields.isRead = msg.isRead = Boolean(b.isRead);
        if (b.flag?.flagStatus) fields.flag = msg.flag = { flagStatus: b.flag.flagStatus };
        change(msg.id, "partial", fields);
        state.sent.push({ kind: "patch", messageId: msg.id, fields });
        return reply(200, metadata(msg));
      }
      if ((url.searchParams.get("$expand") ?? "").includes("eventMessage/event")) {
        if (state.config.failInvite) return graphError(reply, 500, "InternalServerError", "Invite lookup failed (test)");
        const event = msg.eventId ? state.events.get(msg.eventId) : undefined;
        return reply(200, {
          id: msg.id,
          meetingMessageType: msg.meetingMessageType ?? null,
          meetingRequestType: msg.meetingRequestType ?? null,
          previousStartDateTime: msg.previousStartDateTime ?? null,
          previousEndDateTime: msg.previousEndDateTime ?? null,
          previousLocation: msg.previousLocation ?? null,
          ...(event ? { event: fullForm(event) } : {}),
        });
      }
      if (method === "DELETE") {
        state.messages.delete(msg.id);
        change(msg.id, "remove");
        state.sent.push({ kind: "delete-message", messageId: msg.id });
        return reply(204, "");
      }
      if (url.searchParams.get("$select")?.startsWith("isDraft")) return reply(200, { id: msg.id, isDraft: false, sentDateTime: msg.receivedDateTime });
      if (url.searchParams.get("$select") === "parentFolderId") return reply(200, { id: msg.id, parentFolderId: msg.parentFolderId });
      if (url.searchParams.get("$select") === "webLink") {
        // Outlook's site can't always open a message by its immutable id, so a link made of one is of no use.
        const id = /immutableid/i.test(String(req.headers.prefer ?? "")) ? `immutable/${msg.id}` : `web/${msg.id}`;
        return reply(200, { id: msg.id, webLink: `https://outlook.office365.com/owa/?ItemID=${encodeURIComponent(id)}&exvsurl=1&viewmodel=ReadMessageItem` });
      }
      if (state.config.failBody) return graphError(reply, 500, "InternalServerError", "Body fetch failed (test)");
      const fields = (url.searchParams.get("$select") ?? "body").split(",");
      return reply(200, { id: msg.id, ...(fields.includes("body") ? { body: msg.body } : {}), ...(fields.includes("internetMessageHeaders") ? { internetMessageHeaders: msg.internetMessageHeaders ?? [] } : {}) });
    }
    graphError(reply, 404, "NotFound", `No fake route for ${method} ${p}`);
  }

  /**
   * A small KQL subset, as PeetMail sends it: terms joined by AND, NOT before a term,
   * from: recipients: subject: hasAttachments:true received>=/<=date, words and "phrases" (anywhere in the
   * subject, sender, preview or body).
   */
  function kqlMatcher(param: string): (m: GraphMessage) => boolean {
    const kql = param.replace(/^"|"$/g, "").replace(/\\"/g, '"');
    const terms = [...kql.matchAll(/(NOT\s+)?(?:(\w+):)?("[^"]*"|\S+)/g)]
      .filter((t) => t[0] !== "AND")
      .map((t) => ({ not: !!t[1], key: t[2]?.toLowerCase(), value: t[3].replace(/^"|"$/g, "").toLowerCase() }));
    const people = (list: GraphMessage["toRecipients"]) => list.map((r) => `${r.emailAddress.name} ${r.emailAddress.address}`).join(" ");
    return (m) =>
      terms.every((t) => {
        // Whole days, in UTC.
        const date = t.value.match(/^received(>=|<=)(\d{4}-\d\d-\d\d)$/);
        if (date) return date[1] === ">=" ? m.receivedDateTime.slice(0, 10) >= date[2] : m.receivedDateTime.slice(0, 10) <= date[2];
        const from = `${m.from.emailAddress.name} ${m.from.emailAddress.address}`;
        const hit =
          t.key === "from" ? from.toLowerCase().includes(t.value)
          : t.key === "recipients" ? people([...m.toRecipients, ...m.ccRecipients]).toLowerCase().includes(t.value)
          : t.key === "subject" ? m.subject.toLowerCase().includes(t.value)
          : t.key === "hasattachments" ? m.hasAttachments === (t.value === "true")
          : [m.subject, from, m.bodyPreview, m.body.content].join(" ").toLowerCase().includes(t.value);
        return hit !== t.not;
      });
  }

  /** Every folder, with its place in the tree and counts. */
  function allFolders(): (FakeFolder & Json)[] {
    const own = Object.entries(FOLDER_IDS).map(([name, id]) => ({ id: id as string, displayName: FOLDER_NAMES[name as FolderName] as string, isHidden: false, parentFolderId: ROOT_FOLDER }));
    const system = Object.values(SYSTEM_FOLDERS).map((f) => ({ ...f, isHidden: false, parentFolderId: ROOT_FOLDER }));
    const all: FakeFolder[] = [...own, ...system, ...state.extraFolders.values()];
    return all.map(({ isSearch, ...f }) => {
      const mail = [...state.messages.values()].filter((m) => m.parentFolderId === f.id);
      return {
        ...(isSearch ? { "@odata.type": "#microsoft.graph.mailSearchFolder" } : {}),
        ...f,
        childFolderCount: all.filter((c) => c.parentFolderId === f.id).length,
        totalItemCount: mail.length,
        unreadItemCount: mail.filter((m) => !m.isRead).length,
      };
    });
  }

  /** GET /me/mailFolders, /{id or name} and /{id}/childFolders; null for anything else. */
  function folderGet(url: URL): { status: number; body: Json } | null {
    const m = url.pathname.match(/^\/me\/mailFolders(?:\/([^/]+))?(\/childFolders)?$/);
    if (!m) return null;
    const name = m[1] ? decodeURIComponent(m[1]) : null;
    const id = name === null ? ROOT_FOLDER : (folderId(name) ?? SYSTEM_FOLDERS[name]?.id);
    const missing = { status: 404, body: { error: { code: "ErrorFolderNotFound", message: "Folder not found" } } };
    if (!id) return missing;
    if (name !== null && !m[2]) return { status: 200, body: allFolders().find((f) => f.id === id)! };
    // Hidden folders only show with includeHiddenFolders=true, like Graph.
    const hidden = url.searchParams.get("includeHiddenFolders") === "true";
    const inside = allFolders().filter((f) => f.parentFolderId === id && (hidden || !f.isHidden));
    const top = Number(url.searchParams.get("$top") ?? 10);
    const skip = Number(url.searchParams.get("$skip") ?? 0);
    const body: Json = { value: inside.slice(skip, skip + top) };
    if (inside.length > skip + top) {
      const next = new URL(`${origin}/v1.0${url.pathname}${url.search}`);
      next.searchParams.set("$skip", String(skip + top));
      body["@odata.nextLink"] = next.toString();
    }
    return { status: 200, body };
  }

  /** GET /me/messages/{id}?$select=id,parentFolderId in a batch. */
  function whereabouts(url: string): { status: number; body: Json } | null {
    const msg = state.messages.get(decodeURIComponent(url.match(/^\/me\/messages\/([^/?]+)/)?.[1] ?? ""));
    return msg ? { status: 200, body: { id: msg.id, parentFolderId: msg.parentFolderId } } : null;
  }

  /** Accepts a well-known name or a folder id. */
  function folderId(nameOrId: string): string | undefined {
    if (nameOrId in FOLDER_IDS) return FOLDER_IDS[nameOrId as FolderName];
    if (state.extraFolders.has(nameOrId)) return nameOrId;
    return Object.values(FOLDER_IDS).find((v) => v === nameOrId);
  }

  let draftCount = 0;
  let folderCount = 0;
  let uploadCount = 0;
  let attachmentCount = 0;
  let stampSeq = 0;
  /** A lastModifiedDateTime that always moves on, even within a millisecond. */
  const stamp = () => new Date(Date.now() + ++stampSeq).toISOString();
  const recipient = (a: string) => ({ emailAddress: { address: a } });

  /** /me/messages/{draft-id}/...: attachments, upload sessions, send, delete. */
  function editInOutlook(d: Draft) {
    if (state.config.editRefused === "text") Object.assign(d, { to: [recipient("someone.else@contoso.com")], html: "<p>Changed in Outlook</p>" });
    if (state.config.editRefused === "file") d.attachments.push({ ...d.attachments.pop()!, id: "replaced", contentBytes: "bmV3" });
    d.modified = stamp();
  }

  async function draftRequest(req: IncomingMessage, method: string, id: string, rest: string, reply: Reply) {
    const d = state.drafts.get(id);
    if (!d) return graphError(reply, 404, "ErrorItemNotFound", "The specified object was not found in the store.");
    const view = () => ({
      id, isDraft: true, subject: d.subject, toRecipients: d.to, ccRecipients: d.cc, bccRecipients: d.bcc,
      internetMessageId: `<${id}@fake>`, body: { contentType: "html", content: d.html }, lastModifiedDateTime: d.modified ?? "", conversationId: d.conversationId,
    });
    if (d.going && method !== "GET") {
      state.drafts.delete(id);
      sendCopy({ ...d, id });
      return graphError(reply, 404, "ErrorItemNotFound", "The specified object was not found in the store.");
    }
    if (rest === "" && method === "GET") return reply(200, view());
    if (rest === "" && method === "PATCH") {
      const b = await readBody(req);
      if ("subject" in b) d.subject = b.subject;
      if (b.body?.content !== undefined) d.html = b.body.content;
      if (b.from) d.from = b.from;
      if (b.toRecipients) d.to = b.toRecipients;
      if (b.ccRecipients) d.cc = b.ccRecipients;
      if (b.bccRecipients) d.bcc = b.bccRecipients;
      d.modified = stamp();
      state.sent.push({ kind: "draft-update", id });
      return reply(200, view());
    }
    if (rest === "" && method === "DELETE") {
      state.drafts.delete(id);
      state.sent.push({ kind: "delete-draft", id });
      return reply(204, "");
    }
    if (rest === "attachments" && method === "GET") {
      // Graph pages long lists. Here one a page.
      const at = Number(new URL(req.url!, origin).searchParams.get("$skip") ?? 0);
      const next = at + 1 < d.attachments.length ? { "@odata.nextLink": `${origin}/v1.0/me/messages/${id}/attachments?$skip=${at + 1}` } : {};
      return reply(200, { ...next, value: d.attachments.slice(at, at + 1).map(({ contentBytes, contentId, ...a }) => ({ "@odata.type": "#microsoft.graph.fileAttachment", ...a })) });
    }
    if (rest === "attachments" && method === "POST") {
      const b = await readBody(req);
      if (state.config.failAttachments) return graphError(reply, state.config.failAttachments, "ErrorInvalidRequest", "Attachment refused (test)");
      const bytes = Buffer.from(b.contentBytes ?? "", "base64");
      // Graph refuses inline file attachments of 3 MB or more.
      if (bytes.length >= 3 * 1024 * 1024) return graphError(reply, 413, "ErrorRequestEntityTooLarge", "Use an upload session for files of 3 MB or more");
      const a: FakeAttachment = { id: `${id}-added-${++attachmentCount}`, name: b.name, contentType: b.contentType ?? "", size: bytes.length, isInline: b.isInline ?? false, contentId: b.contentId, contentBytes: bytes.toString("base64") };
      if (state.config.sentMeanwhile > 0) {
        state.config.sentMeanwhile--;
        state.drafts.delete(id);
        sendCopy({ ...d, id });
        req.socket.destroy();
        return;
      }
      if (state.config.offlineAtAttachment > 0) {
        state.config.offlineAtAttachment--;
        state.config.offline = true;
        req.socket.destroy();
        return;
      }
      d.attachments.push(a);
      d.modified = stamp();
      if (state.config.loseAttachmentAnswer > 0) {
        state.config.loseAttachmentAnswer--;
        req.socket.destroy();
        return;
      }
      if (state.config.busyAttachment > 0) {
        state.config.busyAttachment--;
        return graphError(reply, 503, "ServiceUnavailable", "Busy (test)", { "Retry-After": "0" });
      }
      if (state.config.slowAttachment) await new Promise((r) => setTimeout(r, state.config.slowAttachment));
      return reply(201, a);
    }
    const bytes = rest.match(/^attachments\/([^/]+)\/\$value$/);
    if (bytes && method === "GET") {
      const a = d.attachments.find((x) => x.id === decodeURIComponent(bytes[1]));
      if (!a) return graphError(reply, 404, "ErrorItemNotFound", "Attachment not found");
      return reply.bytes(200, Buffer.from(a.contentBytes, "base64"), a.contentType);
    }
    const one = rest.match(/^attachments\/([^/]+)$/);
    if (one && method === "GET") {
      const a = d.attachments.find((x) => x.id === decodeURIComponent(one[1]));
      return a ? reply(200, { "@odata.type": "#microsoft.graph.fileAttachment", ...a }) : graphError(reply, 404, "ErrorItemNotFound", "Attachment not found");
    }
    if (one && method === "DELETE") {
      d.attachments = d.attachments.filter((a) => a.id !== decodeURIComponent(one[1]));
      d.modified = stamp();
      return reply(204, "");
    }
    if (rest === "attachments/createUploadSession" && method === "POST") {
      const item = (await readBody(req)).AttachmentItem ?? {};
      const sid = `up-${++uploadCount}`;
      state.uploads.set(sid, { draftId: id, name: item.name, contentType: item.contentType ?? "", isInline: item.isInline ?? false, contentId: item.contentId, size: Number(item.size), chunks: [], received: 0, ranges: [] });
      return reply(201, { uploadUrl: `${origin}/upload/${sid}?authtoken=secret`, expirationDateTime: new Date(Date.now() + 3600_000).toISOString(), nextExpectedRanges: ["0-"] });
    }
    if (rest === "send" && method === "POST") {
      if (state.config.throttleSend > 0) {
        state.config.throttleSend--;
        editInOutlook(d);
        return graphError(reply, 429, "TooManyRequests", "Too many requests (test)");
      }
      if (state.config.slowSend > 0) {
        state.config.slowSend--;
        d.going = true;
        return graphError(reply, 500, "ErrorInternalServerError", "Send failed (test)");
      }
      if (state.config.refuseSend > 0) {
        state.config.refuseSend--;
        editInOutlook(d);
        return graphError(reply, 503, "ServiceUnavailable", "Busy (test)");
      }
      state.drafts.delete(id);
      if (state.config.loseSend > 0) {
        state.config.loseSend--;
        req.socket.destroy();
        return;
      }
      sendCopy({ ...d, id });
      if (state.config.busySend > 0) return graphError(reply, 503, "ServiceUnavailable", "Busy (test)");
      if (state.config.dropSendResponse > 0) {
        state.config.dropSendResponse--;
        req.socket.destroy();
        return;
      }
      return reply(202, "");
    }
    return graphError(reply, 404, "NotFound", `No fake route for ${method} draft ${rest}`);
  }

  // ---------- shared mailboxes ----------

  /** What a shared mailbox answers to a request for what's at `path` in it. */
  async function toShared(address: string, path: string, granted: string[], init: { method: string; headers?: Record<string, string>; body?: string }) {
    const refuse = (status: number, code: string, message: string) => ({ status, contentType: "application/json", bytes: Buffer.from(JSON.stringify({ error: { code, message } })), text() { return this.bytes.toString(); } });
    const box = sharedMailboxes.get(address);
    const bare = path.split("?")[0];
    if (!bare) {
      // Someone's name is the directory's to tell.
      if (!granted.includes("user.readbasic.all")) return refuse(403, "Authorization_RequestDenied", "Insufficient privileges to complete the operation.");
      return box ? { ...refuse(200, "", ""), bytes: Buffer.from(JSON.stringify({ displayName: box.fake.account.displayName })) } : refuse(404, "Request_ResourceNotFound", "Resource does not exist.");
    }
    const sending = /\/(send|sendMail)$/.test(bare);
    if (!granted.includes(sending ? "mail.send.shared" : "mail.readwrite.shared")) return refuse(403, "ErrorAccessDenied", "Access is denied. Check credentials and try again.");
    if (!box) return refuse(404, "ErrorInvalidUser", `The requested user '${address}' is invalid.`);
    // Someone else's calendar, contacts and settings need permissions the app doesn't ask for.
    const inboxOnly = box.access === "inbox" && !/^\/mailFolders\/(inbox|AAMkAGI2-inbox)(\/|$)/i.test(decodeURIComponent(bare));
    if (box.access === "none" || inboxOnly || !/^\/(mailFolders|messages|sendMail)(\/|$)/.test(bare)) return refuse(403, "ErrorAccessDenied", "Access is denied. Check credentials and try again.");
    if (sending && !box.sendAs) return refuse(403, "ErrorSendAsDenied", "The user account which was used to submit this request does not have the right to send mail on behalf of the specified sending account. Cannot submit message.");
    const token = "shared-mailbox";
    box.fake.state.accessTokens.set(token, Date.now() + 3600_000);
    const r = await fetch(`${box.fake.graphUrl}/me${path}`, { ...init, headers: { ...init.headers, authorization: `Bearer ${token}` } });
    const contentType = r.headers.get("content-type") ?? "application/json";
    let bytes = Buffer.from(await r.arrayBuffer());
    // Its links lead back here.
    if (contentType.includes("json")) bytes = Buffer.from(bytes.toString().replaceAll(`${box.fake.graphUrl}/me/`, `${origin}/v1.0/users/${address}/`));
    return { status: r.status, contentType, bytes, text() { return this.bytes.toString(); } };
  }

  async function sharedRequest(req: IncomingMessage, url: URL, reply: Reply, address: string, path: string, granted: string[]) {
    const chunks: Buffer[] = [];
    for await (const c of req) chunks.push(c);
    const headers: Record<string, string> = {};
    for (const k of ["prefer", "content-type"]) if (typeof req.headers[k] === "string") headers[k] = req.headers[k];
    const r = await toShared(address, path + url.search, granted, { method: req.method ?? "GET", headers, body: chunks.length ? Buffer.concat(chunks).toString() : undefined });
    reply.bytes(r.status, r.bytes, r.contentType);
  }

  /** Gives the account a shared mailbox to open. */
  async function addSharedMailbox(who: { displayName: string; mail: string }, messages: GraphMessage[], { access = "full", sendAs = true }: Partial<Omit<SharedMailbox, "fake">> = {}): Promise<SharedMailbox> {
    const box = { fake: await startFakeGraph({ account: who, mailbox: messages, calendar: [] }), access, sendAs };
    sharedMailboxes.set(who.mail.toLowerCase(), box);
    return box;
  }

  /** PUT to an upload session URL. It's pre-authorized: a bearer token gets 401, like Graph. */
  async function uploadChunk(req: IncomingMessage, url: URL, reply: Reply) {
    const sid = url.pathname.split("/")[2];
    const u = state.uploads.get(sid);
    if (req.method !== "PUT" || !u || url.searchParams.get("authtoken") !== "secret") return reply(404, { error: { code: "itemNotFound", message: "No upload session" } });
    if (req.headers.authorization) return reply(401, { error: { code: "InvalidAuthenticationToken", message: "Don't send a token to the upload URL" } });
    const range = String(req.headers["content-range"] ?? "").match(/^bytes (\d+)-(\d+)\/(\d+)$/);
    const chunks: Buffer[] = [];
    for await (const c of req) chunks.push(c);
    const body = Buffer.concat(chunks);
    if (!range || Number(range[1]) !== u.received || Number(range[3]) !== u.size || Number(range[2]) - Number(range[1]) + 1 !== body.length) {
      return reply(416, { error: { code: "InvalidRange", message: `Expected bytes ${u.received}- of ${u.size}` } });
    }
    if (u.received > 0 && body.length % (320 * 1024) !== 0 && u.received + body.length < u.size) {
      return reply(400, { error: { code: "InvalidChunk", message: "Chunks must be multiples of 320 KiB" } });
    }
    u.chunks.push(body);
    u.received += body.length;
    u.ranges.push(range[0]);
    if (u.received < u.size) return reply(200, { nextExpectedRanges: [`${u.received}-`] });
    const d = state.drafts.get(u.draftId)!;
    const data = Buffer.concat(u.chunks);
    d.attachments.push({ id: `${u.draftId}-added-${++attachmentCount}`, name: u.name, contentType: u.contentType, size: data.length, isInline: u.isInline, contentId: u.contentId, contentBytes: data.toString("base64") });
    state.uploads.delete(sid);
    state.sent.push({ kind: "upload", draftId: u.draftId, name: u.name, chunks: u.ranges.length });
    return reply(201, {});
  }

  let sentCount = 0;
  let createdCount = 0;
  /** Puts a copy of something you sent into Sent Items and logs it for assertions. */
  function sendCopy(s: { id?: string; kind: string; from?: Json; messageId?: string; conversationId?: string; subject: string; html: string; to: Json[]; cc: Json[]; bcc?: Json[]; attachments?: FakeAttachment[] }) {
    const id = s.id ?? `msg-sent-new-${++sentCount}`;
    const msg = makeMessage({
      id,
      conversationId: s.conversationId,
      sender: s.from ? [s.from.emailAddress.name ?? s.from.emailAddress.address, s.from.emailAddress.address] : ME,
      to: s.to.map((r) => [r.emailAddress?.name ?? r.emailAddress?.address, r.emailAddress?.address] as Sender),
      folder: "sentitems",
      subject: s.subject,
      receivedAt: Date.now(),
      isRead: true,
      snippet: s.html.replace(/<[^>]+>/g, " ").replace(/\s+/g, " ").trim(),
    });
    msg.internetMessageId = `<${id}@fake>`;
    msg.ccRecipients = s.cc as GraphMessage["ccRecipients"];
    msg.body = { contentType: "html", content: s.html };
    const attachments = s.attachments ?? [];
    if (attachments.length) {
      msg.attachments = attachments;
      msg.hasAttachments = attachments.some((a) => !a.isInline);
    }
    state.messages.set(id, msg);
    change(id, "upsert");
    state.sent.push({
      kind: s.kind, from: s.from?.emailAddress?.address, messageId: s.messageId, id, subject: s.subject, html: s.html, to: s.to, cc: s.cc, bcc: s.bcc ?? [],
      attachments: attachments.map((a) => ({ name: a.name, contentType: a.contentType, size: a.size, isInline: a.isInline, contentId: a.contentId, content: a.contentBytes })),
    });
  }

  const metadata = (m: GraphMessage): Json => {
    const { body, attachments, eventId, meetingMessageType, meetingRequestType, previousStartDateTime, previousEndDateTime, previousLocation, ...rest } = m;
    return rest;
  };

  /** A message as message delta returns it, honouring the derived-type select and config. */
  function deltaMessage(m: GraphMessage, withMeeting: boolean): Json {
    const out = metadata(m);
    if (withMeeting && m.meetingMessageType) out.meetingMessageType = m.meetingMessageType;
    if (state.config.omitODataType) delete out["@odata.type"];
    return out;
  }

  // ---------- calendar ----------

  /** UTC instant of an event boundary (all-day boundaries are local midnights). */
  const eventInstant = (b: GraphEvent["start"], allDay: boolean) =>
    allDay ? new Date(b.dateTime.slice(0, 19)).toISOString() : `${b.dateTime.slice(0, 19)}Z`;

  function calendarDelta(req: IncomingMessage, url: URL, reply: Reply) {
    const q = url.searchParams;
    const pageSize = Number(String(req.headers.prefer ?? "").match(/odata\.maxpagesize=(\d+)/)?.[1] ?? 10);
    const base = `${origin}/v1.0/me/calendarView/delta`;
    if (q.has("$skiptoken")) {
      const [sid, offset] = (q.get("$skiptoken") ?? "").split(":");
      const s = state.sessions.get(sid);
      if (!s) return graphError(reply, 410, "SyncStateNotFound", "Skip token expired");
      return page(s, sid, Number(offset));
    }
    let items: Json[];
    const windowed = q.get("window") ?? `${q.get("startDateTime")}_${q.get("endDateTime")}`;
    if (q.has("$deltatoken")) {
      if (state.config.expireCalendarDelta) {
        state.config.expireCalendarDelta = false;
        return graphError(reply, 410, "SyncStateNotFound", "The sync state generation is not found.");
      }
      const since = Number(q.get("$deltatoken"));
      const latest = new Map<string, boolean>();
      for (const c of state.eventChanges) if (c.seq > since) latest.set(c.id, c.removed);
      // Only about the window asked for at the start: an event outside it is as good as gone.
      const [from, to] = (q.get("window") ?? "_").split("_");
      const outside = (e: GraphEvent) => e.type !== "seriesMaster" && !(eventInstant(e.start, e.isAllDay) < to && eventInstant(e.end, e.isAllDay) > from);
      items = [...latest].map(([id, removed]) => (removed || !state.events.has(id) || outside(state.events.get(id)!) ? { id, "@removed": { reason: "deleted" } } : deltaForm(state.events.get(id)!)));
    } else {
      const from = q.get("startDateTime") ?? "";
      const to = q.get("endDateTime") ?? "";
      if (!from || !to) return graphError(reply, 400, "ErrorInvalidParameter", "startDateTime and endDateTime are required");
      items = [...state.events.values()]
        .filter((e) =>
          e.type === "seriesMaster"
            ? !e.hiddenFromDelta
            : eventInstant(e.start, e.isAllDay) < to && eventInstant(e.end, e.isAllDay) > from,
        )
        .map(deltaForm);
    }
    const sid = b64url(randomBytes(6));
    const s: Session = { items, pageSize, deltaLink: `${base}?$deltatoken=${state.eventSeq}&window=${windowed}` };
    state.sessions.set(sid, s);
    return page(s, sid, 0);

    function page(s: Session, sid: string, offset: number) {
      const body: Json = { value: s.items.slice(offset, offset + s.pageSize) };
      if (offset + s.pageSize < s.items.length) body["@odata.nextLink"] = `${base}?$skiptoken=${sid}:${offset + s.pageSize}`;
      else {
        body["@odata.deltaLink"] = s.deltaLink;
        state.sessions.delete(sid);
      }
      reply(200, body);
    }
  }

  /** isOnlineMeeting: Graph creates the meeting and its join link (once; it can't be removed). */
  function addOnlineMeeting(e: GraphEvent, b: Json) {
    if (!b.isOnlineMeeting || (e as Json).onlineMeeting) return;
    Object.assign(e, {
      isOnlineMeeting: true,
      onlineMeetingProvider: b.onlineMeetingProvider ?? "teamsForBusiness",
      onlineMeeting: { joinUrl: `https://teams.microsoft.com/l/meetup-join/${e.id}` },
    });
  }

  /** How calendarView delta presents an event: occurrences bare, everything else in full. */
  function deltaForm(e: GraphEvent): Json {
    if (e.bare) return { id: e.id, type: e.type, ...(e.seriesMasterId ? { seriesMasterId: e.seriesMasterId } : {}), start: e.start, end: e.end };
    return fullForm(e);
  }

  function fullForm({ bare, hiddenFromDelta, ...rest }: GraphEvent): Json {
    return rest;
  }

  function eventChange(id: string, removed = false) {
    state.eventChanges.push({ seq: ++state.eventSeq, id, removed });
  }

  function delta(req: IncomingMessage, url: URL, reply: Reply, folder: string) {
    const q = url.searchParams;
    const select = q.get("$select") ?? "";
    // The select (and so this flag) is baked into next/delta links, like Graph does.
    const withMeeting = select.includes("eventMessage/meetingMessageType") || q.get("meeting") === "1";
    const m = withMeeting ? "&meeting=1" : "";
    if (select.includes("eventMessage/meetingMessageType") && state.config.rejectMeetingSelect) {
      return graphError(reply, 400, "BadRequest", "Derived type properties are not supported in $select on delta.");
    }
    const pageSize = Number(String(req.headers.prefer ?? "").match(/odata\.maxpagesize=(\d+)/)?.[1] ?? 10);
    const base = `${origin}/v1.0/me/mailFolders/${folder}/messages/delta`;
    if (state.config.failDelta === folder) return graphError(reply, 400, "ErrorInternalServerError", "Delta failed (test)");

    // Continuing a paging session.
    if (q.has("$skiptoken")) {
      const [sid, offset] = (q.get("$skiptoken") ?? "").split(":");
      const s = state.sessions.get(sid);
      if (!s) return graphError(reply, 410, "SyncStateNotFound", "Skip token expired");
      return page(s, sid, Number(offset));
    }

    let items: Json[];
    let cutoff = "";
    if (q.has("$deltatoken")) {
      if (state.config.expireDelta && folder === FOLDER_IDS.inbox) {
        state.config.expireDelta = false;
        return graphError(reply, 410, "SyncStateNotFound", "The sync state generation is not found.");
      }
      const [since, c] = (q.get("$deltatoken") ?? "").split(".");
      cutoff = c ?? "";
      items = changesSince(folder, Number(since), cutoff, withMeeting);
    } else {
      const filter = q.get("$filter");
      if (filter) {
        if (state.config.rejectDeltaFilter) return graphError(reply, 400, "BadRequest", "The query filter is not supported on delta.");
        cutoff = filter.match(/receivedDateTime ge (\S+)/)?.[1] ?? "";
      }
      items = [...state.messages.values()]
        .filter((m) => m.parentFolderId === folder && !state.config.unlisted.includes(m.id) && (!cutoff || m.receivedDateTime >= cutoff))
        .sort((a, b) => b.receivedDateTime.localeCompare(a.receivedDateTime))
        .slice(0, cutoff && state.config.deltaCap ? state.config.deltaCap : undefined)
        .map((m) => deltaMessage(m, withMeeting));
    }

    const sid = b64url(randomBytes(6));
    const s: Session = { items, pageSize, deltaLink: `${base}?$deltatoken=${state.seq}.${cutoff}${m}` };
    state.sessions.set(sid, s);
    return page(s, sid, 0);

    function page(s: Session, sid: string, offset: number) {
      const slice = s.items.slice(offset, offset + s.pageSize);
      const body: Json = { "@odata.context": `${origin}/v1.0/$metadata#Collection(message)`, value: slice };
      if (offset + s.pageSize < s.items.length) {
        body["@odata.nextLink"] = `${base}?$skiptoken=${sid}:${offset + s.pageSize}${m}`;
      } else {
        body["@odata.deltaLink"] = s.deltaLink;
        state.sessions.delete(sid);
      }
      reply(200, body);
    }
  }

  /** Delta items for one folder: changed messages still in it, and @removed for ones that left. */
  function changesSince(folder: string, since: number, cutoff: string, withMeeting: boolean): Json[] {
    const latest = new Map<string, { kind: ChangeKind; fields: Json }>();
    for (const c of state.changes) {
      if (c.seq <= since || !c.folders.includes(folder)) continue;
      const prev = latest.get(c.id);
      // A partial after an upsert still needs the full object.
      const kind = c.kind === "partial" && prev && prev.kind !== "partial" ? prev.kind : c.kind;
      latest.set(c.id, { kind, fields: { ...(prev?.fields ?? {}), ...(c.fields ?? {}) } });
    }
    const out: Json[] = [];
    for (const [id, c] of latest) {
      const msg = state.messages.get(id);
      if (c.kind === "remove" || !msg || msg.parentFolderId !== folder) out.push({ id, "@removed": { reason: "deleted" } });
      else if (c.kind === "partial") out.push({ id, ...c.fields });
      else if (!cutoff || msg.receivedDateTime >= cutoff) out.push(deltaMessage(msg, withMeeting));
    }
    return out;
  }

  /** Records a change. `folders` are the folders whose delta should see it (default: the message's current one). */
  function change(id: string, kind: ChangeKind, fields?: Json, folders?: string[]) {
    const current = state.messages.get(id)?.parentFolderId;
    state.changes.push({ seq: ++state.seq, id, kind, fields, folders: folders ?? (current ? [current] : [...Object.values(FOLDER_IDS), ...state.extraFolders.keys()]) });
  }

  // ---------- control API ----------

  let delivered = 0;

  async function control(req: IncomingMessage, res: ServerResponse, url: URL) {
    const body = req.method === "POST" ? await readBody(req) : {};
    const ok = (data: unknown = { ok: true }) => send(res, 200, data);
    switch (`${req.method} ${url.pathname}`) {
      case "GET /_test":
        return ok({
          routes: [
            "POST /_test/reset {count?, seed?}",
            "POST /_test/deliver {count?, subject?, receivedAt?: ISO, from?: [name, address], to?: [[name, address]], cc?, conversationId?, body?: html, folder?, inference?, attachments?: [{name, contentType?, text}], headers?: {name: value}}",
            "POST /_test/update {id, fields: {isRead?, flag?, subject?...}}",
            "POST /_test/remove {id}   POST /_test/move {id, folder}",
            "POST /_test/folder {id?, name?, parent?: id or well-known name, hidden?, search?, gone?}",
            "POST /_test/draft {subject?, html?, to?: [address], bcc?, attachments?: [{name, text, inline?} or {name, contentId} or {name, text, type: itemAttachment}]}   POST /_test/draft-update {id, subject?, html?, detach?: name, attach?: {name, text}}   POST /_test/draft-remove {id}",
            "POST /_test/throttle {count?=1, status?=429, retryAfter?=1}",
            "POST /_test/move {id, folder: inbox|archive|deleteditems|junkemail|sentitems}",
            "POST /_test/config {rejectDeltaFilter?, expireDelta?, unlisted?: [message id], deltaCap?: count, failDelta?: folder id, throttleBatched?: count, tokenTtl?, latencyMs?, failBody?, failInvite?, failWrites?: status, dropWrites?: count, dropSendResponse?: count, busySend?: count, refuseSend?: count, editRefused?, slowSend?: count, throttleSend?: count, sentMeanwhile?: count, failDraftLookup?: count, loseSend?: count, offlineAtAttachment?: count, loseAttachmentAnswer?: count, busyAttachment?: count, slowAttachment?: ms, attachmentPage?: count, failDownload?: name, offline?, tidyWhileListing?: count}",
            "GET  /_test/sent   (writes the app made: send, reply, move, patch, rsvp, event)",
            "POST /_test/event {id, subject?, start?, end? (ISO), allDay?, location?, response?, attendees?: [[name, address]], reminder? (minutes), join?}   POST /_test/event-remove {id}   GET /_test/event?id=",
            "GET  /_test/message?id=...",
            "POST /_test/chat {chatId?, text: html, from?: name}   (someone writes in a Teams chat; see fake-chat.ts)",
            "POST /_test/expire-tokens",
            "GET  /_test/state",
            "GET  /_test/requests   DELETE /_test/requests",
          ],
          clientId: CLIENT_ID,
        });
      case "POST /_test/reset":
        reset(body);
        chats.reset();
        state.requests = [];
        return ok();
      case "POST /_test/deliver": {
        const ids = [];
        for (let i = 0; i < (body.count ?? 1); i++) {
          const id = `msg-new-${++delivered}`;
          const msg = makeMessage({
            id,
            conversationId: body.conversationId,
            sender: (body.from as Sender | undefined) ?? ["Sam Carter", "sam.carter@contoso.com"],
            subject: body.subject ?? `New message ${delivered}`,
            // An ISO date, for mail from before the cache window.
            receivedAt: body.receivedAt ? Date.parse(body.receivedAt) : Date.now(),
            snippet: body.preview ?? "Just landed in your inbox.",
            folder: body.folder in FOLDER_IDS ? body.folder : undefined,
            to: body.to as Sender[] | undefined,
          });
          // A folder made with /_test/folder: a rule filed the message as it arrived.
          if (body.folder && !(body.folder in FOLDER_IDS)) msg.parentFolderId = folderId(body.folder) ?? msg.parentFolderId;
          if (body.cc) msg.ccRecipients = (body.cc as Sender[]).map(([name, address]) => ({ emailAddress: { name, address } }));
          if (body.inference) msg.inferenceClassification = body.inference;
          // A meeting request for an existing event (see POST /_test/event).
          if (body.eventId) {
            msg["@odata.type"] = "#microsoft.graph.eventMessageRequest";
            msg.eventId = body.eventId;
            msg.meetingMessageType = "meetingRequest";
          }
          if (body.headers) msg.internetMessageHeaders = Object.entries(body.headers as Record<string, string>).map(([name, value]) => ({ name, value }));
          if (body.body) msg.body = { contentType: "html", content: body.body };
          if (body.attachments) {
            msg.attachments = (body.attachments as { name: string; contentType?: string; text: string }[]).map((a, n) => {
              const bytes = Buffer.from(a.text);
              return { id: `${id}-att-${n}`, name: a.name, contentType: a.contentType ?? "application/octet-stream", size: bytes.length, isInline: false, contentBytes: bytes.toString("base64") };
            });
            msg.hasAttachments = true;
          }
          state.messages.set(id, msg);
          change(id, "upsert");
          ids.push(id);
        }
        return ok({ ids });
      }
      case "POST /_test/update": {
        const msg = state.messages.get(body.id);
        if (!msg) return send(res, 404, { error: "no such message" });
        Object.assign(msg, body.fields);
        change(body.id, "partial", body.fields);
        return ok();
      }
      case "POST /_test/move": {
        const msg = state.messages.get(body.id);
        const dest = folderId(body.folder ?? "");
        if (!msg || !dest) return send(res, 404, { error: "no such message or folder" });
        const from = msg.parentFolderId;
        msg.parentFolderId = dest;
        change(msg.id, "upsert", undefined, [from, dest]);
        return ok();
      }
      case "POST /_test/folder": {
        // Create or change a folder: {id?, name, parent? (id or well-known name; deleteditems: deleted), hidden?, search?, gone? (deleted for good)}
        if (body.gone) {
          state.extraFolders.delete(body.id);
          return ok();
        }
        const id = body.id ?? `folder-${++folderCount}`;
        const was = state.extraFolders.get(id);
        state.extraFolders.set(id, {
          id,
          displayName: body.name ?? was?.displayName ?? "Folder",
          isHidden: body.hidden ?? was?.isHidden ?? false,
          parentFolderId: body.parent ? folderId(body.parent)! : (was?.parentFolderId ?? ROOT_FOLDER),
          isSearch: body.search ?? was?.isSearch,
        });
        return ok({ id });
      }
      case "POST /_test/event": {
        // Create or update an event: {id, subject, start, end (ISO), allDay?, location?, response?,
        // organizer? [name, address], reminder? (minutes before), join? (a Teams link), recurrence? (Graph shape; makes it a series master),
        // seriesMasterId? (makes it a bare occurrence of that master)}
        const existing = state.events.get(body.id);
        const e = makeEvent({
          id: body.id,
          subject: body.subject ?? existing?.subject ?? "New event",
          start: new Date(body.start ?? (existing ? eventInstant(existing.start, existing.isAllDay) : Date.now())),
          end: new Date(body.end ?? (existing ? eventInstant(existing.end, existing.isAllDay) : Date.now() + 3600_000)),
          allDay: body.allDay,
          location: body.location,
          response: body.response,
          reminder: body.reminder,
          join: body.join,
          attendees: (body.attendees as [string, string][] | undefined)?.map(([name, address]) => ({ name, address })),
          organizer: body.organizer ? { name: body.organizer[0], address: body.organizer[1] } : undefined,
          recurrence: body.recurrence,
          type: body.recurrence ? "seriesMaster" : undefined,
          // An occurrence: delta sends it bare, its details live on the master.
          seriesMasterId: body.seriesMasterId,
          bare: !!body.seriesMasterId,
        });
        state.events.set(e.id, e);
        eventChange(e.id);
        return ok(e);
      }
      case "POST /_test/event-remove":
        state.events.delete(body.id);
        eventChange(body.id, true);
        return ok();
      case "GET /_test/event": {
        const e = state.events.get(url.searchParams.get("id") ?? "");
        return e ? ok(fullForm(e)) : send(res, 404, { error: "no such event" });
      }
      case "POST /_test/chat":
        return ok(chats.receive(body.chatId ?? "19:sam@unq.gbl.spaces", body.text ?? "Hello", body.from ?? "Sam Carter"));
      case "GET /_test/sent":
        return ok(state.sent);
      case "GET /_test/message": {
        const msg = state.messages.get(url.searchParams.get("id") ?? "");
        return msg ? ok(metadata(msg)) : send(res, 404, { error: "no such message" });
      }
      case "POST /_test/draft": {
        // A draft written in Outlook.
        const id = `draft-${++draftCount}`;
        const attachments: FakeAttachment[] = ((body.attachments ?? []) as { name: string; text?: string; contentId?: string; inline?: boolean; type?: string }[]).map((a, n) => {
          // With a content id: a picture in the text.
          const bytes = a.contentId ? Buffer.from(PIXEL_PNG, "base64") : Buffer.from(a.text ?? "");
          return {
            id: `${id}-att-${n}`, name: a.name, contentType: a.contentId ? "image/png" : "text/plain", size: bytes.length,
            isInline: a.inline ?? !!a.contentId, contentId: a.contentId, contentBytes: bytes.toString("base64"),
            ...(a.type ? { "@odata.type": `#microsoft.graph.${a.type}` } : {}),
          };
        });
        state.drafts.set(id, {
          kind: "new", subject: body.subject ?? "", html: body.html ?? "", to: (body.to ?? []).map(recipient), cc: [], bcc: (body.bcc ?? []).map(recipient),
          attachments, modified: stamp(), conversationId: body.conversationId,
        });
        return ok({ id });
      }
      case "POST /_test/draft-update": {
        const d = state.drafts.get(body.id);
        if (!d) return send(res, 404, { error: "no such draft" });
        if (body.subject !== undefined) d.subject = body.subject;
        if (body.html !== undefined) d.html = body.html;
        if (body.detach) d.attachments = d.attachments.filter((a) => a.name !== body.detach);
        if (body.attach) {
          const bytes = Buffer.from(body.attach.text);
          d.attachments.push({ id: `${body.id}-later-${++attachmentCount}`, name: body.attach.name, contentType: "text/plain", size: bytes.length, isInline: false, contentBytes: bytes.toString("base64") });
        }
        d.modified = stamp();
        return ok();
      }
      case "POST /_test/draft-remove":
        state.drafts.delete(body.id);
        return ok();
      case "POST /_test/remove":
        state.messages.delete(body.id);
        change(body.id, "remove");
        return ok();
      case "POST /_test/throttle":
        for (let i = 0; i < (body.count ?? 1); i++) state.throttle.push({ status: body.status ?? 429, retryAfter: body.retryAfter ?? 1 });
        return ok();
      case "POST /_test/config":
        Object.assign(state.config, body);
        return ok(state.config);
      case "POST /_test/expire-tokens":
        for (const k of state.accessTokens.keys()) state.accessTokens.set(k, 0);
        return ok();
      case "GET /_test/state":
        return ok({ messages: state.messages.size, seq: state.seq, config: state.config, refreshTokens: state.refreshTokens.size });
      case "GET /_test/requests":
        return ok(state.requests);
      case "DELETE /_test/requests":
        state.requests = [];
        return ok();
    }
    send(res, 404, { error: `unknown control route ${req.method} ${url.pathname}` });
  }

  return {
    origin,
    graphUrl: `${origin}/v1.0`,
    authorityUrl: `${origin}/oauth`,
    clientId: CLIENT_ID,
    account,
    state,
    addSharedMailbox,
    /** Teams chats: `chats.receive(chatId, html, from)` is someone writing. */
    chats,
    /** Calls the control API, e.g. control("deliver", { subject: "Hi" }). */
    async control(route: string, body?: Json): Promise<any> {
      const isGet = body === undefined && /^(state|requests|sent|message\?.*|event\?.*)$/.test(route);
      const res = await fetch(`${origin}/_test/${route}`, {
        method: isGet ? "GET" : "POST",
        headers: { "Content-Type": "application/json" },
        body: isGet ? undefined : JSON.stringify(body ?? {}),
      });
      if (!res.ok) throw new Error(`control ${route} failed: ${res.status} ${await res.text()}`);
      return res.json();
    },
    /** Graph/OAuth requests received since `since` (index into the log). */
    requestsSince(since = 0): RequestRecord[] {
      return state.requests.slice(since);
    },
    async close() {
      for (const b of sharedMailboxes.values()) await b.fake.close();
      await new Promise<void>((r) => server.close(() => r()));
    },
  };
}

// Standalone mode.
if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const arg = (name: string, fallback: number | undefined) => {
    const i = process.argv.indexOf(name);
    return i > 0 ? Number(process.argv[i + 1]) : fallback;
  };
  const fake = await startFakeGraph({
    port: arg("--port", 4010),
    count: arg("--count", undefined),
    seed: arg("--seed", undefined),
    verbose: process.argv.includes("--verbose"),
  });
  console.log(`fake graph listening on ${fake.origin}`);
  console.log(`  PEETMAIL_GRAPH_URL=${fake.graphUrl}`);
  console.log(`  PEETMAIL_AUTHORITY_URL=${fake.authorityUrl}`);
  console.log(`  client id: ${fake.clientId}`);
}
