import type { ServerInit } from "@sveltejs/kit/hooks";
import { LIMITS } from "#lib/protocol.js";
import { listenForBridges } from "#lib/server/bridge-port.js";
import { loadConfig } from "#lib/server/config.js";
import { service } from "#lib/server/http.js";

const STOP_MS = 3000;

/** Opens the database and checks the configuration at startup, so a mistake shows at once. */
export const init: ServerInit = () => {
  const config = loadConfig();
  const users = service().userCount();
  const rules = config.allowRegister.map((r) => (r.kind === "anyone" ? "anyone" : `${r.kind} ${r.value}`)).join(", ") || "nobody";
  const bridges = config.bridgePort === null ? null : listenForBridges(service, config.bridgePort, config.bridgeHost);
  // Files on their way that nobody came for.
  setInterval(() => service().bridging.sweep(), LIMITS.fileMs).unref();
  const stop = () => {
    bridges?.close();
    service().stopListening();
    // One that has stopped reading would keep the server from stopping.
    if (bridges) setTimeout(() => bridges.closeAllConnections(), STOP_MS).unref();
  };
  process.once("SIGTERM", stop);
  process.once("SIGINT", stop);
  console.log(`PeetMail sync: ${users} sync account(s) in ${config.databasePath}; new accounts allowed for: ${rules}; chat bridges ${bridges ? `on port ${config.bridgePort}` : "off"}`);
};
