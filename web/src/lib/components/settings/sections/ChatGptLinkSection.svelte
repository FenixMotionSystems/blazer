<script lang="ts">
  import { copyFor } from '$lib/i18n';
  import { copyText } from '$lib/clipboard';
  import { app } from '$lib/stores/app.svelte';
  import { effectiveServerUrl, conn } from '$lib/stores/connection.svelte';

  const copy = $derived(copyFor(app.locale));

  /** Mirrors the server's `LinkState` (chatgpt_auth.rs). No token ever appears
   *  in it — the account lives on the server and only the server ever holds a
   *  credential. This panel is a window onto a process that happens entirely
   *  back there. */
  type LinkState =
    | { state: 'none' }
    | { state: 'pending'; user_code: string; verification_uri: string; interval_secs: number }
    | { state: 'linked' }
    | { state: 'needs_push' }
    | { state: 'expired' }
    | { state: 'error'; message: string };

  let link = $state<LinkState>({ state: 'none' });
  let busy = $state(false);
  let error = $state('');
  let poll: ReturnType<typeof setTimeout> | null = null;
  let copied = $state(false);

  function headers(): Record<string, string> {
    const token = conn.config.apiToken?.trim();
    return token ? { authorization: `Bearer ${token}` } : {};
  }

  async function call(path: string, method: 'GET' | 'POST' | 'DELETE'): Promise<LinkState | null> {
    const base = effectiveServerUrl();
    if (!base) {
      error = copy.chatgptNoServer;
      return null;
    }
    try {
      const res = await fetch(`${base}${path}`, {
        method,
        headers: headers(),
        signal: AbortSignal.timeout(20000),
      });
      const body = (await res.json()) as LinkState;
      error = '';
      return body;
    } catch {
      error = copy.chatgptUnreachable;
      return null;
    }
  }

  /** Ask the server where the login stands. The server does the polling against
   *  OpenAI; this only asks it what happened, so closing the tab mid-approval
   *  never aborts a login. */
  async function refresh() {
    const next = await call('/api/auth/chatgpt/status', 'GET');
    if (next) link = next;
    schedule();
  }

  function schedule() {
    if (poll) clearTimeout(poll);
    // Only while something is actually in flight. A linked or idle panel does
    // not need to talk to the server every two seconds forever.
    if (link.state !== 'pending') return;
    poll = setTimeout(refresh, 2000);
  }

  async function startLink() {
    busy = true;
    const next = await call('/api/auth/chatgpt/start', 'POST');
    if (next) link = next;
    busy = false;
    schedule();
  }

  async function unlink() {
    busy = true;
    const next = await call('/api/auth/chatgpt', 'DELETE');
    if (next) link = next;
    busy = false;
  }

  /** The order that copies this laptop's official credential here.
   *
   *  Built from the address this page is already talking to, because the
   *  server does not know its own public URL. The server stamps its own
   *  machine id on arrival: the tokens travel, the machine does not. */
  const pushCommand = $derived.by(() => {
    const base = effectiveServerUrl();
    return base ? `blazer chatgpt push-login ${base}` : 'blazer chatgpt push-login <servidor>';
  });

  async function copyPush() {
    if (!(await copyText(pushCommand))) return;
    copied = true;
    setTimeout(() => (copied = false), 1500);
  }

  async function copyCode(code: string) {
    // If the copy is blocked, the code is still on screen to type by hand.
    if (!(await copyText(code))) return;
    copied = true;
    setTimeout(() => (copied = false), 1500);
  }

  $effect(() => {
    refresh();
    return () => {
      if (poll) clearTimeout(poll);
    };
  });
</script>

