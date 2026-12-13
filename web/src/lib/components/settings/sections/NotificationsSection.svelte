<script lang="ts">
  import { onMount } from 'svelte';
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import {
    currentPushSupport,
    loadNotifySettings,
    notifyState,
    refreshNotificationPermission,
    sendTestNotice,
    setLongTaskSeconds,
    setNotificationsEnabled,
    setNotifyBox,
  } from '$lib/stores/notifications.svelte';
  import type { PushSupport } from '$lib/notifications';

  const copy = $derived(copyFor(app.locale));
  let support = $state<PushSupport>('supported');
  let threshold = $state(notifyState.settings.long_task_seconds);

  onMount(() => {
    refreshNotificationPermission();
    support = currentPushSupport();
    // The switch is the server's: Ajustes is where the answer it may have
    // changed on another device is read again.
    void loadNotifySettings().then(() => {
      threshold = notifyState.settings.long_task_seconds;
    });
  });

  const pushLine = $derived.by(() => {
    switch (support) {
      case 'insecure':
        return copy.notifyInsecure;
      case 'ios-needs-install':
        return copy.notifyIosNote;
      case 'supported':
        if (notifyState.push === 'on') return copy.notifyPushOn;
        if (notifyState.push === 'error') return copy.notifyPushError;
        return copy.notifyPushIdle;
      default:
        return copy.notifyPushOff;
    }
  });

  async function toggle(): Promise<void> {
    // The permission prompt only ever comes from this gesture. The track shows
    // whatever the store holds after the browser and the server have had their
    // say.
    await setNotificationsEnabled(!notifyState.enabled);
    support = currentPushSupport();
  }

  async function pick(box: 'coder' | 'long_tasks' | 'permissions', on: boolean): Promise<void> {
    await setNotifyBox(box, on);
  }

  async function commitThreshold(): Promise<void> {
    await setLongTaskSeconds(Number(threshold));
    threshold = notifyState.settings.long_task_seconds;
  }
</script>

<section class="card">
  <div class="card-label">{copy.notifySettingsTitle}</div>
  <p class="hint-box" style="margin:0">{copy.notifySettingsIntro}</p>

  {#if notifyState.permission === 'unsupported'}
    <p class="av-note">{copy.notifyUnsupported}</p>
  {:else}
    <div class="av-row">
      <button
        type="button"
        class="av-switch"
        role="switch"
        aria-checked={notifyState.enabled}
        aria-label={copy.notifySettingsTitle}
        disabled={notifyState.permission === 'denied'}
        onclick={toggle}
      >
        <span class="av-track" class:on={notifyState.enabled}><span class="av-knob"></span></span>
        <span class="av-state">{notifyState.enabled ? copy.notifyOn : copy.notifyOff}</span>
      </button>
      {#if notifyState.enabled}
        <button type="button" class="av-test" onclick={sendTestNotice}>{copy.notifyTest}</button>
      {/if}
      {#if notifyState.save === 'error'}
        <span class="av-save-failed">{copy.notifySaveFailed}</span>
      {/if}
    </div>

    {#if notifyState.settings.enabled}
      <div class="av-boxes">
        <div class="ab-label">{copy.notifyBoxesTitle}</div>
        <label class="av-box">
          <input
            type="checkbox"
            checked={notifyState.settings.coder}
            onchange={(event) => pick('coder', event.currentTarget.checked)}
          />
          <span>{copy.notifyBoxCoder}</span>
        </label>
        <label class="av-box">
          <input
            type="checkbox"
            checked={notifyState.settings.long_tasks}
            onchange={(event) => pick('long_tasks', event.currentTarget.checked)}
          />
          <span>{copy.notifyBoxLong}</span>
        </label>
        <label class="av-box">
          <input
            type="checkbox"
            checked={notifyState.settings.permissions}
            onchange={(event) => pick('permissions', event.currentTarget.checked)}
          />
          <span>{copy.notifyBoxPermissions}</span>
        </label>
        <label class="av-box av-threshold">
          <span>{copy.notifyLongThreshold}</span>
          <input
            type="number"
            min="10"
            step="10"
            bind:value={threshold}
            onchange={commitThreshold}
            aria-label={copy.notifyLongThreshold}
          />
          <span>s</span>
        </label>
        <p class="av-note">{copy.notifyQuietNote}</p>
      </div>
    {/if}

    {#if notifyState.permission === 'denied'}
      <p class="av-note av-blocked">{copy.notifyPermissionDenied}</p>
    {/if}
    <p class="av-note">{pushLine}</p>
  {/if}

  <p class="av-note">{copy.notifyIosNote}</p>
  <p class="av-note">{copy.notifyAndroidNote}</p>
</section>

<style>
  .av-row {
    display: flex;
    align-items: center;
    gap: 14px;
    flex-wrap: wrap;
    margin-top: 14px;
  }
  .av-switch {
    display: inline-flex;
    align-items: center;
    gap: 9px;
    cursor: pointer;
    user-select: none;
    background: transparent;
    border: none;
    padding: 0;
    font: inherit;
    color: inherit;
  }
  .av-switch:disabled { cursor: not-allowed; opacity: 0.6; }
  .av-track {
    position: relative;
    width: 38px;
    height: 21px;
    border-radius: 999px;
    background: var(--surface-3, var(--surface-2));
    border: 1px solid var(--border);
    transition: background 0.18s ease, border-color 0.18s ease;
    flex-shrink: 0;
  }
  .av-knob {
    position: absolute;
    top: 2px;
    left: 2px;
    width: 15px;
    height: 15px;
    border-radius: 50%;
    background: var(--text-3);
    transition: transform 0.18s ease, background 0.18s ease;
  }
  .av-track.on {
    background: color-mix(in srgb, var(--accent) 35%, transparent);
    border-color: color-mix(in srgb, var(--accent) 55%, transparent);
  }
  .av-track.on .av-knob {
    transform: translateX(17px);
    background: var(--accent);
  }
  .av-switch:focus-visible .av-track {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  .av-state { font-size: 13px; color: var(--text); }
  .av-test {
    font: inherit;
    font-size: 12.5px;
    padding: 5px 11px;
    border-radius: 7px;
    border: 1px solid var(--border);
    background: transparent;
    color: var(--text-2);
    cursor: pointer;
  }
  .av-test:hover { color: var(--text); border-color: var(--text-3); }
  .av-save-failed { font-size: 12px; color: var(--yellow); }
  .av-boxes {
    margin-top: 14px;
    padding: 12px 14px;
    border: 1px solid var(--border);
    border-radius: 9px;
    display: flex;
    flex-direction: column;
    gap: 9px;
  }
  .ab-label { font-size: 12px; color: var(--text-3); }
  .av-box {
    display: flex;
    align-items: center;
    gap: 9px;
    font-size: 13px;
    color: var(--text);
    cursor: pointer;
  }
  .av-box input[type='checkbox'] { accent-color: var(--accent); cursor: pointer; }
  .av-threshold { gap: 7px; }
  .av-threshold input {
    width: 68px;
    font: inherit;
    font-size: 13px;
    padding: 4px 7px;
    border-radius: 7px;
    border: 1px solid var(--border);
    background: transparent;
    color: var(--text);
  }
  .av-note {
    font-size: 12px;
    color: var(--text-3);
    margin: 10px 0 0;
    line-height: 1.45;
  }
  .av-blocked { color: var(--yellow); }
</style>
