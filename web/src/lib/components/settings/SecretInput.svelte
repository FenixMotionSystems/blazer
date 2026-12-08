<script lang="ts">
  // An API key field. Not `type="password"`: Chrome offers to save any password
  // field as a login whatever `autocomplete` says, and took the model name next
  // to it for the user name. A text field drawn masked is never offered.
  let {
    id,
    value = $bindable(''),
    placeholder = '',
    onkeydown,
  }: {
    id: string;
    value?: string;
    placeholder?: string;
    onkeydown?: (event: KeyboardEvent) => void;
  } = $props();
</script>

<input
  {id}
  class="finput secret-masked"
  type="text"
  autocomplete="off"
  autocapitalize="off"
  spellcheck="false"
  data-1p-ignore="true"
  data-lpignore="true"
  data-bwignore="true"
  data-protonpass-ignore="true"
  bind:value
  {placeholder}
  {onkeydown}
/>

<style>
  .secret-masked {
    -webkit-text-security: disc;
    text-security: disc;
  }
</style>
