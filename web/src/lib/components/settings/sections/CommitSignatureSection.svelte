<script lang="ts">
  // The commit-signature switch — the web's twin of the TUI's
  // `/tools coauthor`. Off means a coder job's commits carry no
  // `Co-Authored-By` trailer at all; Blazer still authors them.
  import { onMount } from 'svelte';
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import {
    settingsData,
    fetchCoauthorSetting,
    setCoauthor,
  } from '$lib/stores/settingsData.svelte';

  const copy = $derived(copyFor(app.locale));

  onMount(() => {
    if (!settingsData.coauthorFetched) void fetchCoauthorSetting();
  });

  let el = $state<HTMLInputElement | null>(null);

  async function toggle(next: boolean): Promise<void> {
    await setCoauthor(next);
    // The box flips in the DOM before the request answers, and `checked={…}`
    // does not re-render on an unchanged expression: put it back by hand when
    // the server kept the old value or the write failed.
    if (el && el.checked !== settingsData.coauthor) el.checked = settingsData.coauthor;
  }
</script>

<section class="card">
  <div class="card-label">{copy.coauthorTitle}</div>
  <p class="hint-box" style="margin:0">{copy.coauthorIntro}</p>

  <div class="row">
    <input
      bind:this={el}
      type="checkbox"
      id="coauthor-switch"
      checked={settingsData.coauthor}
      disabled={settingsData.coauthorBusy}
      onchange={(event) => toggle(event.currentTarget.checked)}
    />
    <label for="coauthor-switch">
      {settingsData.coauthor ? copy.coauthorOn : copy.coauthorOff}
    </label>
  </div>

  {#if settingsData.coauthorError}
    <p class="err">{copy.coauthorError}: {settingsData.coauthorError}</p>
  {/if}
</section>

<style>
  .row {
    display: flex;
    align-items: center;
    gap: 10px;
    margin-top: 10px;
  }
  label {
    cursor: pointer;
  }
  .err {
    color: var(--red);
    margin: 8px 0 0;
    font-size: 0.9em;
  }
</style>
