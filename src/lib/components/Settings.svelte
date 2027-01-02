<script lang="ts">
  // Settings: one page per area, chosen in the sidebar. Most settings apply as soon as
  // they change; the offline cache has a Save button, because widening it resyncs.
  import { onMount } from "svelte";
  import { Bell, Bot, CalendarDays, Cloud, HardDrive, KeyRound, Mail, Palette, Plane, RefreshCw, ShieldCheck, Users, Waypoints } from "@lucide/svelte";
  import { api } from "#lib/api.js";
  import type { CheckMail, Privacy, UpdateChannel } from "#lib/api.js";
  import { keymap } from "#lib/keys.svelte.js";
  import { autostartLabel, isDesktop, platform } from "#lib/platform.js";
  import { mail, type SettingsPage } from "#lib/mail.svelte.js";
  import { ZOOM_STEPS } from "#lib/zoom.js";
  import { layout } from "#lib/layout.svelte.js";
  import { defaultMail } from "#lib/defaultMail.svelte.js";
  import { installation } from "#lib/installation.svelte.js";
  import { updates, updateText } from "#lib/updates.svelte.js";
  import { android, checkNotifications, reminderHint } from "#lib/android.svelte.js";
  import AccountsSection from "./AccountsSection.svelte";
  import AgentsSection from "./AgentsSection.svelte";
  import AppearanceSection from "./AppearanceSection.svelte";
  import BridgeSection from "./BridgeSection.svelte";
  import ClientIdForm from "./ClientIdForm.svelte";
  import GoogleClientForm from "./GoogleClientForm.svelte";
  import OutOfOffice from "./OutOfOffice.svelte";
  import GoogleCalendars from "./GoogleCalendars.svelte";
  import PeopleAccess from "./PeopleAccess.svelte";
  import SettingRow from "./SettingRow.svelte";
  import SettingsCard from "./SettingsCard.svelte";
  import SidebarDialog, { type SidebarPage } from "./SidebarDialog.svelte";
  import SignatureEditor from "./SignatureEditor.svelte";
  import SnippetEditor from "./SnippetEditor.svelte";
  import SplitEditor from "./SplitEditor.svelte";
  import SyncSection from "./SyncSection.svelte";

  /** The build has PeetMail's own app for at least one provider; the user's own are an advanced option. */
  const builtinAny = $derived(!!mail.boot?.builtin.microsoft || !!mail.boot?.builtin.google);

  const pages: SidebarPage[] = $derived([
    { id: "accounts", label: "Accounts", icon: Users },
    { id: "mail", label: "Mail", icon: Mail },
    { id: "away", label: "Out of office", icon: Plane },
    { id: "calendar", label: "Calendar", icon: CalendarDays },
    { id: "appearance", label: "Appearance", icon: Palette },
    { id: "notifications", label: "Notifications & startup", icon: Bell },
    { id: "storage", label: "Storage", icon: HardDrive },
    { id: "updates", label: "Updates", icon: RefreshCw },
    { id: "privacy", label: "Privacy", icon: ShieldCheck },
    { id: "sync", label: "Sync", icon: Cloud },
    ...(isDesktop() ? [{ id: "bridge", label: "Chat bridge", icon: Waypoints }] : []),
    // They run on the same computer.
    ...(isDesktop() ? [{ id: "agents", label: "Agents", icon: Bot }] : []),
    { id: "apps", label: builtinAny ? "Advanced" : "Sign-in apps", icon: KeyRound, separatorBefore: true },
  ]);

  // One page can send the user to another (`openSettings`).
  const page = $derived<string>(mail.settingsPage);
  const go = (to: string) => void (mail.settingsPage = to as SettingsPage);

  // Android: the permission may have changed in its settings since the last look.
  onMount(() => void checkNotifications(false));
  onMount(() => void defaultMail.refresh());
  onMount(() =>
    keymap.register([
      {
        id: "settings.next",
        keys: "ctrl+PageDown",
        label: "Next section",
        group: "Settings",
        when: () => mail.overlay === "settings",
        run: () => go(pages[(pages.findIndex((p) => p.id === page) + 1) % pages.length].id),
      },
      {
        id: "settings.prev",
        keys: "ctrl+PageUp",
        label: "Previous section",
        group: "Settings",
        when: () => mail.overlay === "settings",
        run: () => go(pages[(pages.findIndex((p) => p.id === page) + pages.length - 1) % pages.length].id),
      },
    ]),
  );

  let error = $state<string | null>(null);
  const fail = (err: unknown) => {
    const msg = String(err);
    if (!msg.endsWith("cancelled")) error = msg;
  };

  async function addWithOwnApp(provider: "microsoft" | "google") {
    error = null;
    try {
      await api.signIn(provider, "custom");
      await mail.init();
    } catch (err) {
      fail(err);
    }
  }

  let autostart = $state(false);
  api.getAutostart().then((v) => (autostart = v)).catch(() => {});
  async function setAutostart(on: boolean) {
    try {
      await api.setAutostart(on);
      autostart = on;
    } catch (err) {
      fail(err);
    }
  }

  let privacy = $state<Privacy | null>(null);
  api.privacy().then((p) => (privacy = p)).catch(() => {});
  let copied = $state(false);
  async function setCrashReports(on: boolean) {
    try {
      await api.setCrashReports(on);
      if (privacy) privacy.crashReports = on;
    } catch (err) {
      fail(err);
    }
  }
  async function setUsageData(on: boolean) {
    try {
      await api.setUsageData(on);
      if (privacy) privacy.usageData = on;
    } catch (err) {
      fail(err);
    }
  }
  async function copyInstallId() {
    if (!privacy) return;
    await navigator.clipboard.writeText(privacy.installId);
    copied = true;
    setTimeout(() => (copied = false), 1500);
  }

  let cacheDays = $state(mail.boot?.cacheLimits.cacheDays ?? 90);
  let bodyCacheMb = $state(mail.boot?.cacheLimits.bodyCacheMb ?? 500);
  let cacheSaved = $state(false);
  async function saveCache(e: SubmitEvent) {
    e.preventDefault();
    error = null;
    try {
      await api.setCacheLimits({ cacheDays, bodyCacheMb });
      await mail.init();
      cacheSaved = true;
      setTimeout(() => (cacheSaved = false), 2000);
    } catch (err) {
      fail(err);
    }
  }

  const select = "rounded-md border border-ink-700 bg-ink-950 px-2 py-1 text-sm text-ink-100 outline-none focus:border-accent disabled:opacity-50";
  const button = "rounded-md border border-ink-700 px-3 py-1.5 text-sm text-ink-300 hover:text-ink-100 disabled:opacity-50";
  const number = "w-24 rounded-md border border-ink-700 bg-ink-950 px-2 py-1 text-right text-sm text-ink-100 outline-none focus:border-accent";
  const blockedIn = (accountId: number) => mail.rules.blockedIn.filter((b) => b.accountId === accountId).map((b) => b.address);
