import { auth, route, service } from "#lib/server/http.js";

export const POST = route((e) => service().bridging.addContainer(auth(e), e.params.id!));
