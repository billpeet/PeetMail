import { PROTOCOL_VERSION, type Health } from "#lib/protocol.js";
import { loadConfig } from "#lib/server/config.js";
import { route } from "#lib/server/http.js";
import { version } from "../../../../package.json";

/** Lets PeetMail check a server URL before signing in. */
export const GET = route((): Health => ({ ok: true, protocol: PROTOCOL_VERSION, version, features: loadConfig().bridgePort ? ["live", "bridge"] : ["live"] }));
