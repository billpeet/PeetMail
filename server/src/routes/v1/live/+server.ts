import { auth, eventStream, route, service } from "#lib/server/http.js";

export const GET = route((e) => eventStream(service().listen(auth(e), e.request.headers.get("last-event-id"))));
