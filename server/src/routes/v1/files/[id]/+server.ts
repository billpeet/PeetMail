import { parseId } from "#lib/protocol.js";
import { auth, route, service } from "#lib/server/http.js";

export const DELETE = route((e) => service().bridging.deleteFile(auth(e), parseId(e.params.id)));
