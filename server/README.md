# PeetMail sync server

Keeps PeetMail's settings (signatures, snippets, splits and so on) the same on all your devices. You run it yourself. Devices encrypt everything before uploading it, so the server only holds ciphertext it can't read. People sign in with a mail account they already use in PeetMail, so the server stores no passwords and never sends email.

It also passes on Teams chat activity: Microsoft calls the server when a chat has something new, and the server tells your devices, so messages show as they arrive. It hears which chats changed and when, never what a message says, and stores none of it. For this Microsoft has to be able to reach the server from the internet over HTTPS.

The design is in [docs/SYNC.md](../docs/SYNC.md) and [docs/CHAT.md](../docs/CHAT.md).

## Running it

With Docker, from the repository root:

```sh
docker build -f server/Dockerfile -t peetmail-sync .
docker run -d --name peetmail-sync --restart unless-stopped \
  -p 3000:3000 -v peetmail-sync:/data \
  -e ORIGIN=https://sync.example.com \
  -e ALLOW_REGISTER=@example.com \
  peetmail-sync
```

Without Docker (Node 22.18 or later, and pnpm):

```sh
pnpm install --filter peetmail-sync
pnpm --filter peetmail-sync build
cd server && BODY_SIZE_LIMIT=4M ALLOW_REGISTER=@example.com node build
```

Put it behind a reverse proxy that terminates HTTPS (Caddy, nginx, Traefik…). PeetMail will only connect over plain http to `localhost`.

If the server isn't open to the whole internet, Teams chat needs `POST /v1/hooks/*` to be. The live connection (`GET /v1/live`) stays open for hours and sends something every 25 seconds, so the proxy mustn't cut it off sooner than that or hold its output back. Caddy, Traefik and nginx are fine as they come.

## Settings

| Variable | Meaning |
|---|---|
| `ALLOW_REGISTER` | **Required.** Who may create a sync account, separated by commas or spaces: `priya@example.com` (one address), `@example.com` (a domain), `tenant:<id>` (everyone in a Microsoft Entra tenant), `*` (anyone) or `none` (nobody new). Linking another mail account to an existing sync account is always allowed. |
| `ORIGIN` | The public URL, e.g. `https://sync.example.com`. Needed behind a proxy. |
| `PORT` | Port to listen on (default `3000`). |
| `BRIDGE_PORT` | Port for a chat bridge (see below). Not set: none can connect. |
| `BRIDGE_HOST` | The address that port is on. Default: `HOST`, or every address when that isn't set either. |
| `DATABASE_PATH` | The SQLite file (Docker: `/data/sync.db`; otherwise `data/sync.db`). |
| `MICROSOFT_CLIENT_IDS` | Microsoft apps whose sign-ins are accepted. Default: PeetMail's own. If you use [your own Entra app](../docs/user/your-own-app.md), list both. |
| `GOOGLE_CLIENT_IDS` | Google apps whose sign-ins are accepted. Empty by default, which turns Google accounts off; set it to your Google app's client ID. |
| `MICROSOFT_DISCOVERY_URL`, `GOOGLE_DISCOVERY_URL` | The OpenID configuration URLs. Leave them alone; the tests point them at a local stand-in. |
| `BODY_SIZE_LIMIT` | Largest request. Has to be `4M` for a chat bridge, as it is in the Docker image. |

### Matching addresses

- **Microsoft:** address and domain rules match the account's sign-in name: the UPN for work accounts, the address for personal ones. Entra's `email` claim isn't verified, so it's never used. For a whole organisation, `tenant:<id>` is the most precise rule.
- **Google:** rules match the account's address, and only if Google has verified it.

### A chat bridge

