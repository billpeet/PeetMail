import { parseId, parseRemoveRequest } from "#lib/protocol.js";
import { auth, body, route, service } from "#lib/server/http.js";

export const POST = route(async (e) => {
  const who = auth(e);
  service().bridging.removeRecords(who, parseId(e.params.id), parseRemoveRequest(await body(e)));
});
