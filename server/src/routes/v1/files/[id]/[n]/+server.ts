import { parseId, parsePiece } from "#lib/protocol.js";
import { auth, bytes, piece, route, service } from "#lib/server/http.js";

export const GET = route((e) => piece(service().bridging.piece(auth(e), parseId(e.params.id), parsePiece(e.params.n))));

/** `?log=` for a file that belongs to a log of this PC's. */
export const PUT = route(async (e) => {
  const who = auth(e);
  const log = e.url.searchParams.get("log");
  service().bridging.putPiece(who, parseId(e.params.id), parsePiece(e.params.n), await bytes(e), log === null ? null : parseId(log));
});
