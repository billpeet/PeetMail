import { parseHookRequest } from "#lib/protocol.js";
import { auth, body, route, service } from "#lib/server/http.js";

export const POST = route(async (e) => {
  const who = auth(e);
  return service().hook(who, parseHookRequest(await body(e)).name);
});
