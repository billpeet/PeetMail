import { LIMITS, parseAppendRequest, parseCount, parseId } from "#lib/protocol.js";
import { auth, body, route, service } from "#lib/server/http.js";

export const GET = route((e) => {
  const who = auth(e);
  const since = parseCount(e.url.searchParams.get("since"), 0, Number.MAX_SAFE_INTEGER, "since");
  const limit = Math.max(1, parseCount(e.url.searchParams.get("limit"), LIMITS.records, LIMITS.records, "limit"));
  return service().bridging.read(who, parseId(e.params.id), since, limit);
});

/** A log this PC writes. The bridge's are added to on its own port. */
export const PUT = route(async (e) => {
  const who = auth(e);
  return service().bridging.append(who, parseId(e.params.id), parseAppendRequest(await body(e)));
});
