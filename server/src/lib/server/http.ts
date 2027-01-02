// Glue between SvelteKit routes and the service: one service per process, JSON bodies in,
// JSON (or 204) out, SyncErrors as `{error, message}` with their status.
import { json, type RequestEvent, type RequestHandler } from "@sveltejs/kit";
import { LIMITS, type ErrorBody } from "#lib/protocol.js";
import { loadConfig } from "./config.js";
import { openDb } from "./db.js";
import { badRequest, SyncError } from "./errors.js";
import { createVerifier } from "./oidc.js";
import { createService, type Auth, type Service } from "./service.js";

let instance: Service | undefined;

/** The process's service, created on first use from the environment. */
export function service(): Service {
  if (!instance) {
    const config = loadConfig();
    instance = createService(openDb(config.databasePath, config.migrationsDir), createVerifier(config), config);
  }
  return instance;
}

/** Forgets the service, so the next call reads the environment again (tests). */
export function resetService() {
  instance = undefined;
}

export function route(fn: (event: RequestEvent) => unknown): RequestHandler {
  return (event) => answer(event.request, () => fn(event));
}

/** What `fn` returns, or what it throws, as a response. */
export async function answer(request: Request, fn: () => unknown): Promise<Response> {
  try {
    const result = await fn();
    if (result instanceof Response) return result;
    return result === undefined ? new Response(null, { status: 204 }) : json(result);
  } catch (e) {
    if (e instanceof SyncError) return json({ error: e.code, message: e.message, ...e.more } satisfies ErrorBody, { status: e.status });
    console.error(`${request.method} ${new URL(request.url).pathname} failed:`, e);
    return json({ error: "server_error", message: "Something went wrong on the sync server." } satisfies ErrorBody, { status: 500 });
  }
}

/** SvelteKit takes requests up to BODY_SIZE_LIMIT, and says so only when they're read. */
function tooLarge(e: unknown): void {
  if (typeof e === "object" && e !== null && "status" in e && e.status === 413) {
    throw new SyncError(413, "too_large", "That's more than this sync server takes in one request. BODY_SIZE_LIMIT has to be 4M.");
  }
}

export async function body({ request }: { request: Request }): Promise<unknown> {
  try {
    return await request.json();
  } catch (e) {
    tooLarge(e);
    throw badRequest("The request body must be JSON.");
  }
}

/** A piece of a file, as it is. */
export async function bytes({ request }: { request: Request }): Promise<Buffer> {
  const data = Buffer.from(
    await request.arrayBuffer().catch((e: unknown) => {
      tooLarge(e);
      throw e;
    }),
  );
  if (!data.length || data.length > LIMITS.piece) throw badRequest(`A piece is at most ${LIMITS.piece} bytes.`);
  return data;
}

export const piece = (data: Buffer) =>
  new Response(new Uint8Array(data), { headers: { "content-type": "application/octet-stream", "x-content-type-options": "nosniff", "cache-control": "no-store" } });

// no-transform and X-Accel-Buffering: a proxy that compresses or collects would hold events back.
export const eventStream = (events: ReadableStream<Uint8Array>) =>
  new Response(events, { headers: { "content-type": "text/event-stream", "cache-control": "no-cache, no-transform", "x-accel-buffering": "no" } });

export const auth = (event: RequestEvent): Auth => service().authenticate(event.request.headers.get("authorization"));

/** A numeric route parameter. */
export function idParam(event: RequestEvent): number {
  const id = Number(event.params.id);
  if (!Number.isSafeInteger(id) || id <= 0) throw new SyncError(404, "not_found", "Not found.");
  return id;
}
