<script lang="ts">
  import { app } from '$lib/stores/app.svelte';
  import { sendSocketMessage } from '$lib/stores/ws.svelte';
  import { crossfade } from 'svelte/transition';
  import { quintOut } from 'svelte/easing';
  import { copyFor } from '$lib/i18n';

  const [send, receive] = crossfade({
    duration: 300,
    easing: quintOut
  });

  const copy = $derived(copyFor(app.locale));

  function close() {
    app.githubDeviceCode = null;
    app.githubAuthError = null;
  }

  function retry() {
    app.githubAuthError = null;
    sendSocketMessage({ type: 'github_connect' });
  }

  let copied = $state(false);

  function handleCopy() {
    const code = app.githubDeviceCode?.user_code;
    if (!code) return;

    if (navigator.clipboard?.writeText) {
      navigator.clipboard.writeText(code).then(() => flashCopied()).catch(() => fallbackCopy(code));
    } else {
      fallbackCopy(code);
    }
  }

  function fallbackCopy(text: string) {
    const ta = document.createElement('textarea');
    ta.value = text;
    ta.style.position = 'fixed';
    ta.style.opacity = '0';
    document.body.appendChild(ta);
    ta.select();
    try { document.execCommand('copy'); flashCopied(); } catch { /* noop */ }
    document.body.removeChild(ta);
  }

  function flashCopied() {
    copied = true;
    setTimeout(() => copied = false, 1800);
  }
</script>