A chat bridge is the one linked device, on Signal and on WhatsApp, that all your PCs share: see [Help's page on it](../docs/user/chat-bridge.md), and [docs/CHAT-BRIDGE.md](../docs/CHAT-BRIDGE.md) for how it works. It runs beside this server and connects to `BRIDGE_PORT`.

**Never put that port on the internet.** Publish it to nobody (no `-p`, no domain), and let only the bridge's container reach it, over a Docker network. It's what stops somebody with a copy of the bridge's disk from passing for it. **Without Docker, set `BRIDGE_HOST` as well,** to `127.0.0.1` or an address of a private network: otherwise the port is open wherever `HOST` is, and that's every address by default.

1. Set `BRIDGE_PORT=3001` for the sync server, and put it in a network that's only for the two: `docker network create peetmail`, then `--network peetmail` when you run it. (Publishing its port 3000 goes on working.)
2. Build the bridge, from the repository root. The first time takes about a quarter of an hour.

   ```sh
   docker build -f bridge/Dockerfile -t peetmail-bridge .
   ```

3. In PeetMail, **Settings → Chat bridge → Add a bridge** shows a pairing code. Start the bridge with it:

   ```sh
   docker run -d --name peetmail-bridge --restart unless-stopped \
     --network peetmail -v peetmail-bridge:/data \
     --read-only --tmpfs /tmp --cap-drop ALL --security-opt no-new-privileges \
     --memory 1536m --memory-swap 1536m --ulimit core=0 \
     -e SERVER=http://peetmail-sync:3001 \
     -e PAIRING_CODE='peetmail-bridge-…' \
     peetmail-bridge
   ```

   With Compose, [bridge/compose.yaml](../bridge/compose.yaml) does both: `SERVER=http://peetmail-sync:3001 PAIRING_CODE='…' docker compose -f bridge/compose.yaml up -d --build`.

| Variable | Meaning |
|---|---|
| `SERVER` | **Required.** The sync server's `BRIDGE_PORT`, from where the bridge is. Only `http://`, over a private network. |
| `PAIRING_CODE` | The code from PeetMail. It's good once, and can stay. Another one pairs the bridge again, from scratch. |
| `DATA_DIR` | Where it keeps its files (default `/data`). |

- **Don't back up its volume,** and never put back an older copy of it, or of the whole machine: see Help.
- **After a restart** it waits until one of your PCs unlocks it. Its log says so.
- **Update it** together with PeetMail when Settings says so, and now and then anyway: Signal and WhatsApp turn old clients away. Pull, build again, and start the new image on the same volume.

## Looking after it

- **Backups:** copy the SQLite file. WAL mode is on, so use `sqlite3 sync.db ".backup copy.db"`, or stop the server and copy the files.
- **Upgrades:** pull, rebuild and restart. The server migrates its database when it starts.
- **Logs:** the server logs when an account is created (with its address) or deleted, and any errors. It never logs tokens, item contents or Teams chat activity. Your proxy's access log shows when Microsoft called, but not about what.
- **Removing someone:** they can delete their sync account from PeetMail. To remove them yourself, delete their row from `users` (the rest goes with it): `DELETE FROM users WHERE id = (SELECT user_id FROM identities WHERE email_hint = 'priya@example.com');`

## Development

```sh
pnpm --filter peetmail-sync dev     # http://localhost:5173 (needs ALLOW_REGISTER)
pnpm server:check                   # svelte-check
pnpm server:test                    # Vitest
pnpm --filter peetmail-sync db:generate   # after changing src/lib/server/schema.ts
```

- `src/lib/server/service.ts` holds every call's logic, independent of HTTP.
- `src/lib/server/live.ts` is the live stream.
- `src/lib/server/bridging.ts` is what it does for a chat bridge, and `bridge-port.ts` that bridge's own port.
- `src/lib/server/oidc.ts` checks id_tokens.
- `src/routes/v1/` contains thin route handlers.
- `src/lib/protocol.ts` has the request and response types.
- `protocol-fixtures/examples.json` holds one example of each request and response. The server's tests check against it, and so do the Rust client's.
