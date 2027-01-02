// Builds what the E2E suite runs (the debug app, the sync server and the chat bridge) if it's out of date.
// `pnpm test:e2e` does this itself; CI builds once here and shares the result between shards.
import { ensureBuilt } from "./app.ts";
import { ensureBridgeBuilt } from "./chat-bridge.ts";
import { ensureSyncServerBuilt } from "./sync-server.ts";

ensureBuilt();
ensureSyncServerBuilt();
ensureBridgeBuilt();
