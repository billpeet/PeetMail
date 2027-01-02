import { auth, route, service } from "#lib/server/http.js";

export const DELETE = route((e) => service().bridging.remove(auth(e), e.params.id!));
