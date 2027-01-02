<script lang="ts">
  // Settings → Agents (docs/user/agents.md): whether coding agents on this PC may read mail and
  // chats, in which accounts, whether they may sort it too, what they did, and how they get at it.
  import { onMount } from "svelte";
  import { agentsApi, onAgentStep, type Agents, type AgentStep } from "#lib/api.js";
  import { recentTime } from "#lib/format.js";
  import { platform } from "#lib/platform.js";
  import { mail } from "#lib/mail.svelte.js";
  import SettingRow from "./SettingRow.svelte";
  import SettingsCard from "./SettingsCard.svelte";

  let agents = $state.raw<Agents | null>(null);
  let busy = $state(false);
  let error = $state<string | null>(null);

  /** A box shows what counts, also when changing it failed. */
  async function flip(box: HTMLInputElement, ask: (on: boolean) => Promise<Agents>, counts: () => boolean) {
    await act(() => ask(box.checked));
    box.checked = counts();
  }

  async function act(ask: () => Promise<Agents>) {
    busy = true;
    error = null;
    try {
      agents = await ask();
    } catch (e) {
      error = String(e);
      agents = await agentsApi.status().catch(() => agents);
    } finally {
      busy = false;
    }
  }
  act(agentsApi.status);

  let steps = $state.raw<AgentStep[]>([]);
  /** How many to show, and whether there are older ones. */
  let most = 50;
  let older = $state(false);
  const look = () =>
    agentsApi
      .steps(most)
      .then((s) => ((steps = s.steps), (older = s.more)))
      .catch((e) => (error = String(e)));
  function showOlder() {
    most += 50;
    look();
  }
  onMount(() => {
    look();
    const listening = onAgentStep(look);
    return () => listening.then((stop) => stop());
  });
  /** When it was, and to what. */
  function about(s: AgentStep): string {
    const named = s.subjects.map((t) => t || "(no subject)").join(", ");
    const more = s.things - s.subjects.length;
    const left = s.kept ? `. ${s.kept} had changed since and stayed as ${s.kept === 1 ? "it was" : "they were"}` : "";
    return `${recentTime(s.at)}: ${named}${more > 0 ? ` and ${more} more` : ""}${left}`;
  }
  let undoing = $state(false);
  async function undo(id: number) {
    undoing = true;
    await mail.undoAgentStep(id);
    await look();
    undoing = false;
  }

  const hint = (a: Agents["accounts"][number]) =>
    !a.connected ? `${KINDS[a.kind]} on this PC, from before it was disconnected` : a.shared ? "Mail and drafts in a shared mailbox" : KINDS[a.kind];
  const KINDS = { mail: "Mail, drafts and contacts", teams: "Teams chats", whatsapp: "WhatsApp chats", signal: "Signal chats" };
  const program = $derived(agents?.program ?? null);
  // The path as it is: how it's quoted is up to the shell the agent uses.
  const tell = $derived.by(() => {
    if (!program) return "";
    if (program.onPath) return "Use peetmail-cli to work with my mail. Run `peetmail-cli skill` first.";
    return `Use the program at ${program.path} to work with my mail. Run it with \`skill\` first.${program.data ? ` Give it --data ${program.data} each time.` : ""}`;
  });

  let copied = $state(false);
  async function copy() {
    await navigator.clipboard.writeText(tell);
    copied = true;
    setTimeout(() => (copied = false), 1500);
  }

  const button = "rounded-md border border-ink-700 px-3 py-1.5 text-sm text-ink-300 hover:text-ink-100 disabled:opacity-50";
  const box = "size-4 accent-accent disabled:opacity-50";
</script>

