import { parseNotices } from "#lib/protocol.js";
import { SyncError } from "#lib/server/errors.js";
import { auth, body, route, service } from "#lib/server/http.js";

/**
 * Microsoft's calls. No sign-in: the address and the secret in each change stand in for one.
 * First it checks the address is ours, by asking for a token back as plain text.
 * https://learn.microsoft.com/en-us/graph/change-notifications-delivery-webhooks
 */
export const POST = route(async (e) => {
  const id = e.params.id!;
  const token = e.url.searchParams.get("validationToken");
  if (token !== null) {
    if (!service().hasHook(id)) throw new SyncError(404, "not_found", "No such hook.");
    return new Response(token, { headers: { "content-type": "text/plain; charset=utf-8", "x-content-type-options": "nosniff" } });
  }
  service().notify(id, parseNotices(await body(e)));
  return new Response(null, { status: 202 });
});

export const DELETE = route((e) => service().removeHook(auth(e), e.params.id!));
