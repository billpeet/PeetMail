import { parseSayRequest } from "#lib/protocol.js";
import { auth, body, route, service } from "#lib/server/http.js";

export const POST = route(async (e) => {
  const who = auth(e);
  service().bridging.sayToBridge(who, e.params.id!, parseSayRequest(await body(e)).word);
});
