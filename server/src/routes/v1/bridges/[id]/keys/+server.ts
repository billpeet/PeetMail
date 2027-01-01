import { parseChatKeysRequest } from "#lib/protocol.js";
import { auth, body, route, service } from "#lib/server/http.js";

export const PUT = route(async (e) => {
  const who = auth(e);
  return service().bridging.setKeys(who, e.params.id!, parseChatKeysRequest(await body(e)));
});
