import { auth, route, service } from "#lib/server/http.js";

export const GET = route((e) => service().bridging.list(auth(e)));

export const POST = route((e) => service().bridging.create(auth(e)));
