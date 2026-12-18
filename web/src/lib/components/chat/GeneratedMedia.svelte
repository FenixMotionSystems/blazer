<script lang="ts">
  import { app } from '$lib/stores/app.svelte';
  import { effectiveServerUrl, serverAssetUrl } from '$lib/stores/connection.svelte';
  import { copyFor } from '$lib/i18n';
  import { parseCallArgs } from '$lib/generationCard';
  import {
    generatedPaths,
    generationMediaKind,
    mediaKindFor,
    mediaName,
    mediaUrl,
    type MediaKind,
  } from '$lib/generatedMedia';
  import { NEBULA_CONDENSE_MS, boxFor, requestedAspect } from '$lib/nebula';
  import Nebula from './Nebula.svelte';

  // The picture, video or sound a generation produced (lote 165), as its own
  // card under the tool's row — the way a chat with an image model reads:
  // the call is one line you can open, the picture is the answer.
  //
  // While the call runs the card is the nebula, at the shape that was asked
  // for. When the file lands, the media is loaded behind the cloud and, once
  // it is ready, the cloud condenses into it: the particles drain to the
  // middle (NEBULA_CONDENSE_MS) while the picture fades in underneath. A slow
  // collapse, never a jump.
  //
  // Nothing here invents progress: unless a provider sends a partial image or
  // a percentage that the server already forwards (today none does — see the
  // 165 report), the cloud is the whole of what is known.
  let {
    tool,
    args = '',
    output = '',
    status,
    maxWidth = 520,
    maxHeight = 460,
  }: {
    /** `generate_image` or `generate_video`, as the core names them. */
    tool: string;
    /** The call's arguments, raw: the aspect and the prompt come from here. */
    args?: string;
    /** The tool's result text, where the `path:` lines live. */
    output?: string;
    status: 'running' | 'done' | 'error';
    maxWidth?: number;
    maxHeight?: number;
  } = $props();

  const copy = $derived(copyFor(app.locale));
  const kind: MediaKind = $derived(generationMediaKind(tool));
  const call = $derived(parseCallArgs(args));
  const prompt = $derived(String(call.prompt ?? '').trim());
  const paths = $derived(generatedPaths(output).filter((path) => {
    const fileKind = mediaKindFor(path);
    return !fileKind || fileKind === kind;
  }));
  const box = $derived(boxFor(requestedAspect(args), maxWidth, maxHeight));
  const sessionId = $derived(app.activeChatId ?? '');

  const urls = $derived(
    paths
      .map((path) => ({ path, url: mediaUrl(effectiveServerUrl(), sessionId, path) }))
      .filter((item) => !!item.url)
      .map((item) => ({ ...item, url: serverAssetUrl(item.url) })),
  );

  // A card that appears with the file already in hand is a transcript read
  // back — no one watched this generation happen — so it opens on the picture:
  // ten images in an old chat would otherwise churn through ten clouds the
  // reader has already seen. Only a call that is still running, whose result
  // lands while the card is open, earns the collapse. Read once, at mounting:
  // after that the answer is `revealing`, which the media itself sets.
  function openedWithTheFile(): boolean {
    return generatedPaths(output).length > 0;
  }

  /** The media said it is there: the cloud starts draining. */
  let revealing = $state(openedWithTheFile());
  /** The cloud is gone and the card is just the picture. */
  let settled = $state(openedWithTheFile());
  /** Files that could not be read: the card says so instead of pretending. */
  let broken = $state<string[]>([]);
  let reducedMotion = $state(false);

  const failed = $derived(broken.length > 0 && broken.length >= urls.length);

  function mediaReady(): void {
    if (revealing) return;
    revealing = true;
    if (reducedMotion) settled = true;
  }

  function mediaFailed(path: string): void {
    if (!broken.includes(path)) broken = [...broken, path];
  }

  function openFull(item: { path: string; url: string }): void {
    const name = mediaName(item.path);
    // A clip opens in its own modal, with its player and sound; a picture in
    // the image one. Audio keeps its inline player and has no large view.
    app.modal =
      kind === 'video'
        ? { type: 'vid', name, url: item.url }
        : { type: 'img', name, url: item.url };
  }

  $effect(() => {
    if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return;
    const media = window.matchMedia('(prefers-reduced-motion: reduce)');
    reducedMotion = media.matches;
    const onChange = () => {
      reducedMotion = media.matches;
      if (revealing && media.matches) settled = true;
    };
    media.addEventListener('change', onChange);
    return () => media.removeEventListener('change', onChange);
  });

  // The collapse takes exactly as long as the cloud's own animation; the card
  // does not stay half-transparent waiting for a frame nobody will paint.
  $effect(() => {
    if (!revealing || settled) return;
    const timer = setTimeout(() => {
      settled = true;
    }, NEBULA_CONDENSE_MS);
    return () => clearTimeout(timer);
  });
