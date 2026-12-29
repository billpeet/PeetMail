import { auth, route, service } from "#lib/server/http.js";

export const GET = route((e) => {
  const events = service().listen(auth(e), e.request.headers.get("last-event-id"));
  // no-transform and X-Accel-Buffering: a proxy that compresses or collects would hold events back.
  return new Response(events, { headers: { "content-type": "text/event-stream", "cache-control": "no-cache, no-transform", "x-accel-buffering": "no" } });
});