{#if app.githubDeviceCode || app.githubAuthError}
  <!-- svelte-ignore a11y_click_events_have_key_events a11y_no_static_element_interactions -->
  <div class="gh-modal-overlay" transition:receive={{key: 'modal'}} onclick={close}>
    <div class="gh-modal-content" onclick={(e) => e.stopPropagation()}>
      {#if app.githubAuthError}
        <div class="gh-error">
          <div class="gh-error-icon">✕</div>
          <div class="gh-error-title">{copy.githubAuthFailedTitle}</div>
          <div class="gh-error-msg">{app.githubAuthError}</div>
          <button class="gh-retry-btn" onclick={retry}>{copy.tryAgain}</button>
        </div>
      {:else if app.githubDeviceCode}
        <div class="gh-modal-header">
          <h3 class="gh-modal-title">
            <svg class="gh-modal-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2">
              <path d="M9 19c-5 1.5-5-2.5-7-3m14 6v-3.87a3.37 3.37 0 0 0-.94-2.61c3.14-.35 6.44-1.54 6.44-7A5.44 5.44 0 0 0 20 4.77 5.07 5.07 0 0 0 19.91 1S18.73.65 16 2.48a13.38 13.38 0 0 0-7 0C6.27.65 5.09 1 5.09 1A5.07 5.07 0 0 0 5 4.77a5.44 5.44 0 0 0-1.5 3.78c0 5.42 3.3 6.61 6.44 7A3.37 3.37 0 0 0 9 18.13V22"></path>
            </svg>
            {copy.connectGithub}
          </h3>
          <button onclick={close} class="gh-modal-close" aria-label="Close modal">×</button>
        </div>

        <div class="gh-modal-body">
          <div class="gh-modal-desc">
            {copy.githubAuthInstructions}
          </div>

          <div class="gh-code-section">
            <div class="gh-code-box">
              <span class="gh-code-text">
                {app.githubDeviceCode.user_code}
              </span>
              <button 
                onclick={handleCopy}
                class="gh-copy-btn"
                class:gh-copy-ok={copied}
                title={copied ? '✓ Copiado' : 'Copiar código'}
              >
                {#if copied}
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" style="width:15px;height:15px;color:var(--green)">
                    <polyline points="20 6 9 17 4 12"></polyline>
                  </svg>
                {:else}
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" style="width:15px;height:15px;">
                    <rect x="9" y="9" width="13" height="13" rx="2" ry="2"></rect>
                    <path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"></path>
                  </svg>
                {/if}
              </button>
            </div>

            <a 
              href={app.githubDeviceCode.verification_uri} 
              target="_blank"
              class="gh-open-btn"
            >
              {copy.openGithub}
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" style="width:14px;height:14px;">
                <path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"></path>
                <polyline points="15 3 21 3 21 9"></polyline>
                <line x1="10" y1="14" x2="21" y2="3"></line>
              </svg>
            </a>
          </div>

          <div class="gh-waiting-box">
            <div class="gh-waiting-dot"></div>
            <span class="gh-waiting-text">{copy.waitingGithubAuth}</span>
          </div>
        </div>
        
        <div class="gh-modal-footer">
          {copy.expiresIn} {Math.floor(app.githubDeviceCode.expires_in / 60)} {copy.minutes}
        </div>
      {/if}
    </div>
  </div>
{/if}

<style>
  .gh-modal-overlay {
    position: fixed;
    inset: 0;
    z-index: 10000;
    background: rgba(10, 10, 12, 0.75);
    backdrop-filter: blur(12px);
    -webkit-backdrop-filter: blur(12px);
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 16px;
    animation: fade-in 0.2s cubic-bezier(0.16, 1, 0.3, 1);
  }

  .gh-modal-content {
    width: 100%;
    max-width: 440px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 20px;
    box-shadow: 
      0 24px 80px rgba(0,0,0,0.65), 
      inset 0 1px 0 rgba(255,255,255,0.05);
    overflow: hidden;
    animation: scale-pop 0.25s cubic-bezier(0.16, 1, 0.3, 1);
  }

  .gh-modal-header > * { min-width: 0; }
  .gh-modal-close { flex-shrink: 0; }
  .gh-modal-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 18px 24px;
    border-bottom: 1px solid var(--border-2);
  }

  .gh-modal-title {
    font-size: 16.5px;
    font-weight: 600;
    color: var(--text);
    display: flex;
    align-items: center;
    gap: 10px;
    margin: 0;
  }

  .gh-modal-icon {
    width: 18px;
    height: 18px;
    opacity: 0.85;
    color: var(--accent);
  }

  .gh-modal-close {
    background: transparent;
    border: none;
    font-size: 26px;
    line-height: 1;
    cursor: pointer;
    color: var(--text-3);
    padding: 4px;
    border-radius: 8px;
    transition: all 0.15s ease;
    display: flex;
    align-items: center;
    justify-content: center;
  }

  .gh-modal-close:hover {
    color: var(--text);
    background: rgba(255,255,255,0.04);
  }

  .gh-modal-body {
    padding: 24px;
    display: flex;
    flex-direction: column;
    gap: 20px;
  }

  .gh-modal-desc {
    font-size: 13.5px;
    color: var(--text-2);
    line-height: 1.6;
  }

  .gh-code-section {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 14px;
    margin: 8px 0;
  }

  .gh-code-box {
    background: rgba(0, 0, 0, 0.25);
    border: 1px solid var(--border-2);
    border-radius: 14px;
    padding: 12px 24px;
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 12px;
    transition: border-color 0.2s;
  }

  .gh-code-box:hover {
    border-color: color-mix(in srgb, var(--accent) 25%, transparent);
  }

  .gh-code-text {
    font-family: var(--font-mono, monospace);
    font-size: 26px;
    font-weight: 700;
    letter-spacing: 0.15em;
    color: var(--accent);
    padding-left: 0.15em;
  }

  .gh-copy-btn {
    border: none;
    background: rgba(255,255,255,0.03);
    border-radius: 8px;
    padding: 6px;
    cursor: pointer;
    color: var(--text-3);
    display: flex;
    align-items: center;
    justify-content: center;
    transition: all 0.15s;
  }

  .gh-copy-btn:hover {
    color: var(--text);
    background: rgba(255,255,255,0.08);
    transform: scale(1.05);
  }

  .gh-copy-ok {
    color: var(--green) !important;
    background: rgba(74,222,128,0.08) !important;
  }

  .gh-open-btn {
    width: 100%;
    padding: 12px 16px;
    background: var(--accent);
    color: #fff !important;
    text-decoration: none !important;
    font-size: 14px;
    font-weight: 600;
    border-radius: 12px;
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 8px;
    cursor: pointer;
    box-shadow: 0 4px 14px color-mix(in srgb, var(--accent) 25%, transparent);
    transition: all 0.2s ease;
  }

  .gh-open-btn:hover {
    opacity: 0.9;
    transform: translateY(-1.5px);
    box-shadow: 0 6px 20px color-mix(in srgb, var(--accent) 35%, transparent);
  }

  .gh-open-btn:active {
    transform: translateY(0);
  }

  .gh-waiting-box {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 12px 16px;
    background: rgba(255,255,255,0.02);
    border: 1px solid var(--border-2);
    border-radius: 12px;
  }

  .gh-waiting-dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--accent);
    box-shadow: 0 0 8px var(--accent);
    animation: glow-pulse 1.8s infinite ease-in-out;
  }

  .gh-waiting-text {
    font-size: 12px;
    color: var(--text-3);
  }

  .gh-modal-footer {
    padding: 12px 24px;
    background: rgba(255,255,255,0.01);
    border-top: 1px solid var(--border-2);
    font-size: 10.5px;
    text-transform: uppercase;
    letter-spacing: 0.1em;
    color: var(--text-3);
    text-align: center;
  }

  /* Error state styling */
  .gh-error {
    display: flex;
    flex-direction: column;
    align-items: center;
    text-align: center;
    padding: 36px 24px;
    gap: 14px;
  }

  .gh-error-icon {
    width: 48px;
    height: 48px;
    border-radius: 50%;
    background: rgba(248,113,113,0.1);
    color: var(--red);
    border: 1px solid rgba(248,113,113,0.2);
    display: flex;
    align-items: center;
    justify-content: center;
    font-size: 22px;
    font-weight: 700;
  }

  .gh-error-title {
    font-size: 16px;
    font-weight: 600;
    color: var(--red);
  }

  .gh-error-msg {
    font-size: 13px;
    color: var(--text-3);
    max-width: 280px;
    line-height: 1.5;
  }

  .gh-retry-btn {
    padding: 8px 20px;
    border-radius: 10px;
    background: var(--surface-2);
    border: 1px solid var(--border-2);
    color: var(--text);
    font-size: 13px;
    font-weight: 600;
    cursor: pointer;
    font-family: inherit;
    transition: all 0.15s;
  }

  .gh-retry-btn:hover {
    background: var(--surface-3);
    border-color: rgba(255,255,255,0.15);
  }

  @keyframes glow-pulse {
    0%, 100% { opacity: 0.5; transform: scale(0.9); }
    50% { opacity: 1; transform: scale(1.15); }
  }

  @keyframes fade-in {
    from { opacity: 0; }
    to { opacity: 1; }
  }
</style>