</script>

{#if status !== 'error' && (status === 'running' || urls.length > 0)}
  <figure
    class="media-card"
    class:settled
    data-media-card={kind}
    style:width="{box.width}px"
  >
    {#if !settled && !failed}
      <!-- No fade-out of its own: by the time this unmounts the particles have
           already shrunk to nothing, and a second fade would be a ghost. -->
      <div class="media-cloud">
        <Nebula
          {kind}
          args={args}
          maxWidth={box.width}
          maxHeight={box.height}
          {revealing}
        />
      </div>
    {/if}

    <div
      class="media-stack"
      class:revealing
      class:settled
    >
      {#each urls as item (item.path)}
        {#if kind === 'video'}
          <!-- svelte-ignore a11y_media_has_caption -->
          <!-- A generated clip has no captions to offer, and inventing a
               track would be a lie about a file nobody has listened to. -->
          <video
            src={item.url}
            controls
            playsinline
            preload="metadata"
            aria-label={prompt || mediaName(item.path)}
            onloadedmetadata={mediaReady}
            onerror={() => mediaFailed(item.path)}
          ></video>
        {:else if kind === 'audio'}
          <audio
            src={item.url}
            controls
            preload="metadata"
            aria-label={prompt || mediaName(item.path)}
            onloadedmetadata={mediaReady}
            onerror={() => mediaFailed(item.path)}
          ></audio>
        {:else}
          <button
            class="media-open"
            type="button"
            onclick={() => openFull(item)}
            title={mediaName(item.path)}
            aria-label={prompt || mediaName(item.path)}
          >
            <img
              src={item.url}
              alt={prompt || mediaName(item.path)}
              loading="eager"
              onload={mediaReady}
              onerror={() => mediaFailed(item.path)}
            />
          </button>
        {/if}
        {#if !failed}
          <div class="media-actions">
            {#if kind !== 'audio'}
              <button
                type="button"
                class="media-action"
                onclick={() => openFull(item)}
              >
                {copy.mediaOpenLarge}
              </button>
            {/if}
            <a
              class="media-action"
              href={item.url}
              download={mediaName(item.path)}
            >
              {copy.mediaDownload}
            </a>
          </div>
        {/if}
      {/each}
    </div>

    {#if failed}
      <figcaption class="media-broken">
        {mediaName(urls[0]?.path ?? '')} · {copy.imgNoPreview}
      </figcaption>
    {/if}
  </figure>
{/if}

<style>
  /* The picture's own place: as wide as the request asked for, no chrome
     around it. The cloud and the picture share the box, so the swap is a
     cross-fade in the same rectangle and nothing around it moves. */
  .media-card {
    position: relative;
    display: flex;
    flex-direction: column;
    margin: 6px 0 10px;
    max-width: 100%;
  }
  .media-cloud {
    position: relative;
    z-index: 1;
  }
  /* Until it is settled the media is a layer over the cloud's box: it has to
     be there to fade in, but the cloud is what gives the card its height. */
  .media-stack {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
    opacity: 0;
    overflow: hidden;
    pointer-events: none;
  }
  .media-stack.revealing {
    opacity: 1;
    transition: opacity 600ms ease-out;
  }
  .media-stack.settled {
    position: static;
    opacity: 1;
    overflow: visible;
    pointer-events: auto;
  }
  .media-open {
    display: block;
    padding: 0;
    border: none;
    background: none;
    cursor: zoom-in;
    width: 100%;
  }
  .media-stack img,
  .media-stack video {
    display: block;
    width: 100%;
    max-width: 100%;
    height: auto;
    border-radius: var(--r-sm);
    border: 1px solid var(--border);
  }
  .media-stack audio {
    width: 100%;
  }
  .media-open img {
    transition: border-color 0.2s ease;
  }
  .media-open:hover img {
    border-color: var(--border-2);
  }
  .media-actions {
    display: flex;
    gap: 12px;
    align-items: center;
    font-size: 12px;
    font-family: var(--font-mono);
  }
  .media-action {
    color: var(--text-3);
    background: none;
    border: none;
    padding: 0;
    cursor: pointer;
    text-decoration: none;
    font: inherit;
  }
  .media-action:hover {
    color: var(--text-1);
    text-decoration: underline;
  }
  .media-broken {
    color: var(--text-3);
    font-size: 12px;
    font-family: var(--font-mono);
  }
</style>
