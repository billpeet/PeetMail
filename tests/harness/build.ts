// Builds what the E2E suite runs (the debug app and the sync server) if it's out of date.
// `pnpm test:e2e` does this itself; CI builds once here and shares the result between shards.
import { ensureBuilt } from "./app.ts";
import { ensureSyncServerBuilt } from "./sync-server.ts";

ensureBuilt();
ensureSyncServerBuilt();
