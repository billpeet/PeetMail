// The bridge's calls, on a port of their own (BRIDGE_PORT). They're no routes, so they don't
// exist on the public port, whatever a proxy in front of it does. This port isn't for the
// internet: it's all that stops somebody with a copy of a bridge's disk from passing for it.
import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";
import { parseAppendRequest, parseBridgeSayRequest, parseId, parsePiece, PROTOCOL_VERSION } from "#lib/protocol.js";
import { SyncError } from "./errors.js";
import { answer, body, bytes, eventStream, piece } from "./http.js";
import type { Service } from "./service.js";

/** What SvelteKit takes at most in the Docker image (BODY_SIZE_LIMIT). */
const MOST = 4 * 1024 * 1024;

/** Answers a bridge's call. */
export function bridgeCall(service: Service, request: Request): Promise<Response> {
  const e = { request };
  const url = new URL(request.url);
  const [path, method] = [url.pathname.split("/").slice(1), request.method];
  const is = (m: string, ...want: (string | null)[]) => method === m && path.length === want.length && want.every((w, i) => w === null || w === path[i]);
  const b = service.bridging;

  return answer(request, async () => {
    if (is("GET", "v1", "health")) return { ok: true, protocol: PROTOCOL_VERSION };
    const auth = b.authenticate(request.headers.get("authorization"));
    if (is("POST", "v1", "bridge", "token")) return b.renewToken(auth);
    if (is("GET", "v1", "bridge", "live")) return eventStream(b.listen(auth));
    if (is("POST", "v1", "bridge", "say")) return b.sayToPcs(auth, parseBridgeSayRequest(await body(e)));
    if (is("GET", "v1", "bridge", "logs")) return b.heads(auth);
    if (is("PUT", "v1", "bridge", "logs", null)) return b.append(auth, parseId(path[3]), parseAppendRequest(await body(e)));
    if (is("PUT", "v1", "bridge", "files", null, null)) {
      const log = url.searchParams.get("log");
      return b.putPiece(auth, parseId(path[3]), parsePiece(path[4]), await bytes(e), log === null ? null : parseId(log));
    }
    if (is("GET", "v1", "bridge", "files", null, null)) return piece(b.piece(auth, parseId(path[3]), parsePiece(path[4])));
    if (is("DELETE", "v1", "bridge", "files", null)) return b.deleteFile(auth, parseId(path[3]));
    throw new SyncError(404, "not_found", "Not found.");
  });
}

async function read(req: IncomingMessage): Promise<Buffer<ArrayBuffer> | null> {
  const parts: Buffer[] = [];
  let size = 0;
  for await (const part of req as AsyncIterable<Buffer>) {
    size += part.length;
    if (size > MOST) return null;
    parts.push(part);
  }
  return Buffer.concat(parts);
}

async function handle(service: () => Service, req: IncomingMessage, res: ServerResponse): Promise<void> {
  const data = await read(req);
  if (!data) {
    res.writeHead(413, { connection: "close" }).end();
    return;
  }
  const { authorization, "content-type": type } = req.headers;
  const headers = { ...(authorization && { authorization }), ...(type && { "content-type": type }) };
  const method = req.method ?? "GET";
  const request = new Request(new URL(req.url ?? "/", "http://bridge"), { method, headers, body: method === "GET" || method === "HEAD" || !data.length ? undefined : data });
  const response = await bridgeCall(service(), request);
  res.writeHead(response.status, Object.fromEntries(response.headers));
  if (!response.body) return void res.end();
  await pipeline(Readable.fromWeb(response.body as import("node:stream/web").ReadableStream), res);
}

/** `host`: as HOST is for the public port. Null: every address there is, as in a container. */
export function listenForBridges(service: () => Service, port: number, host: string | null = null): Server {
  const server = createServer((req, res) => {
    handle(service, req, res).catch((e) => {
      // Hanging up is how a live stream ends.
      if (!res.destroyed && !req.destroyed) console.error(`${req.method} on BRIDGE_PORT failed:`, e);
      res.destroy();
    });
  });
  // A mistake that should show at once, as with any other setting.
  server.on("error", (e) => {
    console.error(`BRIDGE_PORT ${port}: ${e.message}`);
    process.exit(1);
  });
  return server.listen({ port, ...(host && { host }) });
}
