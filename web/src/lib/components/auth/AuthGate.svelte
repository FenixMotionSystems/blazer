<script lang="ts">
  import Icon from '$lib/components/ui/Icon.svelte';
  import { app } from '$lib/stores/app.svelte';
  import { conn, effectiveServerUrl } from '$lib/stores/connection.svelte';
  import { auth, login, setupAdmin } from '$lib/stores/auth.svelte';

  const isSetup = $derived(auth.gate === 'setup');
  const es = $derived(app.locale !== 'en');

  let username = $state('');
  let password = $state('');
  let confirm = $state('');
  let showPassword = $state(false);

  const t = $derived({
    title: isSetup
      ? (es ? 'Crear cuenta admin' : 'Create admin account')
      : (es ? 'Iniciar sesión' : 'Sign in'),
    subtitle: isSetup
      ? (es
          ? 'Este servidor aún no tiene cuenta. Crea la cuenta de administrador para empezar.'
          : 'This server has no account yet. Create the admin account to get started.')
      : (es ? 'Entra con tu cuenta del servidor.' : 'Log in with your server account.'),
    username: es ? 'Usuario' : 'Username',
    password: es ? 'Contraseña' : 'Password',
    confirm: es ? 'Repetir contraseña' : 'Confirm password',
    submit: isSetup
      ? (es ? 'Crear cuenta' : 'Create account')
      : (es ? 'Entrar' : 'Sign in'),
    server: es ? 'Servidor' : 'Server',
  });

  const mismatch = $derived(isSetup && confirm.length > 0 && password !== confirm);
  const canSubmit = $derived(
    username.trim().length > 0 &&
    password.length > 0 &&
    !auth.busy &&
    (!isSetup || (password === confirm && password.length >= 8))
  );

  async function submit(e: Event) {
    e.preventDefault();
    if (!canSubmit) return;
    try {
      if (isSetup) {
        await setupAdmin(username.trim(), password);
      } else {
        await login(username.trim(), password);
      }
      password = '';
      confirm = '';
    } catch {
      // auth.error is already set by the store; keep the form for a retry.
    }
  }
</script>

<div class="gate">
  <form class="card" onsubmit={submit}>
    <div class="brand">Blazer</div>
    <h1 class="title">{t.title}</h1>
    <p class="subtitle">{t.subtitle}</p>

    <label class="field">
      <span class="flabel">{t.username}</span>
      <!-- svelte-ignore a11y_autofocus -->
      <input
        class="finput"
        autocomplete="username"
        autofocus
        bind:value={username}
        disabled={auth.busy}
      />
    </label>

    <label class="field">
      <span class="flabel">{t.password}</span>
      <div class="pw-wrap">
        <input
          class="finput"
          type={showPassword ? 'text' : 'password'}
          autocomplete={isSetup ? 'new-password' : 'current-password'}
          bind:value={password}
          disabled={auth.busy}
        />
        <button
          type="button"
          class="pw-toggle"
          onclick={() => (showPassword = !showPassword)}
          aria-label={showPassword ? (es ? 'Ocultar' : 'Hide') : (es ? 'Mostrar' : 'Show')}
          tabindex="-1"
        ><Icon name={showPassword ? 'eye-off' : 'eye'} size={16} /></button>
      </div>
    </label>

    {#if isSetup}
      <label class="field">
        <span class="flabel">{t.confirm}</span>
        <input
          class="finput"
          type={showPassword ? 'text' : 'password'}
          autocomplete="new-password"
          bind:value={confirm}
          disabled={auth.busy}
        />
      </label>
      <div class="hint" class:bad={mismatch}>
        {#if mismatch}
          {es ? 'Las contraseñas no coinciden.' : 'Passwords do not match.'}
        {:else}
          {es ? 'Mínimo 8 caracteres.' : 'At least 8 characters.'}
        {/if}
      </div>
    {/if}

    {#if auth.error}
      <div class="error">{auth.error}</div>
    {/if}

    <button class="submit" type="submit" disabled={!canSubmit}>
      {auth.busy ? '…' : t.submit}
    </button>

    <div class="server">{t.server}: <code>{effectiveServerUrl()}</code></div>
  </form>
</div>

<style>
  .gate {
    position: fixed; inset: 0;
    display: flex; align-items: center; justify-content: center;
    background: var(--bg); padding: 24px; z-index: 50;
  }
  .card {
    width: 100%; max-width: 360px;
    display: flex; flex-direction: column; gap: 12px;
    background: var(--surface); border: 1px solid var(--border);
    border-radius: 14px; padding: 28px 26px;
    box-shadow: 0 12px 40px rgba(0, 0, 0, 0.25);
  }
  .brand {
    font-size: 13px; font-weight: 700; letter-spacing: 0.04em;
    color: var(--accent);
  }
  .title { font-size: 18px; font-weight: 600; color: var(--text); margin: 0; }
  .subtitle { font-size: 12.5px; color: var(--text-3); line-height: 1.5; margin: 0 0 4px; }
  .field { display: flex; flex-direction: column; gap: 5px; }
  .flabel { font-size: 11.5px; color: var(--text-2); font-weight: 500; }
  .finput {
    background: var(--bg); border: 1px solid var(--border-2);
    color: var(--text); padding: 9px 11px; border-radius: 8px;
    font-size: 13px; font-family: inherit; outline: none;
    transition: border-color 0.2s, box-shadow 0.2s;
  }
  .finput:focus {
    border-color: color-mix(in srgb, var(--accent) 50%, transparent);
    box-shadow: 0 0 0 2px color-mix(in srgb, var(--accent) 6%, transparent);
  }
  .finput:disabled { opacity: 0.6; }
  .pw-wrap { position: relative; display: flex; }
  .pw-wrap .finput { flex: 1; padding-right: 38px; }
  .pw-toggle {
    position: absolute; right: 6px; top: 50%; transform: translateY(-50%);
    background: transparent; border: none; cursor: pointer; padding: 4px;
    font-size: 14px; line-height: 1; opacity: 0.7;
  }
  .pw-toggle:hover { opacity: 1; }
  .hint { font-size: 11px; color: var(--text-3); }
  .hint.bad { color: var(--red); }
  .error {
    font-size: 12px; color: var(--red);
    background: rgba(248, 113, 113, 0.1);
    border: 1px solid rgba(248, 113, 113, 0.3);
    border-radius: 8px; padding: 8px 10px;
  }
  .submit {
    margin-top: 4px; padding: 10px 14px; border-radius: 8px;
    border: 1px solid var(--accent); background: var(--accent);
    color: #fff; font-size: 13px; font-weight: 600; cursor: pointer;
    font-family: inherit; transition: opacity 0.15s, transform 0.15s;
  }
  .submit:hover:not(:disabled) { transform: translateY(-1px); }
  .submit:disabled { opacity: 0.45; cursor: default; }
  .server { font-size: 11px; color: var(--text-3); margin-top: 4px; }
  .server code { color: var(--text-2); }
</style>