<section class="card">
  <header>
    <h3>{copy.chatgptTitle}</h3>
    <p class="hint">{copy.chatgptHint}</p>
    <p class="hint">{copy.chatgptPathHint}</p>
  </header>

  {#if error}
    <p class="err">{error}</p>
  {/if}

  {#if link.state === 'linked'}
    <div class="row">
      <span class="ok">● {copy.chatgptLinked}</span>
      <button class="ghost" onclick={unlink} disabled={busy}>{copy.chatgptUnlink}</button>
    </div>
  {:else if link.state === 'pending'}
    <!-- Bound here, inside the narrowed branch: a closure reading `link` widens
         it back to the whole union, because `link` is reactive state that could
         have changed by the time the click happens. -->
    {@const code = link.user_code}
    {@const uri = link.verification_uri}
    <div class="pending">
      <p>
        {copy.chatgptGoTo}
        <!-- A real link, not text to retype. `noopener` because this opens on
             a page that holds a login in progress. -->
        <a href={uri} target="_blank" rel="noopener noreferrer">{uri}</a>
      </p>
      <!-- Clicking copies. It always did, but a bare number with a tooltip
           gives no reason to try, so the affordance is now on screen. -->
      <button class="code" onclick={() => copyCode(code)} title={copy.chatgptCopyCode}>
        {code}
      </button>
      <p class="hint">{copied ? copy.copied : copy.chatgptClickToCopy}</p>
      <p class="hint">{copy.chatgptWaiting}</p>
      <!-- The one prerequisite nobody guesses: the issuer refuses device login
           until it is switched on per account, and says so on ITS page, after
           you have already left ours. -->
      <p class="hint">{copy.chatgptNeedsDeviceAuth}</p>
    </div>
  {:else if link.state === 'needs_push'}
    <!-- The official path's server case: the callback must be 127.0.0.1 on the
         machine with the browser, and this machine does not have one. So the
         login happens on the laptop and arrives over the authenticated channel
         the TUI already holds. -->
    <div class="pending">
      <p class="hint">{copy.chatgptNeedsPush}</p>
      <p class="hint">{copy.chatgptPushCommand}</p>
      <!-- The order is text; «Copiar» is the button beside it. The order used
           to be the button itself, which nobody tries without being told (13-12,
           lote 86's ficha, option 3: «un botón que copie la orden»). -->
      <div class="push-row">
        <code class="command">{pushCommand}</code>
        <button onclick={copyPush}>{copied ? copy.copied : copy.chatgptCopyCommand}</button>
      </div>
      <p class="hint">{copy.chatgptPushHint}</p>
    </div>
  {:else}
    <div class="row">
      {#if link.state === 'expired'}
        <span class="warn">{copy.chatgptExpired}</span>
      {:else if link.state === 'error'}
        <span class="err">{link.message}</span>
      {/if}
      <button onclick={startLink} disabled={busy}>{copy.chatgptLink}</button>
    </div>
  {/if}
</section>

<style>
  .card { border:1px solid var(--border); border-radius:10px; padding:1rem; display:flex; flex-direction:column; gap:.75rem; }
  header { display:flex; flex-direction:column; gap:.25rem; }
  h3 { margin:0; font-size:.95rem; }
  .hint { margin:0; font-size:.8rem; opacity:.7; }
  .row { display:flex; align-items:center; gap:.75rem; flex-wrap:wrap; }
  .pending { display:flex; flex-direction:column; align-items:center; gap:.5rem; text-align:center; }
  /* Big and monospaced: this is a code a human copies by eye onto another
     device, which is the whole reason the device flow exists. */
  .code { font-family:var(--mono, monospace); font-size:1.6rem; letter-spacing:.25em; padding:.5rem 1rem; border:1px dashed var(--border); border-radius:8px; background:transparent; color:inherit; cursor:pointer; }
  /* A shell order, read and copied through the button beside it. */
  .push-row { display:flex; align-items:center; gap:.5rem; flex-wrap:wrap; justify-content:center; }
  .command { font-family:var(--mono, monospace); font-size:.8rem; padding:.5rem .75rem; border:1px dashed var(--border); border-radius:8px; background:transparent; color:inherit; word-break:break-all; text-align:left; }
  .ok { color:var(--ok, #4ade80); font-size:.85rem; }
  .warn { color:var(--warn, #fbbf24); font-size:.85rem; }
  .err { color:var(--err, #f87171); font-size:.85rem; margin:0; }
  button { padding:.4rem .8rem; border-radius:6px; border:1px solid var(--border); background:var(--surface-2, transparent); color:inherit; cursor:pointer; }
  button:disabled { opacity:.5; cursor:default; }
  .ghost { background:transparent; }
</style>