</script>

{#snippet heading(title: string, description: string)}
  <header class="mb-6">
    <h2 class="text-lg font-semibold text-ink-100">{title}</h2>
    <p class="mt-1 text-sm text-ink-500">{description}</p>
  </header>
{/snippet}

{#snippet addresses(testid: string, list: string[], action: string, remove: (address: string) => void)}
  {#if list.length}
    <ul class="max-h-48 space-y-1 overflow-y-auto">
      {#each list as a (a)}
        <li data-testid={testid} class="flex items-center justify-between gap-3 text-sm text-ink-300">
          <span class="min-w-0 truncate select-text">{a}</span>
          <button data-testid="{testid}-remove" aria-label={`${action} ${a}`} onclick={() => remove(a)} class="shrink-0 text-xs text-ink-500 hover:text-ink-100">{action}</button>
        </li>
      {/each}
    </ul>
  {/if}
{/snippet}

<SidebarDialog testid="settings" title="Settings" {pages} bind:current={() => page, go}>
  <div class="space-y-7">
    {#if page === "accounts"}
      {@render heading("Accounts", "The mailboxes and calendars in PeetMail. They all share one inbox.")}
      <SettingsCard>
        <SettingRow>
          {#snippet block()}<AccountsSection />{/snippet}
        </SettingRow>
      </SettingsCard>
    {:else if page === "mail"}
      {@render heading("Mail", "How your inbox is split, text you reuse, your signature, reading and sending.")}
      <SettingsCard title="Split inboxes" description="Tabs across the top of the inbox, each one a search.">
        <SettingRow>
          {#snippet block()}<SplitEditor />{/snippet}
        </SettingRow>
      </SettingsCard>
      <SettingsCard title="Snippets" description="Text you type often, inserted from the composer.">
        <SettingRow>
          {#snippet block()}<SnippetEditor />{/snippet}
        </SettingRow>
      </SettingsCard>
      <SettingsCard title="Signatures" description="Added under the messages you write. You can change it in the composer for one message.">
        <SettingRow>
          {#snippet block()}<SignatureEditor />{/snippet}
        </SettingRow>
      </SettingsCard>
      <SettingsCard title="Reading">
        <SettingRow label="Message size" hint={layout.compact ? undefined : "Ctrl+= and Ctrl+- change it while you read, and Ctrl+0 puts it back. Only on this PC."}>
          <select data-testid="message-zoom-select" aria-label="Message size" value={mail.zoom} onchange={(e) => mail.setPreference("messageZoom", Number(e.currentTarget.value))} class={select}>
            {#each ZOOM_STEPS as z (z)}<option value={z}>{z}%</option>{/each}
          </select>
        </SettingRow>
        <SettingRow label="After archiving or deleting" hint="Where you go when the conversation you're on is archived, deleted, snoozed or moved.">
          <select data-testid="after-triage-select" aria-label="After archiving or deleting" value={mail.boot?.preferences.afterTriage ?? "next"} onchange={(e) => mail.setPreference("afterTriage", e.currentTarget.value as "next" | "previous" | "list")} class={select}>
            <option value="next">Next conversation</option>
            <option value="previous">Previous conversation</option>
            <option value="list">Back to the list</option>
          </select>
        </SettingRow>
        <SettingRow label="Images always load from" hint={mail.rules.images.length ? undefined : layout.compact ? "Nobody yet. Use the link above a message to add its sender." : "Nobody yet. Press Shift+I in a message, or use the link above it, to add its sender."}>
          {#snippet block()}{@render addresses("image-sender", mail.rules.images, "Remove", (a) => mail.toggleSenderImages(a))}{/snippet}
        </SettingRow>
        <SettingRow label="Blocked senders" hint={mail.rules.blocked.length || mail.rules.blockedIn.length ? "New mail from them goes to Junk whenever PeetMail is running." : layout.compact ? "Nobody yet. Block a sender from a message's menu: their mail goes to Junk." : "Nobody yet. Press Shift+B in a message to block its sender: their mail goes to Junk."}>
          {#snippet block()}{@render addresses("blocked-sender", mail.rules.blocked, "Unblock", (a) => mail.unblock(a))}
            {#each mail.accounts.filter((a) => a.sharedVia) as box (box.id)}
              {#if blockedIn(box.id).length}
                <p class="mt-2 text-xs text-ink-500">In {box.email}</p>
                {@render addresses("blocked-sender", blockedIn(box.id), "Unblock", (a) => mail.unblock(a, box.id))}
              {/if}
            {/each}{/snippet}
        </SettingRow>
      </SettingsCard>
      <SettingsCard title="Address suggestions" description="Who comes up as you type a name in a message or an invitation. PeetMail can also look in your saved contacts and your organisation's directory.">
        {#each mail.ownAccounts as a (a.id)}
          <SettingRow>
            {#snippet block()}<PeopleAccess account={a} />{/snippet}
          </SettingRow>
        {/each}
      </SettingsCard>
      <SettingsCard title="Sending">
        <SettingRow label="Undo send" hint="How long a sent message waits, so z can take it back.">
          <select data-testid="undo-send-select" value={mail.boot?.preferences.undoSendSecs ?? 10} onchange={(e) => mail.setPreference("undoSendSecs", Number(e.currentTarget.value))} class={select}>
            {#each [0, 5, 10, 20, 30] as s (s)}
              <option value={s}>{s ? `${s} seconds` : "Off"}</option>
            {/each}
          </select>
        </SettingRow>
      </SettingsCard>
    {:else if page === "away"}
      {@render heading("Out of office", "Automatic replies while you're away. Outlook or Gmail sends them, so they go out with PeetMail closed.")}
      <SettingsCard>
        {#each mail.ownAccounts as a (a.id)}
          <SettingRow>
            {#snippet block()}<OutOfOffice account={a} />{/snippet}
          </SettingRow>
        {:else}
          <SettingRow label="Add an account first." />
        {/each}
      </SettingsCard>
    {:else if page === "calendar"}
      {@render heading("Calendar", "How weeks are shown, and which calendars.")}
      <SettingsCard>
        <SettingRow label="Week starts on">
          <select data-testid="week-start-select" value={mail.boot?.preferences.weekStartsOn ?? 1} onchange={(e) => mail.setPreference("weekStartsOn", Number(e.currentTarget.value))} class={select}>
            {#each [1, 0, 6, 2, 3, 4, 5] as d (d)}
              <option value={d}>{new Date(2024, 0, 7 + d).toLocaleDateString(undefined, { weekday: "long" })}</option>
            {/each}
          </select>
        </SettingRow>
      </SettingsCard>
      {#if mail.ownAccounts.some((a) => a.provider === "google")}
        <SettingsCard title="Google calendars" description="Which calendars show. A Google account can have several, and see ones other people share.">
          {#each mail.ownAccounts.filter((a) => a.provider === "google") as a (a.id)}
            <SettingRow>
              {#snippet block()}<GoogleCalendars account={a} />{/snippet}
            </SettingRow>
          {/each}
        </SettingsCard>
      {/if}
    {:else if page === "appearance"}
      {@render heading("Appearance", "Light or dark, and the colours of the app. Emails keep their own colours.")}
      <AppearanceSection />
    {:else if page === "notifications"}
      {@render heading("Notifications & startup", "What PeetMail tells you about, and whether it keeps running in the background.")}
      <SettingsCard>
        <SettingRow label="New mail notifications" hint={isDesktop() ? "Only while PeetMail isn't the window you're using." : "Only while PeetMail isn't on screen."}>
          <select data-testid="notify-select" value={mail.boot?.preferences.notify ?? "focused"} onchange={(e) => {
            const v = e.currentTarget.value as "off" | "focused" | "all";
            mail.setPreference("notify", v);
            // Turning them on is the moment to ask Android for the permission.
            if (v !== "off") checkNotifications(true);
          }} class={select}>
            <option value="focused">Focused mail</option>
            <option value="all">All mail</option>
            <option value="off">Off</option>
          </select>
        </SettingRow>
        {#if (mail.boot?.preferences.notify ?? "focused") !== "off"}
          <SettingRow label="Include mail filed in folders" hint="Also for new mail that a rule puts straight into one of your Outlook folders.">
            <input type="checkbox" aria-label="Include mail filed in folders" data-testid="notify-folders" checked={mail.boot?.preferences.notifyFolders ?? false} onchange={(e) => mail.setPreference("notifyFolders", e.currentTarget.checked)} class="size-4 accent-accent" />
          </SettingRow>
        {/if}
        {#if (mail.boot?.preferences.notify ?? "focused") !== "off"}
          {#each mail.accounts.filter((a) => a.sharedVia) as a (a.id)}
            <SettingRow label="New mail in {a.displayName ?? a.email}" hint="{a.displayName ? `${a.email}, a` : "A"} shared mailbox.">
              <input type="checkbox" aria-label="Notifications for {a.email}" data-testid="notify-shared" data-email={a.email} checked={a.notify} onchange={(e) => mail.setSharedNotify(a.id, e.currentTarget.checked)} class="size-4 accent-accent" />
            </SettingRow>
          {/each}
        {/if}
        <SettingRow label="Event reminders" hint={reminderHint(isDesktop(), mail.boot?.preferences.checkMail ?? "15")}>
          <input type="checkbox" aria-label="Event reminders" data-testid="event-reminders" checked={mail.boot?.preferences.eventReminders ?? true} onchange={(e) => {
            const on = e.currentTarget.checked;
            mail.setPreference("eventReminders", on);
            if (on) checkNotifications(true);
          }} class="size-4 accent-accent" />
        </SettingRow>
        {#if isDesktop()}
          <SettingRow label="Chat notifications" hint="For new messages (from Teams, if you use a sync server) and for snoozed chats that come back. Only while the chat window isn't the one you're using.">
            <input type="checkbox" data-testid="notify-chat" checked={mail.boot?.preferences.notifyChat ?? true} onchange={(e) => mail.setPreference("notifyChat", e.currentTarget.checked)} class="size-4 accent-accent" />
          </SettingRow>
        {/if}
        {#if !isDesktop() && android.notifications === "denied" && (mail.boot?.preferences.notify !== "off" || mail.boot?.preferences.eventReminders)}
          <SettingRow label="Blocked by Android" hint="Android won't show PeetMail's notifications until you allow them.">
            <button data-testid="notify-allow" onclick={() => api.openNotificationSettings()} class="rounded-md border border-ink-700 px-3 py-1.5 text-sm text-ink-300 hover:text-ink-100">Open settings</button>
          </SettingRow>
        {/if}
      </SettingsCard>
      {#if isDesktop()}
      <SettingsCard>
        <SettingRow label="Keep running in the tray" hint="Closing the window leaves PeetMail in the tray, still syncing and notifying. Ctrl+Q quits.">
          <input type="checkbox" data-testid="close-to-tray" checked={mail.boot?.preferences.closeToTray ?? true} onchange={(e) => mail.setPreference("closeToTray", e.currentTarget.checked)} class="size-4 accent-accent" />
        </SettingRow>
        <SettingRow label={autostartLabel().label} hint={autostartLabel().hint}>
          <input type="checkbox" data-testid="autostart" checked={autostart} onchange={(e) => setAutostart(e.currentTarget.checked)} class="size-4 accent-accent" />
        </SettingRow>
        {#if defaultMail.is !== null}
          <SettingRow label="Default mail app" hint="Email links on web pages and in other apps start a message in PeetMail.">
            {#if defaultMail.is}
              <span data-testid="default-mail-on" class="text-sm text-ink-300">PeetMail is the default</span>
            {:else}
              <button data-testid="default-mail" onclick={() => defaultMail.choose()} class="rounded-md border border-ink-700 px-3 py-1.5 text-sm text-ink-300 hover:text-ink-100">{platform === "windows" ? "Choose in Windows settings" : "Make default"}</button>
            {/if}
          </SettingRow>
        {/if}
      </SettingsCard>
      {:else}
      <SettingsCard>
        <SettingRow label="Check for mail" hint="With PeetMail closed. Android may wait longer to save battery.">
          <select data-testid="check-mail-select" value={mail.boot?.preferences.checkMail ?? "15"} onchange={(e) => mail.setPreference("checkMail", e.currentTarget.value as CheckMail)} class={select}>
            <option value="15">Every 15 minutes</option>
            <option value="60">Every hour</option>
            <option value="open">Only when open</option>
          </select>
        </SettingRow>
        {#if mail.boot?.preferences.checkMail !== "open"}
          <SettingRow label="Battery" hint="Set PeetMail's App battery usage to Unrestricted, and Android checks on time.">
            <button data-testid="battery-settings" onclick={() => api.openBatterySettings()} class="rounded-md border border-ink-700 px-3 py-1.5 text-sm text-ink-300 hover:text-ink-100">Open settings</button>
          </SettingRow>
        {/if}
      </SettingsCard>
      {/if}
    {:else if page === "storage"}
      {@render heading("Storage", "How much mail PeetMail keeps on this PC, for instant search and reading offline.")}
      <form onsubmit={saveCache} class="space-y-4">
        <SettingsCard>
          <SettingRow label="Keep mail from the last" hint="Older mail stays on the server. Widening this resyncs.">
            <span class="flex items-center gap-2"><input type="number" min="7" max="3650" bind:value={cacheDays} class={number} /><span class="w-6 text-sm text-ink-500">days</span></span>
          </SettingRow>
          <SettingRow label="Message body cache" hint="The least recently read messages are removed first.">
            <span class="flex items-center gap-2"><input type="number" min="50" max="20000" step="50" bind:value={bodyCacheMb} class={number} /><span class="w-6 text-sm text-ink-500">MB</span></span>
          </SettingRow>
        </SettingsCard>
        <div class="flex items-center justify-end gap-3">
          {#if cacheSaved}<span data-testid="cache-saved" class="text-sm text-ink-500">Saved</span>{/if}
          <button data-testid="cache-save" class="rounded-md bg-accent px-3 py-1.5 text-sm font-medium text-ink-950">Save</button>
        </div>
      </form>
    {:else if page === "updates" && updates.status}
      {@const u = updates.status}
      {@const switching = u.channel !== u.installedChannel}
      {@render heading("Updates", "Choose when to restart. Your mail and sign-ins stay on this device.")}
      <SettingsCard>
        <SettingRow label={`PeetMail · ${u.installedChannel === "stable" ? "Stable" : "Canary"}`} hint={updateText(u)}>
          <span class="flex items-center gap-3">
            <span data-testid="app-version" class="text-sm text-ink-300 tabular-nums">{u.currentVersion}</span>
            {#if u.state === "ready"}
              <button data-testid="update-install" type="button" disabled={updates.installing} onclick={() => updates.install()} class="rounded-md bg-accent px-3 py-1.5 text-sm font-medium text-ink-950">
                {switching ? "Restart to switch" : "Restart to update"}
              </button>
            {:else if updates.cancellable}
              <button type="button" data-testid="update-stop" class={button} onclick={() => updates.cancel()}>Cancel</button>
            {:else}
              <button data-testid="update-check" type="button" disabled={u.state === "disabled" || updates.busy} onclick={() => updates.check()} class={button}>
                {u.state === "error" ? "Retry" : u.state === "available" ? "Download" : "Check now"}
              </button>
            {/if}
          </span>
          {#snippet block()}
            {#if u.state === "downloading"}
              <progress aria-label="Update download" class="block h-1.5 w-full overflow-hidden rounded-full bg-ink-800 [&::-webkit-progress-bar]:bg-ink-800 [&::-webkit-progress-value]:bg-accent" value={u.total ? u.downloaded : undefined} max={u.total || 1}></progress>
            {:else if u.lastCheck}
              <p class="text-xs text-ink-500">Last checked {new Date(u.lastCheck).toLocaleString()}</p>
            {/if}
          {/snippet}
        </SettingRow>
        {#if installation.mode === "elsewhere"}
          <SettingRow label="Portable copy" hint="PeetMail is already installed. Quit and open it from your applications menu to update the installed copy." />
        {:else if installation.mode}
          {@const installed = installation.mode === "installed"}
          <SettingRow label={installed ? "Desktop installation" : "Portable AppImage"}
            hint={installed ? "Installed in your home folder. Removing the app keeps your data." : "Add PeetMail to your applications menu and keep updates in one place."}>
            <button type="button" data-testid="desktop-installation" class={button} onclick={() => installation.show()}>{installed ? "Remove…" : "Install…"}</button>
          </SettingRow>
        {/if}
        <SettingRow label="What's new" hint="Everything that's changed, newest first.">
          <button data-testid="settings-whats-new" type="button" onclick={() => (mail.overlay = "changelog")} class={button}>Show</button>
        </SettingRow>
      </SettingsCard>
      {#if u.state !== "disabled"}
        <SettingsCard title="Update channel">
          <SettingRow label={switching ? (u.channel === "stable" ? "Switching to Stable" : "Switching to Canary") : "Channel"}
            hint={u.channel === "stable" ? "Tested releases, recommended for everyday use." : "New features and fixes as soon as they build. Some changes may be unstable."}>
            <select aria-label="Update channel" data-testid="update-channel" value={u.channel} disabled={updates.installing} onchange={(e) => updates.setChannel(e.currentTarget.value as UpdateChannel)} class={select}>
              <option value="stable">Stable</option>
              <option value="canary">Canary</option>
            </select>
          </SettingRow>
          {#if switching}
            <SettingRow hint="You can keep working until you restart." label={u.state === "waiting" ? "Waiting for a compatible release" : "Switch pending"}>
              <button type="button" data-testid="update-cancel" disabled={updates.installing} class={button} onclick={() => updates.setChannel(u.installedChannel)}>Cancel switch</button>
            </SettingRow>
          {/if}
        </SettingsCard>
        <SettingsCard title="Downloads">
          <SettingRow label="Download updates automatically" hint="Check now also lets you download an update manually.">
            <input type="checkbox" class="size-4 accent-accent" aria-label="Download updates automatically" data-testid="update-automatic" checked={u.automatic} onchange={(e) => updates.preferences(e.currentTarget.checked, u.metered)} />
          </SettingRow>
          <SettingRow label="Download automatically on metered connections">
            <input type="checkbox" class="size-4 accent-accent disabled:opacity-50" aria-label="Download automatically on metered connections" data-testid="update-metered" disabled={!u.automatic} checked={u.metered} onchange={(e) => updates.preferences(u.automatic, e.currentTarget.checked)} />
          </SettingRow>
        </SettingsCard>
      {/if}
      <p data-testid="update-status" data-state={u.state} class="sr-only" role="status">{updateText(u)}</p>
    {:else if page === "privacy" && privacy}
      {@render heading("Privacy", "What PeetMail sends to help find and fix problems. Mail, addresses, names, search words and sign-in details are never included.")}
      <SettingsCard>
        <SettingRow label="Send crash reports" hint={privacy.configured ? "What went wrong and where in the code, when PeetMail crashes or hits an error." : "This build doesn't send any."}>
          <input type="checkbox" data-testid="crash-reports" checked={privacy.configured && privacy.crashReports} disabled={!privacy.configured} onchange={(e) => setCrashReports(e.currentTarget.checked)} class="size-4 accent-accent disabled:opacity-50" />
        </SettingRow>
        <SettingRow label="Send usage and performance data" hint={privacy.usageConfigured ? "Timings and counts: how long syncs, searches and shortcuts take, and which fail. Turning it back on takes effect at the next start." : "This build doesn't send any."}>
          <input type="checkbox" data-testid="usage-data" checked={privacy.usageConfigured && privacy.usageData} disabled={!privacy.usageConfigured} onchange={(e) => setUsageData(e.currentTarget.checked)} class="size-4 accent-accent disabled:opacity-50" />
        </SettingRow>
        <SettingRow label="Install ID" hint="Identifies this install (not you) in reports. Quote it when you report a problem.">
          <span class="flex items-center gap-3">
            <span data-testid="install-id" class="font-mono text-xs text-ink-300 select-text">{privacy.installId}</span>
            <button data-testid="copy-install-id" type="button" onclick={copyInstallId} class={button}>{copied ? "Copied" : "Copy"}</button>
          </span>
        </SettingRow>
      </SettingsCard>
      {#if !privacy.configured}<span data-testid="crash-reports-off" class="sr-only">This build doesn't send crash reports.</span>{/if}
      {#if !privacy.usageConfigured}<span data-testid="usage-data-off" class="sr-only">This build doesn't send usage data.</span>{/if}
    {:else if page === "sync"}
      {@render heading("Sync", "Your settings, the same on every PC you use.")}
      <SyncSection />
    {:else if page === "bridge"}
      {@render heading("Chat bridge", "One linked device for Signal and WhatsApp on your own server, shared by all your PCs.")}
      <BridgeSection />
    {:else if page === "agents"}
      {@render heading("Agents", "Let coding agents on this PC, such as Claude Code, work with your mail and chats.")}
      <AgentsSection />
    {:else if page === "apps"}
      <div data-testid="advanced-apps" class="space-y-7">
        {#if builtinAny}
          {@render heading("Advanced: your own sign-in apps", "PeetMail signs in with its own Microsoft and Google apps. If your organisation blocks them, register your own and add accounts with it here. Accounts keep the app they signed in with, so changing this only signs out the accounts that use it.")}
        {:else}
          {@render heading("Sign-in apps", "This build has no sign-in apps built in: it signs in with the Microsoft and Google apps you register.")}
        {/if}
        <SettingsCard title={builtinAny ? "Your own Microsoft app" : "Microsoft app"}>
          <SettingRow>
            {#snippet block()}
              <div class="space-y-3">
                <ClientIdForm onsaved={() => (mail.boot?.accounts.some((a) => a.signedIn) ? null : (mail.overlay = null))} />
                {#if builtinAny && mail.boot?.clientId}
                  <button data-testid="account-add-custom" onclick={() => addWithOwnApp("microsoft")} class={button}>Add Microsoft account with this app</button>
                {/if}
              </div>
            {/snippet}
          </SettingRow>
        </SettingsCard>
        <SettingsCard title={builtinAny ? "Your own Google app" : "Google app"}>
          <SettingRow>
            {#snippet block()}
              <div class="space-y-3">
                <GoogleClientForm />
                {#if builtinAny && mail.boot?.googleClientId}
                  <button data-testid="account-add-google-custom" onclick={() => addWithOwnApp("google")} class={button}>Add Google account with this app</button>
                {/if}
              </div>
            {/snippet}
          </SettingRow>
        </SettingsCard>
      </div>
    {/if}

    {#if error}<p data-testid="settings-error" class="rounded-md border border-danger/40 bg-danger-surface px-3 py-2 text-sm text-danger select-text">{error}</p>{/if}
  </div>
</SidebarDialog>
