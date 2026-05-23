<script lang="ts">
  import { app, fetchGithubAccounts } from '$lib/stores/app.svelte';
  import { sendSocketMessage } from '$lib/stores/ws.svelte';
  import { crossfade } from 'svelte/transition';
  import { quintOut } from 'svelte/easing';

  const [send, receive] = crossfade({
    duration: 600,
    easing: quintOut
  });

  let loading = $state(false);

  function close() {
    app.githubDeviceCode = null;
    app.githubAuthError = null;
  }

  function retry() {
    app.githubAuthError = null;
    sendSocketMessage({ type: 'github_connect' });
  }

  function handleCopy() {
    if (app.githubDeviceCode?.user_code) {
      navigator.clipboard.writeText(app.githubDeviceCode.user_code);
    }
  }

  $effect(() => {
    if (!app.githubDeviceCode) return;
  });
</script>

{#if app.githubDeviceCode || app.githubAuthError}
  <div class="fixed inset-0 z-[100] flex items-center justify-center p-4 bg-black/60 backdrop-blur-sm" transition:receive={{key: 'modal'}}>
    <div class="bg-[#1e1e1e] border border-white/10 rounded-2xl w-full max-w-md shadow-2xl overflow-hidden">
      {#if app.githubAuthError}
        <div class="gh-error">
          <div class="gh-error-title">GitHub auth failed</div>
          <div class="gh-error-msg">{app.githubAuthError}</div>
          <button class="gh-retry-btn" onclick={retry}>Try again</button>
        </div>
      {:else if app.githubDeviceCode}
        <div class="px-6 py-5 border-b border-white/5 flex items-center justify-between">
          <h3 class="text-lg font-medium text-white flex items-center gap-2">
            <svg class="w-5 h-5 opacity-70" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2">
              <path d="M9 19c-5 1.5-5-2.5-7-3m14 6v-3.87a3.37 3.37 0 0 0-.94-2.61c3.14-.35 6.44-1.54 6.44-7A5.44 5.44 0 0 0 20 4.77 5.07 5.07 0 0 0 19.91 1S18.73.65 16 2.48a13.38 13.38 0 0 0-7 0C6.27.65 5.09 1 5.09 1A5.07 5.07 0 0 0 5 4.77a5.44 5.44 0 0 0-1.5 3.78c0 5.42 3.3 6.61 6.44 7A3.37 3.37 0 0 0 9 18.13V22"></path>
            </svg>
            Conectar GitHub
          </h3>
          <button onclick={close} class="p-1 rounded-lg hover:bg-white/5 text-white/40 hover:text-white transition-colors">
            <svg class="w-5 h-5" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2">
              <path d="M18 6L6 18M6 6l12 12"></path>
            </svg>
          </button>
        </div>

        <div class="p-6 space-y-6">
          <div class="text-sm text-white/60 leading-relaxed">
            Para autorizar a <span class="text-white font-medium">Blazer</span> a acceder a tus repositorios públicos y privados, introduce este código en GitHub:
          </div>

          <div class="flex flex-col items-center gap-4 py-2">
            <div class="bg-black/40 border border-white/5 rounded-xl px-8 py-4 flex items-center gap-4 group">
              <span class="text-3xl font-mono font-bold tracking-[0.2em] text-[#a78bfa]">
                {app.githubDeviceCode.user_code}
              </span>
              <button 
                onclick={handleCopy}
                class="p-2 rounded-lg bg-white/5 text-white/60 opacity-0 group-hover:opacity-100 transition-all hover:bg-white/10 hover:text-white"
              >
                <svg class="w-4 h-4" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2">
                  <rect x="9" y="9" width="13" height="13" rx="2" ry="2"></rect>
                  <path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"></path>
                </svg>
              </button>
            </div>

            <a 
              href={app.githubDeviceCode.verification_uri} 
              target="_blank"
              class="w-full py-3 px-4 bg-[#a78bfa] hover:bg-[#c4b5fd] text-black font-semibold rounded-xl transition-all shadow-lg shadow-purple-500/10 flex items-center justify-center gap-2"
            >
              Abrir GitHub
              <svg class="w-4 h-4" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5">
                <path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"></path>
                <polyline points="15 3 21 3 21 9"></polyline>
                <line x1="10" y1="14" x2="21" y2="3"></line>
              </svg>
            </a>
          </div>

          <div class="flex items-center gap-3 p-4 bg-white/5 rounded-xl border border-white/5">
            <div class="w-2 h-2 rounded-full bg-purple-400 animate-pulse"></div>
            <span class="text-xs text-white/50">Esperando autorización del usuario...</span>
          </div>
        </div>
        
        <div class="px-6 py-4 bg-white/[0.02] text-[10px] text-white/20 uppercase tracking-widest text-center">
          Expira en {Math.floor(app.githubDeviceCode.expires_in / 60)} minutos
        </div>
      {/if}
    </div>
  </div>
{/if}

<style>
  .backdrop-blur-sm {
    backdrop-filter: blur(8px);
    -webkit-backdrop-filter: blur(8px);
  }
  .gh-error { display: flex; flex-direction: column; gap: 10px; align-items: center; text-align: center; padding: 40px 24px; }
  .gh-error-title { font-size: 15px; font-weight: 600; color: #f87171; }
  .gh-error-msg { font-size: 12.5px; color: var(--text-3); max-width: 280px; }
  .gh-retry-btn {
    padding: 7px 18px; border-radius: var(--r-sm);
    background: var(--surface-2); border: 1px solid var(--border-2);
    color: var(--text); font-size: 13px; cursor: pointer; font-family: inherit;
  }
  .gh-retry-btn:hover { background: var(--surface-3); }
</style>
