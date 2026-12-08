<script lang="ts">
  /**
   * The audio an attachment opens, with the facts it actually has.
   *
   * Before 08-12 this was a prototype inside `Modal.svelte`: «Recorded · 12
   * seconds · 22kHz mono · Transcribed», a waveform drawn with `Math.sin` and a
   * transcript about Redis. None of it came from the file. What is painted here
   * comes from the attachment and from the player: duration is the `<audio>`
   * element's own measurement after `loadedmetadata`, and the transcript only
   * appears when there is a real one (the server does not transcribe
   * attachments yet — see `files.rs`, `audio_stored`).
   */
  import { app } from '$lib/stores/app.svelte';
  import { copyFor } from '$lib/i18n';
  import { audioMetaLines, transcriptText } from '$lib/chat/audioPreview';

  interface Props {
    url?: string;
    sizeBytes?: number;
    mimeType?: string;
    sampleRate?: number;
    channels?: number;
    transcript?: string;
  }

  let { url, sizeBytes, mimeType, sampleRate, channels, transcript }: Props = $props();

  const copy = $derived(copyFor(app.locale));

  /** The player's own measurement; unknown until it has read the metadata. */
  let durationSeconds = $state<number | undefined>(undefined);
  let measuredUrl = $state<string | undefined>(undefined);

  // Another file is a different measurement — the old duration cannot stay.
  $effect(() => {
    if (url !== measuredUrl) {
      measuredUrl = url;
      durationSeconds = undefined;
    }
  });

  const labels = $derived({
    size: copy.audioSize,
    type: copy.audioType,
    duration: copy.audioDuration,
    sampleRate: copy.audioSampleRate,
    channels: copy.audioChannels,
  });

  const lines = $derived(
    audioMetaLines({ sizeBytes, mimeType, durationSeconds, sampleRate, channels }, labels),
  );
  const text = $derived(transcriptText(transcript));

  function onLoadedMetadata(event: Event) {
    const audio = event.currentTarget as HTMLAudioElement;
    durationSeconds = Number.isFinite(audio.duration) ? audio.duration : undefined;
  }
</script>

<div class="audio-body">
  {#if url}
    <!-- One player, the browser's own: it plays this file, so what it shows is
         what the file is. -->
    <audio class="audio-preview" controls src={url} onloadedmetadata={onLoadedMetadata}></audio>
  {:else}
    <p class="audio-missing">{copy.audioUnplayable}</p>
  {/if}

  {#if lines.length > 0}
    <dl class="audio-meta">
      {#each lines as line (line.label)}
        <div class="audio-meta-row">
          <dt>{line.label}</dt>
          <dd>{line.value}</dd>
        </div>
      {/each}
    </dl>
  {/if}

  {#if text}
    <div class="transcription">
      <div class="trans-label">{copy.audioTranscript}</div>
      <p>{text}</p>
    </div>
  {/if}
</div>

<style>
.audio-body { padding: 22px 20px; }
.audio-preview { width: 100%; margin-bottom: 14px; }
.audio-missing { font-size: 13px; color: var(--text-3); margin: 0 0 14px; }

.audio-meta {
  display: grid;
  grid-template-columns: max-content 1fr;
  gap: 6px 14px;
  margin: 0;
  font-size: 12.5px;
}
.audio-meta-row { display: contents; }
.audio-meta dt { color: var(--text-3); }
.audio-meta dd { color: var(--text-2); margin: 0; font-family: var(--font-mono); }

.transcription { margin-top: 18px; padding-top: 14px; border-top: 1px solid var(--border); }
.trans-label { font-size: 10.5px; font-weight: 600; color: var(--text-3); text-transform: uppercase; letter-spacing: 0.06em; margin-bottom: 7px; }
.transcription p { font-size: 13px; line-height: 1.65; color: var(--text-2); margin: 0; }
</style>