<div class="space-y-7" data-testid="agents" data-on={agents?.on ?? null}>
  {#if error}
    <p data-testid="agents-error" class="rounded-md border border-danger/40 bg-danger-surface px-3 py-2 text-sm text-danger select-text">{error}</p>
  {/if}
  {#if agents}
    {#if agents.problem}
      <p data-testid="agents-problem" class="rounded-md border border-danger/40 bg-danger-surface px-3 py-2 text-sm text-danger select-text">{agents.problem}</p>
    {/if}
    <SettingsCard>
      <SettingRow label="Let agents use PeetMail" hint="Programs on this PC that run as you can then ask PeetMail for the mail and chats you tick. They can't send anything by themselves.">
        <input type="checkbox" aria-label="Let agents use PeetMail" data-testid="agents-on" checked={agents.on} disabled={busy} onchange={(e) => flip(e.currentTarget, agentsApi.set, () => !!agents?.on)} class={box} />
      </SettingRow>
      {#if agents.on}
        <SettingRow label="Let them sort your mail and write drafts" hint="Archive, snooze, move, label, flag, mark as read and delete, write drafts, and put chats in Done. PeetMail doesn't ask you each time. You can undo what they did below. They can also ask you to send a draft or a chat message, or to mark a chat as read. Only you can say yes to that.">
          <input type="checkbox" aria-label="Let agents sort your mail and write drafts" data-testid="agents-changes" checked={agents.changes} disabled={busy} onchange={(e) => flip(e.currentTarget, agentsApi.change, () => !!agents?.changes)} class={box} />
        </SettingRow>
      {/if}
      <SettingRow label="How it works" hint="What to tell your agent, and what this doesn't protect you from.">
        <button type="button" data-testid="agents-help" onclick={() => mail.openHelp("agents")} class={button}>Read more</button>
      </SettingRow>
    </SettingsCard>

    {#if agents.on}
      <SettingsCard
        title="Which accounts"
        description="Whatever an agent reads also goes to the company that runs its model, such as Anthropic or OpenAI. Tick only what you'd show them. For a work account or a shared mailbox, that may not be yours alone to decide."
      >
        {#each agents.accounts as a (a.id)}
          <SettingRow label={a.name} hint={hint(a)}>
            <input type="checkbox" aria-label="{a.name}: {KINDS[a.kind]}" data-testid="agents-account" data-id={a.id} checked={a.ticked} disabled={busy} onchange={(e) => flip(e.currentTarget, (on) => agentsApi.tick(a.id, on), () => !!agents?.accounts.some((b) => b.id === a.id && b.ticked))} class={box} />
          </SettingRow>
        {:else}
          {#if !agents.problem}<SettingRow label="Add an account first." />{/if}
        {/each}
      </SettingsCard>

      {@render connecting()}
    {/if}

    {#if steps.length}
      <SettingsCard title="What agents changed" description="The last 30 days. Undo leaves alone what has been changed again since." testid="agents-steps">
        {#each steps as s (s.id)}
          <SettingRow label={s.label} hint={about(s)}>
            {#if s.undone}
              <span data-testid="agents-step-undone" class="text-sm text-ink-500">Undone</span>
            {:else}
              <button type="button" data-testid="agents-step-undo" data-id={s.id} disabled={undoing} aria-label="Undo: {s.label}" onclick={() => undo(s.id)} class={button}>Undo</button>
            {/if}
          </SettingRow>
        {/each}
        {#if older}
          <SettingRow label="There are older ones">
            <button type="button" data-testid="agents-steps-older" onclick={showOlder} class={button}>Show more</button>
          </SettingRow>
        {/if}
      </SettingsCard>
    {/if}
  {:else if !error}
    <p class="text-sm text-ink-500">Loading…</p>
  {/if}
</div>

{#snippet connecting()}
  {#if program}
    <SettingsCard title="Connecting an agent" testid="agents-program">
      {#if program.state === "ready"}
        <SettingRow label="Tell your agent" hint={tell}>
          <button type="button" data-testid="agents-copy" onclick={copy} class={button}>{copied ? "Copied" : "Copy"}</button>
        </SettingRow>
        <SettingRow
          label="peetmail-cli"
          hint={program.onPath && platform === "windows"
            ? `The program agents use. Terminals that were already open don't know it yet. It's at ${program.path}`
            : `The program agents use. It's at ${program.path}`}
        />
      {:else if program.state === "inTheWay"}
        <SettingRow label="Another peetmail-cli is in the way" hint="PeetMail didn't put it there, so it's left alone. Agents that have PeetMail's own program can still read what's ticked. The others can once you move this one away, and turn agents off and on again. It's at {program.path}" />
      {:else}
        <SettingRow label="peetmail-cli couldn't be put in place" hint="{program.problem} ({program.path})">
          <button type="button" data-testid="agents-retry" disabled={busy} onclick={() => act(agentsApi.status)} class={button}>Try again</button>
        </SettingRow>
      {/if}
    </SettingsCard>
  {/if}
{/snippet}
