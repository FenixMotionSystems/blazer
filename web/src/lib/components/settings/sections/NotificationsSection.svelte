<script lang="ts">
  import { onMount } from 'svelte';
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import {
    currentPushSupport,
    notifyState,
    refreshNotificationPermission,
    sendTestNotice,
    setNotificationsEnabled,
  } from '$lib/stores/notifications.svelte';
  import type { PushSupport } from '$lib/notifications';

  const copy = $derived(copyFor(app.locale));
  let support = $state<PushSupport>('supported');

  onMount(() => {
    refreshNotificationPermission();
    support = currentPushSupport();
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
    // whatever the store holds after the browser has had its say.
    await setNotificationsEnabled(!notifyState.enabled);
    support = currentPushSupport();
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
    </div>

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
  .av-note {
    font-size: 12px;
    color: var(--text-3);
    margin: 10px 0 0;
    line-height: 1.45;
  }
  .av-blocked { color: var(--yellow); }
</style>
