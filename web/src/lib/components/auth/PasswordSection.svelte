<script lang="ts">
  // Ajustes → Account → Contraseña.
  //
  // The store is the only way in and a store Blazer cannot read stops the
  // server from starting, so a password nobody can change is one nobody can
  // recover without deleting the file. This card changes it with the current
  // one in hand, and says why it refused — in the reader's language, from the
  // server's `code`, never by showing its English sentence.
  //
  // It lives beside the auth gate because of what it is: a credential screen.
  // Password managers get to see it (`autocomplete` says which password each
  // field is), unlike every key and token field in Settings, which opt out.
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import { changePassword } from '$lib/stores/auth.svelte';

  const copy = $derived(copyFor(app.locale));

  let current = $state('');
  let fresh = $state('');
  let repeated = $state('');
  let busy = $state(false);
  let error = $state('');
  let done = $state(false);

  /** What the server's `code` means in this language. An unknown code is the
   *  server's own sentence, which is the only thing left to say. */
  function refusalText(code: string | null, fallback: string): string {
    switch (code) {
      case 'wrong_current_password':
        return copy.currentPasswordWrong;
      case 'password_too_short':
        return copy.passwordTooShort;
      case 'password_not_hashed':
        return copy.passwordNotHashed;
      default:
        return fallback;
    }
  }

  async function submit() {
    if (busy) return;
    error = '';
    done = false;
    // The eight characters are the server's rule; saying it here too means the
    // answer arrives while the person is still looking at the field. The repeat
    // is this client's: a typo in a field nobody can recover would lock the
    // account out.
    if (fresh.length < 8) {
      error = copy.passwordTooShort;
      return;
    }
    if (fresh !== repeated) {
      error = copy.passwordMismatch;
      return;
    }
    busy = true;
    try {
      await changePassword(current, fresh);
      current = '';
      fresh = '';
      repeated = '';
      done = true;
    } catch (e) {
      const failure = e as Error & { code?: string | null };
      error = refusalText(failure.code ?? null, failure.message);
    } finally {
      busy = false;
    }
  }
</script>

<section class="card">
  <div class="card-label">{copy.passwordTitle}</div>
  <p class="hint-box">{copy.passwordIntro}</p>

  <div class="field">
    <label class="flabel" for="current-password">{copy.currentPassword}</label>
    <input
      id="current-password"
      name="current-password"
      class="finput"
      type="password"
      autocomplete="current-password"
      bind:value={current}
    />
  </div>

  <div class="field">
    <label class="flabel" for="new-password">{copy.newPassword}</label>
    <input
      id="new-password"
      name="new-password"
      class="finput"
      type="password"
      autocomplete="new-password"
      bind:value={fresh}
    />
  </div>

  <div class="field">
    <label class="flabel" for="repeat-password">{copy.newPasswordRepeat}</label>
    <div class="input-row">
      <input
        id="repeat-password"
        name="repeat-password"
        class="finput"
        type="password"
        autocomplete="new-password"
        bind:value={repeated}
      />
      <button class="test-btn" type="button" onclick={submit} disabled={busy}>
        {busy ? '…' : copy.changePassword}
      </button>
    </div>
  </div>

  {#if error}
    <div class="conn-status s-err">{error}</div>
  {:else if done}
    <div class="conn-status s-ok">{copy.passwordChanged}</div>
  {/if}
</section>

