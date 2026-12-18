<script lang="ts">
  import Icon from '$lib/components/ui/Icon.svelte';
  import type { IconName } from '$lib/components/ui/Icon.svelte';
  import { slide } from 'svelte/transition';
  import { copyFor } from '$lib/i18n';
  import { copyText } from '$lib/clipboard';
  import { app, openReportCanvas, awaitingUserGate } from '$lib/stores/app.svelte';
  import { ws, retryUserMessage, dropMessageAttachment } from '$lib/stores/ws.svelte';
  import { conn, isServerMode as isServerConnectionMode, serverAssetUrl, effectiveServerUrl } from '$lib/stores/connection.svelte';
  import type { ChatMessage, Attachment, CanvasType } from '$lib/types';
  import { downloadFileName, matchArtifactLink } from '$lib/artifactLinks';
  import { attachmentFromHref, turnAttachments, withAttachmentLinks } from '$lib/attachmentRefs';
  import { carriedAttachments, retryPlan } from '$lib/chat/retrySend';
  import { attachmentIcon, attachmentKind, attachmentTint } from '$lib/attachments';
  import { renderMarkdown as renderContent, escHtml } from '$lib/markdown';
  import { formatToolArgsSummary, shellCommandText } from '$lib/toolArgs';
  import { prettyToolArgs, toolOutputForDisplay } from '$lib/toolDetail';
  import { skillLoadName } from '$lib/skillNotes';
  import { extractCitations } from '$lib/citations';
  import { visibleAnswerText } from '$lib/visibleText';
  import { runningToolCall, formatToolProgress, secondsSince } from '$lib/toolProgress';
  import Citations from './Citations.svelte';
  import GenerationCard from './GenerationCard.svelte';
  import GeneratedMedia from './GeneratedMedia.svelte';
  import { isGenerationTool } from '$lib/generationCard';
  // The label and the advice of a provider failure, said in the locale of the
  // screen (lot 205, 17.1). It rewrites only Blazer's own two sentences.
  import { providerErrorText } from '$lib/providerError';
  import ResearchCard from '$lib/components/research/ResearchCard.svelte';
  import 'katex/dist/katex.min.css';

  let {
    messages,
    generating = false,
    compacting = false,
    queued = false,
    onapprove,
    onreject,
    oncanvasopen
  }: {
    messages: ChatMessage[];
    generating?: boolean;
    compacting?: boolean;
    /** Waiting for a llama-server slot: not working, queued. */
    queued?: boolean;
    onapprove?: (id: string, payload?: Record<string, unknown>) => void;
    onreject?: (id: string) => void;
    oncanvasopen?: (m: ChatMessage) => void;
  } = $props();

  const copy = $derived(copyFor(app.locale));

  /** Settings → Files can send the reader to one artifact: its chat opens and
   *  the card itself is revealed. The session arrives over the socket after
   *  the click, so the search waits for the transcript instead of giving up. */
  $effect(() => {
    const focus = app.focusArtifact;
    void messages; // re-run when a loaded session fills the list
    if (!focus || focus.sessionId !== app.activeChatId) return;
    const { artifactId } = focus;
    let cancelled = false;
    const deadline = Date.now() + 5000;
    const seek = () => {
      if (cancelled) return;
      const card = document.querySelector(`[data-artifact-id="${artifactId}"]`);
      if (card) {
        cancelled = true;
        const reveal = () => card.scrollIntoView({ block: 'center' });
        reveal();
        // The transcript scrolls itself to the bottom when a loaded session
        // arrives; a second pass after that lands beats racing it.
        setTimeout(reveal, 300);
        card.classList.add('artifact-focus');
        setTimeout(() => card.classList.remove('artifact-focus'), 2500);
        app.focusArtifact = null;
        return;
      }
      if (Date.now() < deadline) setTimeout(seek, 80);
    };
    // Not on the first frame: the chat is still laying itself out.
    const first = setTimeout(seek, 200);
    return () => {
      cancelled = true;
      clearTimeout(first);
    };
  });

  /** «Buscar a fondo» sends the reader to one message of one conversation. The
   *  server counted it in the transcript it handed over, so the row is
   *  `app.messages[index]` — the list this component draws, in the same order.
   *  Same wait as the artifact above: the session arrives over the socket after
   *  the click, so the seek retries for a few seconds instead of giving up. */
  $effect(() => {
    const focus = app.focusMessage;
    void messages;
    if (!focus || focus.sessionId !== app.activeChatId) return;
    const index = focus.index;
    let cancelled = false;
    const deadline = Date.now() + 5000;
    const seek = () => {
      if (cancelled) return;
      const target = app.messages[index];
      const row = target ? document.querySelector(`[data-msg-id="${target.id}"]`) : null;
      if (row) {
        cancelled = true;
        const reveal = () => row.scrollIntoView({ block: 'center' });
        reveal();
        setTimeout(reveal, 300);
        row.classList.add('message-focus');
        setTimeout(() => row.classList.remove('message-focus'), 2500);
        app.focusMessage = null;
        return;
      }
      if (Date.now() < deadline) setTimeout(seek, 80);
    };
    const first = setTimeout(seek, 200);
    return () => {
      cancelled = true;
      clearTimeout(first);
    };
  });

  /** Tool cards the reader has opened. Lives here and not on the call, so the
   *  stream replacing the message objects does not close what they are reading. */
  let openTools = $state(new Set<string>());

  function toggleTool(key: string) {
    const next = new Set(openTools);
    if (!next.delete(key)) next.add(key);
    openTools = next;
  }

  /** The tool the live card should name. It reads the transcript the component
   *  already has, so no extra server event is needed to know what runs. */
  const runningTool = $derived(runningToolCall(messages));

  /** A clock that only ticks while a tool runs: an interval on every chat would
   *  wake the tab for nothing. */
  let nowMs = $state(Date.now());
  $effect(() => {
    if (!runningTool) return;
    nowMs = Date.now();
    const timer = setInterval(() => { nowMs = Date.now(); }, 1000);
    return () => clearInterval(timer);
  });

  /* The artifact card's own tints (a published file, not a chat attachment). */
  const CHIP_COLOR: Record<string, string> = {
    img:  'chip-green', pdf:  'chip-yellow',
    aud:  'chip-blue',  doc:  'chip-blue',
    xls:  'chip-green', ppt:  'chip-red',
    code: 'chip-accent', md: 'chip-dim',
  };
  const CHIP_ICON: Record<string, IconName> = {
    img: 'image', pdf: 'file', aud: 'mic', doc: 'note',
    xls: 'chart', ppt: 'slides', code: 'code', md: 'file',
  };

  let expandedThinking = $state(new Set<string>());
  /** Image URLs that failed to load: that tile keeps the file card instead. */
  let thumbFailed: string[] = $state([]);
  /** Slash-command answers: a `/cmd … — what it does` line becomes a row of
   *  the help table; anything else stays a line of text. */
  function noteLines(content: string): { cmd?: string; desc?: string; text?: string }[] {
    return content.split('\n').map((line) => {
      const m = /^(\/\S.*?)\s+—\s+(.*)$/.exec(line);
      return m ? { cmd: m[1], desc: m[2] } : { text: line };
    });
  }

  /** A first line that ends in ":" introduces what follows (the help table);
   *  any other first line IS the answer and must not be dimmed. */
  function isNoteHeading(content: string): boolean {
    return content.split('\n')[0].trim().endsWith(':');
  }

  function toggleThinking(id: string) {
    const s = new Set(expandedThinking);
    s.has(id) ? s.delete(id) : s.add(id);
    expandedThinking = s;
  }

  function serverBaseUrl() {
    return effectiveServerUrl();
  }

  function getAttachmentUrl(att: Attachment) {
    if (att.previewUrl) return serverAssetUrl(att.previewUrl);
    // A session on the person's computer sends the bytes in the message itself.
    if (att.dataUrl) return att.dataUrl;
    if (isServerConnectionMode(conn.config)) {
      const isArtifact = !!att.relativePath && att.relativePath.includes('/artifacts/');
      if (isArtifact) {
        return serverAssetUrl(`${serverBaseUrl()}/api/artifacts/download/${app.activeChatId}/${att.id}`);
      } else {
        return serverAssetUrl(`${serverBaseUrl()}/api/files/download/${app.activeChatId}/${att.id}`);
      }
    }
    return '#';
  }

  function clickAtt(att: Attachment) {
    if (att.type === 'img' || att.type === 'pdf' || att.type === 'aud') {
      const url = getAttachmentUrl(att);
      app.modal = {
        type: att.type,
        name: att.name,
        url: url !== '#' ? url : undefined,
        // The audio preview paints these; anything it is not told, it does not
        // claim to know (08-12).
        sizeBytes: att.sizeBytes,
        mimeType: att.mimeType,
      };
    } else {
      const url = getAttachmentUrl(att);
      if (url !== '#') {
        const a = document.createElement('a');
        a.href = url;
        a.download = downloadFileName(att.name);
        a.click();
      }
    }
  }

  // The model writes a "download here" markdown link built from the artifact's
  // internal path, which 404s (and even the real download route needs an auth
  // token it can't include). Intercept clicks on those links and route them to
  // the SAME authenticated download the chip uses. Delegated so it covers the
  // {@html}-rendered anchors. See $lib/artifactLinks.
  function handleContentClick(event: MouseEvent, msg: ChatMessage) {
    const anchor = (event.target as HTMLElement | null)?.closest?.('a') as HTMLAnchorElement | null;
    if (!anchor) return;
    // A file of this turn the reply pointed at (`[Image 1]`, its own name): the
    // same chip, opened the same way.
    const attachment = attachmentFromHref(anchor.getAttribute('href'), turnAttachments(messages, msgIndex(msg)));
    if (attachment) {
      event.preventDefault();
      clickAtt(attachment);
      return;
    }
    const match = matchArtifactLink(anchor.getAttribute('href'), msg.attachments);
    if (!match) return;
    event.preventDefault();
    clickAtt(match);
  }

  /** Where a message sits in the transcript: the attachments of a turn hang off
   *  the user message above it, and that is the numbering a marker uses. */
  function msgIndex(msg: ChatMessage): number {
    return messages.indexOf(msg);
  }

  /** The reply as markdown, with the files it names already linked. */
  function contentWithAttachmentLinks(msg: ChatMessage): string {
    return withAttachmentLinks(
      displayContent(msg),
      turnAttachments(messages, msgIndex(msg)),
    );
  }

  // ── The masked key of your own message (lote 222, tanda A6) ────────────────
  //
  // The configuration designer's chat takes a pasted key out of the bubble and
  // paints `••••`; the raw text stays on the message so this button can teach
  // it. Only the messages the client masked carry `unmasked`, so no other chat
  // gets a button.
  let revealedKeys = $state(new Set<string>());

  function toggleRevealedKey(id: string): void {
    const next = new Set(revealedKeys);
    if (next.has(id)) next.delete(id);
    else next.add(id);
    revealedKeys = next;
  }

  /** What this message's bubble paints: the masked text, or the raw one while
   *  the person is looking at it. */
  function bubbleText(msg: ChatMessage): string {
    if (msg.role === 'user' && msg.unmasked !== undefined && revealedKeys.has(msg.id)) {
      return withAttachmentLinks(
        displayContent({ ...msg, content: msg.unmasked }),
        turnAttachments(messages, msgIndex(msg)),
      );
    }
    return contentWithAttachmentLinks(msg);
  }

  type CanvasCardInfo = {
    title: string;
    type: CanvasType;
    language?: string;
    content: string;
  };

  function parseCanvasAttrs(raw: string): Record<string, string> {
    const attrs: Record<string, string> = {};
    const re = /([a-zA-Z0-9_-]+)=(?:"([^"]*)"|'([^']*)'|([^\s]+))/g;
    let match: RegExpExecArray | null;
    while ((match = re.exec(raw)) !== null) {
      attrs[match[1]] = match[2] ?? match[3] ?? match[4] ?? '';
    }
    return attrs;
  }

  function normalizeCanvasType(value?: string): CanvasType {
    if (value === 'markdown' || value === 'code' || value === 'slides') return value;
    return 'html';
  }

  function canvasCardInfo(msg: { role: string; content: string }): CanvasCardInfo | null {
    if (msg.role !== 'assistant') return null;
    const match = msg.content.match(/:::canvas([^\n]*)\n([\s\S]*?):::end/);
    if (!match) return null;
    const attrs = parseCanvasAttrs(match[1] ?? '');
    const type = normalizeCanvasType(attrs.type);
    const language = attrs.language || attrs.lang || (type === 'html' ? 'html' : type);
    return {
      title: attrs.title || (type === 'html' ? 'HTML Canvas' : 'Canvas'),
      type,
      language,
      content: (match[2] ?? '').trim(),
    };
  }

  /** An injected turn's body, without the `[Injected]` label the runtime
   *  writes into the stored text — the note's own heading already says what
   *  it is, and the marker is there for sessions saved before the kind
   *  existed, not for the reader. */
  function injectedNoteText(msg: { content: string }): string {
    return msg.content.replace(/^\s*\[Injected\]\s*/, '').trim();
  }

  /** The report card's title: the run's, or the report's own `# ` heading once
   *  the run's card is gone — a reload leaves the marked message and nothing
   *  else, and "Informe de investigación" for every report is no title at all. */
  function reportTitle(msg: ChatMessage): string {
    const served = app.researchCard?.reportTitle?.trim();
    if (served) return served;
    const heading = msg.content
      .split('\n')
      .find((line) => line.startsWith('# '))
      ?.slice(2)
      .trim();
    return heading || copy.researchReport;
  }

  /** True once the report's own card is in the flow, which makes the run's
   *  transient done card a second copy of the same three lines. */
  const reportCardShown = $derived(
    app.researchCard?.state === 'done'
    && messages.some((msg) => msg.kind === 'research_report')
  );

  function displayContent(msg: { role: string; content: string }): string {
    let c = msg.content;
    if (msg.role === 'user') {
      c = c.replace(/^\[CANVAS_ACTIVE\]\s*/, '');
    }
    c = c.replace(/:::(?:canvas|canvasedit)[^\n]*\n[\s\S]*?(?::::end|$)/g, '');
    // The stored answer carries the `<tool_call>` block the model re-reads on
    // the next turn; the call itself is already a tool card. Hide it here, not
    // in the store: the block may still be arriving (the same call runs on
    // every chunk, and holds back a half tag), and a reload must hide it too.
    if (msg.role === 'assistant') c = visibleAnswerText(c);
    return c.trim();
  }

  // "Copiar respuesta": copies the Markdown the model wrote, minus the canvas
  // blocks the chat does not show either.
  let copiedMsgId = $state<string | null>(null);
  let copiedTimer: ReturnType<typeof setTimeout> | undefined;

  function showsActions(msg: ChatMessage): boolean {
    if (msg.role !== 'assistant' || !msg.done) return false;
    if (generating && messages[messages.length - 1]?.id === msg.id) return false;
    return !!displayContent(msg);
  }

  async function copyResponse(msg: ChatMessage) {
    const text = displayContent(msg);
    if (!(await copyText(text))) return;
    copiedMsgId = msg.id;
    clearTimeout(copiedTimer);
    copiedTimer = setTimeout(() => (copiedMsgId = null), 1500);
  }
</script>

{#each messages as msg (msg.id)}
  {#if msg.role === 'system' && msg.card}
    <!-- A card a command drew (`/status`, `/cost`). Same block as an answer,
         but the figures are rows: a label and its value are read at a glance,
         and a wall of "Proveedor: …" sentences is not. -->
    <div class="msg-wrap command" data-msg-id={msg.id}>
      <div class="msg-ava cmd" aria-hidden="true">/</div>
      <div class="msg-body">
        <div class="msg-meta">{copy.commandLabel} · {msg.timestamp || ''}</div>
        <div class="cmd-card">
          <div class="cmd-line"><span class="cmd-prompt" aria-hidden="true">›</span><code>{msg.command}</code></div>
          {#if msg.card.rows.length}
            <dl class="card-rows">
              {#each msg.card.rows as row}
                <div class="card-row"><dt>{row.label}</dt><dd>{row.value}</dd></div>
              {/each}
            </dl>
          {/if}
          {#if msg.card.note}
            <div class="card-note">{msg.card.note}</div>
          {/if}
        </div>
      </div>
    </div>
  {:else if msg.role === 'system' && msg.command}
    <!-- The answer to a slash command. It sits in the conversation's own
         column (same wrapper as a message, so it lines up in both answer
         styles and on a phone) but is drawn as a small console block: the
         command on top, what it did underneath. Neither side said it. -->
    <div class="msg-wrap command" data-msg-id={msg.id}>
      <div class="msg-ava cmd" aria-hidden="true">/</div>
      <div class="msg-body">
        <div class="msg-meta">{copy.commandLabel} · {msg.timestamp || ''}</div>
        <div class="cmd-card">
          <div class="cmd-line"><span class="cmd-prompt" aria-hidden="true">›</span><code>{msg.command}</code></div>
          <div class="cmd-out" class:has-heading={isNoteHeading(msg.content)}>
            {#each noteLines(msg.content) as line}
              {#if line.cmd}
                <code class="note-cmd">{line.cmd}</code><span class="note-desc">{line.desc}</span>
              {:else}
                <span class="note-text">{line.text}</span>
              {/if}
            {/each}
          </div>
        </div>
      </div>
    </div>
  {:else if msg.role === 'system' && msg.kind === 'error'}
    <!-- A run that died says why where it died: the coder job used to keep the
         reason in the side panel only, so a collapsed panel left a dead job
         with no visible cause. -->
    <div class="system-note-wrap">
      <div class="job-failed-card">
        <div class="job-failed-head">
          <svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
            <path d="M8 1.5a6.5 6.5 0 1 0 0 13 6.5 6.5 0 0 0 0-13zM7.25 4.5a.75.75 0 0 1 1.5 0v4a.75.75 0 0 1-1.5 0v-4zM8 11.75a.9.9 0 1 1 0-1.8.9.9 0 0 1 0 1.8z"/>
          </svg>
          <span>{copy.coderJobFailed}</span>
        </div>
        <div class="job-failed-body">{msg.content}</div>
      </div>
    </div>
  {:else if msg.role === 'system'}
    <!-- Host notices: a dim note, not a bubble — nobody said it and nobody
         answered it. -->
    <div class="system-note-wrap">
      <div class="system-note" class:has-heading={isNoteHeading(msg.content)} class:host-notice={msg.kind === 'skill_notice'}>
        {#each noteLines(msg.content) as line}
          {#if line.cmd}
            <code class="note-cmd">{line.cmd}</code><span class="note-desc">{line.desc}</span>
          {:else}
            <span class="note-text">{line.text}</span>
          {/if}
        {/each}
      </div>
    </div>
  {:else if msg.kind === 'compaction'}
    <!-- Distinct, non-bubble marker overlaid on the background. Expandable
         when there is a summary/report to show (design point D). -->
    <div class="compaction-marker">
      <span class="compaction-rule"></span>
      {#if msg.compactionDetail}
        <details class="compaction-details">
          <summary class="compaction-text">⟲ {msg.content}</summary>
          <div class="compaction-body">{msg.compactionDetail}</div>
        </details>
      {:else}
        <span class="compaction-text">⟲ {msg.content}</span>
      {/if}
      <span class="compaction-rule"></span>
    </div>
  {:else if msg.kind === 'injected'}
    <!-- The runtime wrote this into the user slot: the research reviewer's
         critique, an automated stop notice, a background task reporting back.
         No avatar and no "You" — it is not the user talking. Folded rather
         than hidden: the model acted on it, so a run that changes direction
         mid-way still has its reason on screen. -->
    <details class="injected-note">
      <summary>{copy.runtimeNote}</summary>
      <div class="injected-body">{injectedNoteText(msg)}</div>
    </details>
  {:else}
    <div class="msg-wrap" data-msg-id={msg.id} class:user={msg.role === 'user'} class:assistant={msg.role === 'assistant'}>
      <div class="msg-ava" class:ai={msg.role === 'assistant'} class:hu={msg.role === 'user'}>
        {#if msg.role === 'assistant'}<img src="/favicon.png" alt="AI" style="width:100%;height:100%;object-fit:contain;" />{:else}J{/if}
      </div>

      <div class="msg-body">
        <div class="msg-meta">{msg.role === 'user' ? 'You' : 'Blazer'} · {msg.timestamp || ''}</div>

        {#if msg.role === 'user' && msg.attachments?.length}
          <div class="att-row">
            {#each msg.attachments as att}
              {@const kind = attachmentKind(att)}
              {@const thumb = kind === 'image' ? getAttachmentUrl(att) : '#'}
              {@const showThumb = thumb !== '#' && !thumbFailed.includes(thumb)}
              <!-- An image is the photo itself, the same tile the composer showed.
                   Every other file is a card: the icon of its family and its
                   name — a pill of text made a datasheet look like a word. The
                   card opens the same URL the chip did. No URL (direct mode)
                   or a failed load keeps the card for the image too. -->
              <button
                class="att-card"
                class:att-card-img={showThumb}
                data-artifact-id={att.id}
                onclick={() => clickAtt(att)}
                title={att.name}
              >
                {#if showThumb}
                  <img
                    class="att-img"
                    src={thumb}
                    alt={att.name}
                    title={att.name}
                    loading="lazy"
                    onerror={() => { thumbFailed = [...thumbFailed, thumb]; }}
                  />
                {:else}
                  <span class="att-kind tint-{attachmentTint(kind)}" aria-hidden="true">
                    <Icon name={attachmentIcon(kind)} size={16} />
                  </span>
                  <span class="att-name-txt">{att.name}</span>
                  {#if kind !== 'image' && kind !== 'pdf' && kind !== 'audio'}
                    <svg class="dl-icon" viewBox="0 0 16 16" fill="currentColor"><path d="M.5 9.9a.5.5 0 0 1 .5.5v2.5a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-2.5a.5.5 0 0 1 1 0v2.5a2 2 0 0 1-2 2H2a2 2 0 0 1-2-2v-2.5a.5.5 0 0 1 .5-.5z"/><path d="M7.646 11.854a.5.5 0 0 0 .708 0l3-3a.5.5 0 0 0-.708-.708L8.5 10.293V1.5a.5.5 0 0 0-1 0v8.793L5.354 8.146a.5.5 0 1 0-.708.708l3 3z"/></svg>
                  {/if}
                {/if}
              </button>
            {/each}
          </div>
        {/if}

        {#if msg.isThinking && msg.thinkingContent}
          <div class="think-block" class:pulse={!msg.done && !msg.isThinkingDone}>
            <button
              class="think-toggle"
              onclick={() => toggleThinking(msg.id)}
            >
              <span class="think-icon">✦</span>
              <span class="think-lbl">{expandedThinking.has(msg.id) ? 'Hide' : 'Thinking'}</span>
              {#if !msg.done && !msg.isThinkingDone}
                <span class="think-spinner"></span>
              {/if}
              <svg class="think-arr" class:open={expandedThinking.has(msg.id)} viewBox="0 0 16 16" fill="currentColor">
                <path d="M7.247 11.14 2.451 5.658C1.885 5.013 2.345 4 3.204 4h9.592a1 1 0 0 1 .753 1.659l-4.796 5.48a1 1 0 0 1-1.506 0z"/>
              </svg>
            </button>
            {#if expandedThinking.has(msg.id)}
              <div class="think-content" transition:slide={{axis: 'y', duration: 250}}>
                <!-- eslint-disable-next-line svelte/no-at-html-tags -->
                {@html renderContent(msg.thinkingContent)}
              </div>
            {/if}
          </div>
        {/if}


        {#if msg.kind === 'ask'}
          <div class="ask-card">
            <div class="ask-label"><Icon name="help" size={14} /> {copy.agentAsks}</div>
            <!-- eslint-disable-next-line svelte/no-at-html-tags -->
            <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
            <p onclick={(e) => handleContentClick(e, msg)}>{@html renderContent(msg.content)}</p>
            <div class="ask-hint">{copy.answerBelow}</div>
          </div>
        {:else if msg.kind === 'stopped'}
          <div class="stopped-card"><Icon name="stop" size={14} /> {msg.content}</div>
        {:else if msg.kind === 'done'}
          <div class="stopped-card"><Icon name="check-circle" size={14} /> {msg.content}</div>
        {:else if msg.kind === 'pr'}
          <div class="pr-card">
            <div class="pr-title">✓ {copy.pullRequestOpened}</div>
            <a href={msg.content} target="_blank" rel="noopener" class="pr-link">
              <Icon name="link" size={14} /> {copy.viewPrOnGithub}
            </a>
          </div>
        {:else if msg.role === 'assistant' && msg.kind === 'research_report'}
          <!-- The report is a document, and a document belongs in the canvas.
               Printed here it was eight KB of markdown pushing the rest of the
               conversation off the screen — so the chat keeps the handle and
               the canvas keeps the text. -->
          <button class="report-card" onclick={() => openReportCanvas(msg)}>
            <span class="report-card-icon" aria-hidden="true"><Icon name="file" size={18} /></span>
            <span class="report-card-body">
              <span class="report-card-title">{reportTitle(msg)}</span>
              <span class="report-card-takeaway">
                {app.researchCard?.takeaway || copy.openFullReport}
              </span>
            </span>
            <span class="report-card-open">{copy.openLabel}</span>
          </button>
        {:else}
          {#if displayContent(msg)}
            <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
            <div class="bubble" onclick={(e) => handleContentClick(e, msg)}>
              <!-- eslint-disable-next-line svelte/no-at-html-tags -->
              {@html renderContent(bubbleText(msg))}
            </div>
          {/if}
          {#if msg.role === 'user' && msg.unmasked !== undefined}
            <!-- The key is the person's own paste: masked by default, one
                 click away when they want to check what they pasted. -->
            <button class="key-toggle" onclick={() => toggleRevealedKey(msg.id)}>
              {revealedKeys.has(msg.id) ? copy.maskedKeyHide : copy.maskedKeyShow}
            </button>
          {/if}
        {/if}

        {#if msg.errorText}
          <div class="error-bubble">
            <div class="error-bubble-head">
              <svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
                <path d="M8 1.5a6.5 6.5 0 1 0 0 13 6.5 6.5 0 0 0 0-13zM7.25 4.5a.75.75 0 0 1 1.5 0v4a.75.75 0 0 1-1.5 0v-4zM8 11.75a.9.9 0 1 1 0-1.8.9.9 0 0 1 0 1.8z"/>
              </svg>
              <span>{msg.role === 'user' ? copy.sendFailed : copy.providerError}</span>
            </div>
            <div class="error-bubble-body">{providerErrorText(msg.errorText, app.locale)}</div>
            {#if msg.role === 'user'}
              <!-- The message never left, or the turn it started never said
                   anything: the same words go out again, in the same bubble.
                   A message that carried attachments gets the other way out
                   too (09-12): an audio the provider refuses made every plain
                   retry fail the same way, so the card can send the words
                   without it, or take one file off first. -->
              {@const carried = carriedAttachments(msg)}
              {@const withoutAttachments = retryPlan(msg, 'without-attachments')}
              {#if carried}
                <div class="error-drops">
                  {#each msg.attachments ?? [] as att, index (att.id ?? `${att.name}:${index}`)}
                    <button
                      class="error-drop"
                      title={`${copy.removeAttachment}: ${att.name}`}
                      aria-label={`${copy.removeAttachment}: ${att.name}`}
                      onclick={() => dropMessageAttachment(msg.id, index)}
                    >
                      <span class="error-drop-name">{att.name}</span>
                      <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" aria-hidden="true">
                        <path d="M4.5 4.5l7 7M11.5 4.5l-7 7" />
                      </svg>
                    </button>
                  {/each}
                </div>
              {/if}
              <div class="error-actions">
                <button class="error-retry" onclick={() => retryUserMessage(msg.id)}>
                  {copy.retrySend}
                </button>
                {#if carried}
                  <button
                    class="error-retry error-retry-alt"
                    disabled={!withoutAttachments}
                    onclick={() => retryUserMessage(msg.id, 'without-attachments')}
                  >
                    {copy.retryWithoutAttachments}
                  </button>
                {/if}
              </div>
              {#if carried && !withoutAttachments}
                <p class="error-hint">{copy.retryWithoutAttachmentsHint}</p>
              {/if}
            {/if}
          </div>
        {/if}

        {#if canvasCardInfo(msg)}
          <button class="canvas-artifact-card" onclick={() => oncanvasopen?.(msg)}>
            <span class="canvas-art-icon" aria-hidden="true">
              <svg viewBox="0 0 16 16" fill="currentColor">
                <rect x="2" y="2" width="5" height="5" rx="1" />
                <rect x="9" y="2" width="5" height="5" rx="1" />
                <rect x="2" y="9" width="5" height="5" rx="1" />
                <rect x="9" y="9" width="5" height="5" rx="1" />
              </svg>
            </span>
            <span class="canvas-art-body">
              <span class="canvas-art-name">{canvasCardInfo(msg)?.title}</span>
              <span class="canvas-art-meta">{(canvasCardInfo(msg)?.language || canvasCardInfo(msg)?.type || 'html').toUpperCase()} · Canvas</span>
            </span>
            <span class="canvas-art-open">Abrir</span>
          </button>
        {/if}

        {#if msg.toolCalls?.length}
          {#each msg.toolCalls as tc}
            {#if skillLoadName(tc)}
              <!-- A skill load is a note, not a call: no args, no status badge,
                   nothing to expand. The skill's NAME is the whole payload —
                   it is the thing the reader was missing. -->
              <div class="skill-note">
                <span class="skill-note-icon" aria-hidden="true"><Icon name="book" size={14} /></span>
                <span class="skill-note-label">{copy.skillLoaded}</span>
                <span class="skill-note-name">{skillLoadName(tc)}</span>
              </div>
            {:else}
              {@const toolKey = tc.id ?? `${tc.name}:${tc.args}`}
              {@const toolOpen = openTools.has(toolKey)}
              {@const awaitingApproval = tc.requires_approval && tc.status === 'running'}
              {@const shellLine = shellCommandText(tc.name, tc.args)}
              <div class="tool-row" class:awaiting={awaitingApproval} class:open={toolOpen}>
                <button
                  class="tool-summary"
                  aria-expanded={toolOpen}
                  onclick={() => toggleTool(toolKey)}
                >
                  <span class="tool-chevron" aria-hidden="true">{toolOpen ? '▾' : '▸'}</span>
                  {#if shellLine}
                    <!-- A shell call is the order, not a tool: the wrapper's
                         name and its cwd/profile/timeout are not what ran. -->
                    <span class="tool-shell-command" title={tc.name}>{shellLine}</span>
                  {:else}
                    <span class="tool-name">{tc.name}</span>
                    <span class="tool-args">{formatToolArgsSummary(tc.args, tc.name)}</span>
                  {/if}
                  {#if !awaitingApproval}
                    <span class="tool-ok" class:tool-failed={tc.status === 'error'}>
                      {tc.status === 'done' ? '✓ done' : tc.status === 'error' ? '✕ error' : '…'}
                    </span>
                  {/if}
                </button>
                {#if awaitingApproval}
                  {#if isGenerationTool(tc.name)}
                    <!-- A paid generation always asks, and this is the answer: a
                         card that prices the call and hands back the edit. The
                         plain allow/deny is not enough here — the person is
                         paying for what runs. -->
                    <GenerationCard
                      id={tc.id ?? ''}
                      name={tc.name}
                      args={tc.args}
                      {onapprove}
                      {onreject}
                    />
                  {:else}
                    <div class="tool-approval">
                      {#if tc.risk_warning}
                        <div class="risk-warning">{tc.risk_warning}</div>
                      {/if}
                      {#if tc.preview}
                        <!-- `set_config` only: the file and the lines that change,
                             so the person answers what they can see instead of a
                             JSON of arguments. The markers come with the lines. -->
                        <div class="config-preview">
                          <div class="config-preview-file">
                            {copy.configPreviewTitle.replace('{file}', tc.preview.file)}
                          </div>
                          <div class="config-preview-lines">
                            {#each tc.preview.lines as line}
                              <div class:added={line.startsWith('+')} class:removed={line.startsWith('-')}>{line}</div>
                            {/each}
                          </div>
                          <div class="config-preview-hint">{copy.configPreviewHint}</div>
                        </div>
                      {/if}
                      <button class="btn-allow" onclick={() => onapprove?.(tc.id ?? '')}>✓ {copy.allow}</button>
                      <button class="btn-deny"  onclick={() => onreject?.(tc.id ?? '')}>✕ {copy.deny}</button>
                    </div>
                  {/if}
                {/if}
                {#if toolOpen}
                  {@const callText = prettyToolArgs(tc.args)}
                  {@const shownOutput = toolOutputForDisplay(tc.output ?? '')}
                  <div class="tool-detail">
                    <div class="tool-detail-label">{copy.toolCallLabel}</div>
                    <pre class="tool-detail-text">{callText || copy.toolNoArgs}</pre>
                    <div class="tool-detail-label">{copy.toolResultLabel}</div>
                    {#if tc.output}
                      <pre class="tool-detail-text" class:tool-failed={tc.status === 'error'}>{shownOutput.text}</pre>
                      {#if shownOutput.hiddenChars > 0}
                        <div class="tool-detail-note">{shownOutput.hiddenChars} {copy.toolOutputCut}</div>
                      {/if}
                    {:else}
                      <div class="tool-detail-note">
                        {tc.status === 'running' ? (tc.progress || copy.toolRunning) : copy.toolNoOutput}
                      </div>
                    {/if}
                  </div>
                {/if}
              </div>
              {#if isGenerationTool(tc.name) && !awaitingApproval}
                <!-- What the call produces is not the call (lote 165). The row
                     stays one line you can open — the prompt, the parameters,
                     the result — and the picture gets its own card under it:
                     the nebula while it is being painted, then the picture
                     itself. Inside the row it was a block at the width of the
                     text, which read as a broken tool. `{#key}` gives every
                     call its own card, so a second image starts again instead
                     of inheriting the first one's state. -->
                {#key tc.id ?? `${tc.name}:${tc.args}`}
                  <GeneratedMedia
                    tool={tc.name}
                    args={tc.args}
                    output={tc.output ?? ''}
                    status={tc.status}
                  />
                {/key}
              {/if}
            {/if}
          {/each}
        {/if}

        {#if msg.role === 'assistant' && msg.attachments?.length}
          <div class="att-row side-artifacts">
            {#each msg.attachments as att}
              <button
                class="artifact-card {CHIP_COLOR[att.type] ?? 'card-accent'}"
                data-artifact-id={att.id}
                onclick={() => clickAtt(att)}
              >
                <div class="art-icon"><Icon name={CHIP_ICON[att.type] ?? 'package'} size={20} /></div>
                <div class="art-body">
                  <div class="art-name">{att.name}</div>
                  <div class="art-meta">{att.type.toUpperCase()} • Click to view</div>
                </div>
                <div class="art-dl">
                  <svg viewBox="0 0 16 16" fill="currentColor"><path d="M.5 9.9a.5.5 0 0 1 .5.5v2.5a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-2.5a.5.5 0 0 1 1 0v2.5a2 2 0 0 1-2 2H2a2 2 0 0 1-2-2v-2.5a.5.5 0 0 1 .5-.5z"/><path d="M7.646 11.854a.5.5 0 0 0 .708 0l3-3a.5.5 0 0 0-.708-.708L8.5 10.293V1.5a.5.5 0 0 0-1 0v8.793L5.354 8.146a.5.5 0 1 0-.708.708l3 3z"/></svg>
                </div>
              </button>
            {/each}
          </div>
        {/if}

        <!-- The artifact card sits under the turn's text and tool calls, not above
             them: the card is the result of the call above it, and the answer
             is what the reader came for. A long answer would push it out of view. -->
        <!-- Sources last, under everything the turn produced: the answer first,
             then what it rests on. -->
        <Citations citations={extractCitations(msg.toolCalls)} />

        {#if showsActions(msg)}
          <div class="msg-actions">
            <button
              type="button"
              class="msg-action"
              class:copied={copiedMsgId === msg.id}
              onclick={() => copyResponse(msg)}
              aria-label={copiedMsgId === msg.id ? copy.copied : copy.copyResponse}
              title={copiedMsgId === msg.id ? copy.copied : copy.copyResponse}
            >
              {#if copiedMsgId === msg.id}
                <svg viewBox="0 0 16 16" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 8.5 6.5 12 13 4.5"/></svg>
              {:else}
                <svg viewBox="0 0 16 16" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.4" aria-hidden="true"><rect x="5.5" y="5.5" width="8" height="8" rx="1.5"/><path d="M10.5 5.5V3.5a1.5 1.5 0 0 0-1.5-1.5H3.5A1.5 1.5 0 0 0 2 3.5V9a1.5 1.5 0 0 0 1.5 1.5h2"/></svg>
              {/if}
            </button>
          </div>
        {/if}
      </div>
    </div>
  {/if}
{/each}

<!-- The run's live card: plan gate, progress, and — only while the report has
     no card of its own — the finished run. Once the report message carries its
     own card the two are twins, title and takeaway both, stacked one on top of
     the other. The one anchored to the transcript is the one that survives a
     reload, so that is the one that stays. -->
{#if app.researchCard && !reportCardShown}
  <div class="msg-wrap research-card-wrap">
    <div class="msg-ava ai"><img src="/favicon.png" alt="AI" style="width:100%;height:100%;object-fit:contain;padding:4px" /></div>
    <div class="msg-body">
      <ResearchCard card={app.researchCard} />
    </div>
  </div>
{/if}

{#if (generating || compacting) && !awaitingUserGate()}
  <div class="msg-wrap typing-indicator-wrap">
    <div class="msg-ava ai"><img src="/favicon.png" alt="AI" style="width:100%;height:100%;object-fit:contain;padding:4px" /></div>
    <div class="msg-body">
      {#if queued}
        <div class="compacting-note">
          <span class="compacting-spinner"></span>
          <span>{copy.localSlotsQueued}</span>
        </div>
      {:else if compacting}
        <div class="compacting-note">
          <span class="compacting-spinner"></span>
          <span>{copy.compactingNote}</span>
        </div>
      {:else if ws.pendingDeepResearch}
        <div class="researching-note">
          <span class="researching-spinner"></span>
          <span>{copy.researching}</span>
        </div>
      {:else if runningTool}
        <!-- The TUI names the running tool and counts the seconds; the dots
             alone say nothing during a long call. -->
        <div class="tool-running-note">
          <span class="tool-running-spinner"></span>
          <span>{formatToolProgress(runningTool.name, secondsSince(runningTool.startedAt, nowMs), copy)}</span>
        </div>
      {:else}
        <div class="typing-indicator">
          <span class="typing-dot"></span>
          <span class="typing-dot"></span>
          <span class="typing-dot"></span>
        </div>
      {/if}
    </div>
  </div>
{/if}

<style>
.msg-wrap {
  display: flex; gap: 16px;
  padding: 8px 40px;
  max-width: 920px; width: 100%; align-self: center;
  animation: msg-enter 0.35s ease-out both;
}
.msg-wrap.user { flex-direction: row-reverse; }

.msg-ava {
  width: 28px; height: 28px; border-radius: 50%;
  flex-shrink: 0; margin-top: 2px;
  display: flex; align-items: center; justify-content: center;
  font-size: 12px;
  transition: transform 0.2s ease;
}
.msg-wrap:hover .msg-ava { transform: scale(1.05); }
.msg-ava.ai {
  background: linear-gradient(135deg, color-mix(in srgb, var(--accent) 28%, transparent), rgba(167,139,250,0.15));
  border: 1px solid color-mix(in srgb, var(--accent) 35%, transparent); color: var(--accent);
  box-shadow: 0 2px 8px color-mix(in srgb, var(--accent) 12%, transparent);
}
.msg-ava.hu {
  background: var(--surface-3); border: 1px solid var(--border-2);
  color: var(--text-2); font-weight: 600;
}

.msg-body { flex: 1; min-width: 0; }
.msg-meta {
  font-size: 11px; color: var(--text-3); margin-bottom: 6px;
  letter-spacing: 0.01em;
}
.msg-wrap.user .msg-meta { text-align: right; }

/* Typing indicator */
.typing-indicator-wrap {
  animation: fade-in 0.3s ease;
}
.research-card-wrap {
  animation: fade-in 0.3s ease;
}

/* The finished report, standing in for itself in the transcript. Green like
   the done state of the research card it replaces, so the eye reads them as
   the same thing at different moments. */
.report-card {
  display: flex;
  align-items: center;
  gap: 12px;
  width: min(480px, 100%);
  padding: 12px 14px;
  border: 1px solid rgba(74, 222, 128, 0.32);
  border-radius: 12px;
  background: linear-gradient(135deg, rgba(74, 222, 128, 0.07), rgba(74, 222, 128, 0.02)), var(--surface-2);
  color: var(--text);
  cursor: pointer;
  font: inherit;
  text-align: left;
  transition: transform 0.18s ease, border-color 0.18s ease;
}
.report-card:hover {
  transform: translateY(-2px);
  border-color: rgba(74, 222, 128, 0.55);
}
.report-card-icon { font-size: 18px; flex-shrink: 0; line-height: 1; }
.report-card-body {
  display: flex; flex-direction: column; gap: 3px;
  flex: 1; min-width: 0;
}
.report-card-title {
  font-size: 13px; font-weight: 700;
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
}
.report-card-takeaway {
  font-size: 11.5px; color: var(--text-2);
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
}
.report-card-open {
  flex-shrink: 0;
  padding: 5px 10px; border-radius: 999px;
  background: rgba(74, 222, 128, 0.14);
  color: var(--green);
  font-size: 11px; font-weight: 700;
}

.typing-indicator {
  display: inline-flex; align-items: center; gap: 4px;
  padding: 10px 16px; border-radius: 12px;
  background: var(--surface-2); border: 1px solid var(--border);
}
.typing-dot {
  width: 7px; height: 7px; border-radius: 50%;
  background: var(--accent);
  animation: typing-bounce 1.4s ease-in-out infinite;
}
.typing-dot:nth-child(2) { animation-delay: 0.16s; }
.typing-dot:nth-child(3) { animation-delay: 0.32s; }

/* Compaction — transient "compacting…" affordance (replaces the dots). */
.compacting-note {
  display: inline-flex; align-items: center; gap: 9px;
  padding: 9px 15px; border-radius: 12px;
  background: var(--surface-2); border: 1px solid var(--border);
  font-size: 12.5px; color: var(--text-2); font-style: italic;
}

/* Deep Research pending — "Investigando…" affordance (replaces the dots). */
.researching-note {
  display: inline-flex; align-items: center; gap: 9px;
  padding: 9px 15px; border-radius: 12px;
  background: color-mix(in srgb, var(--accent) 8%, transparent);
  border: 1px solid color-mix(in srgb, var(--accent) 35%, transparent);
  font-size: 12.5px; color: var(--accent); font-weight: 600;
}
.researching-spinner {
  width: 12px; height: 12px; border-radius: 50%; flex-shrink: 0;
  border: 2px solid color-mix(in srgb, var(--accent) 25%, transparent); border-top-color: var(--accent);
  animation: compacting-spin 0.7s linear infinite;
}
.compacting-spinner {
  width: 12px; height: 12px; border-radius: 50%; flex-shrink: 0;
  border: 2px solid var(--border); border-top-color: var(--accent);
  animation: compacting-spin 0.7s linear infinite;
}
@keyframes compacting-spin { to { transform: rotate(360deg); } }

/* A tool running — its name and the seconds it has been at it (the TUI's
   footer reading, in the web). Same geometry as the notes above. */
.tool-running-note {
  display: inline-flex; align-items: center; gap: 9px;
  padding: 9px 15px; border-radius: 12px;
  background: var(--surface-2); border: 1px solid var(--border);
  font-size: 12.5px; color: var(--text-2);
}
.tool-running-spinner {
  width: 12px; height: 12px; border-radius: 50%; flex-shrink: 0;
  border: 2px solid var(--border); border-top-color: var(--accent);
  animation: compacting-spin 0.7s linear infinite;
}

/* Compaction marker — distinct, overlaid on the background (NOT a chat bubble). */
.compaction-marker {
  display: flex; align-items: center; gap: 10px;
  margin: 16px 6px; user-select: none;
}
/* Same column as the messages, and indented past the avatar so the note lines
   up with the text of the bubbles instead of hugging the left edge. */
.system-note-wrap {
  max-width: 920px; width: 100%; align-self: center;
  padding: 4px 40px 4px calc(40px + 28px + 16px);
  box-sizing: border-box;
}
.system-note {
  display: grid; grid-template-columns: max-content 1fr;
  column-gap: 14px; row-gap: 4px; align-items: baseline;
  padding: 10px 14px;
  font-size: 13px; line-height: 1.5; color: var(--text-2);
  border-left: 2px solid var(--border);
  background: color-mix(in srgb, var(--text-3) 6%, transparent);
  border-radius: 0 8px 8px 0;
  user-select: text;
}
/* A passing host notice (a provider retry, a mode switch). With answers in
   cards it sits straight on the background; with answers on the background it
   takes a pill so it still reads as "not the assistant" (decided 02-11). */
.system-note.host-notice {
  display: block; padding: 2px 0;
  background: transparent; border-left: none; border-radius: 0;
  font-size: 12.5px; font-style: italic; color: var(--text-3);
}
:global(:root[data-answer-style="plain"]) .system-note.host-notice {
  display: inline-block; padding: 3px 12px;
  border: 1px dashed var(--border); border-radius: 999px;
  background: color-mix(in srgb, var(--text-3) 6%, transparent);
}
/* Slash-command answer. Only as wide as what it says, so it never reads as a
   message: a message fills the column, a command leaves a small receipt. */
.msg-ava.cmd {
  border-radius: 8px;
  background: var(--surface-2); border: 1px solid var(--border);
  color: var(--text-3); font-family: var(--font-mono); font-weight: 600;
}
.msg-wrap.command:hover .msg-ava { transform: none; }
.cmd-card {
  display: inline-flex; flex-direction: column;
  max-width: 100%; min-width: min(260px, 100%);
  border: 1px solid var(--border); border-radius: 10px;
  background: color-mix(in srgb, var(--text-3) 5%, transparent);
  overflow: hidden;
  user-select: text;
}
.cmd-line {
  display: flex; align-items: baseline; gap: 8px;
  padding: 7px 12px;
  border-bottom: 1px solid var(--border);
  background: color-mix(in srgb, var(--text-3) 7%, transparent);
  font-family: var(--font-mono); font-size: 12.5px; color: var(--text);
}
/* Inline code inside a message gets a tinted pill; here the whole block is
   already code, so the pill would be a bar across every row. */
.msg-wrap.command .cmd-card code {
  background: none; border: 0; padding: 0; border-radius: 0;
  color: var(--text); font-family: var(--font-mono);
}
.cmd-line code { font-size: inherit; overflow-wrap: anywhere; }
.cmd-prompt { color: var(--accent); }
.cmd-out {
  display: grid; grid-template-columns: max-content 1fr;
  column-gap: 14px; row-gap: 4px; align-items: baseline;
  padding: 9px 12px;
  font-size: 13px; line-height: 1.5; color: var(--text-2);
}
/* With answers straight on the background there is no avatar column, so the
   command drops its own and starts on the same edge as the answer text. */
:global(:root[data-answer-style="plain"]) .msg-wrap.command .msg-ava { display: none; }
.note-text { grid-column: 1 / -1; white-space: pre-wrap; }
.has-heading .note-text:first-child { color: var(--text-3); margin-bottom: 2px; }
.note-cmd {
  font-family: var(--font-mono); font-size: 12px;
  color: var(--text); white-space: nowrap;
}
.note-desc { color: var(--text-2); }
/* A command's card (`/status`, `/cost`): one row per figure. The label column
   is as wide as the longest label, so the values line up and are compared
   without reading the words again. */
.card-rows {
  display: grid; grid-template-columns: max-content 1fr;
  column-gap: 16px; row-gap: 5px; align-items: baseline;
  margin: 0; padding: 9px 12px;
  font-size: 13px; line-height: 1.5;
}
.card-row { display: contents; }
.card-rows dt { color: var(--text-3); }
.card-rows dd { margin: 0; color: var(--text); font-family: var(--font-mono); overflow-wrap: anywhere; }
.card-note {
  padding: 0 12px 9px;
  font-size: 12px; line-height: 1.45; color: var(--text-3);
}
@media (max-width: 640px) {
  .system-note-wrap { padding: 4px 12px; }
  .system-note { grid-template-columns: 1fr; }
  .cmd-out { grid-template-columns: 1fr; }
  .note-desc { margin-bottom: 4px; }
}
.compaction-rule {
  flex: 1; height: 1px;
  background: linear-gradient(to right, transparent, var(--border) 40%, var(--border) 60%, transparent);
}
.compaction-text {
  font-size: 11px; font-weight: 600; letter-spacing: 0.05em;
  text-transform: uppercase; white-space: nowrap;
  color: var(--text-3);
}
/* Expandable variant: the summary/report a compaction left behind. */
.compaction-details { user-select: text; }
.compaction-details > .compaction-text {
  cursor: pointer; white-space: normal;
}
.compaction-body {
  margin: 8px auto 0; max-width: 640px;
  padding: 10px 14px; border-radius: 10px;
  background: var(--surface-2); border: 1px solid var(--border);
  font-size: 12.5px; line-height: 1.5; color: var(--text-2);
  white-space: pre-wrap; text-transform: none; letter-spacing: normal;
}

/* Runtime-authored user-role turn: present, readable, and visibly not the user. */
.injected-note {
  border-left: 2px solid var(--border);
  padding: 6px 0 6px 12px;
  margin: 8px 6px;
  font-size: 12.5px;
  color: var(--text-3);
}
.injected-note summary {
  cursor: pointer; user-select: none;
  font-weight: 600; letter-spacing: 0.02em;
}
.injected-body {
  margin-top: 6px;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}

/* Attachment chips */
.att-row { display: flex; flex-wrap: wrap; gap: 5px; margin-bottom: 6px; }
/* Start-aligned: a chip must not stretch to the height of a thumbnail next to it.
   Centred, though: the file cards are 44px and a photo is 120, and a row of
   cards hanging from the photo's top edge looks like a mistake. */
.msg-wrap.user .att-row { justify-content: flex-end; align-items: center; }

.att-card {
  display: inline-flex; align-items: center; gap: 9px;
  padding: 7px 11px 7px 7px; border-radius: 10px;
  font-size: 12.5px; font-weight: 500; cursor: pointer;
  background: var(--surface-2); font-family: inherit;
  transition: all 0.2s cubic-bezier(0.4, 0, 0.2, 1);
  border: 1px solid var(--border);
  color: var(--text);
  box-shadow: 0 2px 8px rgba(0,0,0,0.15);
}
.att-card:hover { border-color: var(--border-2); transform: translateY(-2px); }
/* An image is the photo, not a tile with a caption. The composer's thumbnail,
   a bit larger because here it is part of the message. */
.att-card.att-card-img {
  width: 120px; height: 120px;
  padding: 0; border: none; border-radius: 12px;
  background: transparent; box-shadow: none;
  overflow: hidden;
}
.att-img { display: block; width: 100%; height: 100%; object-fit: cover; }
/* The family's colour lives in the square behind the icon, never in the card. */
.att-kind {
  flex: 0 0 auto;
  width: 28px; height: 28px;
  display: flex; align-items: center; justify-content: center;
  border-radius: 8px;
}
/* The artifact card's tints (a published file, not a chat attachment). */
.chip-green  { background: rgba(74,222,128,0.08);  border-color: rgba(74,222,128,0.25);  color: var(--green);  }
.chip-yellow { background: rgba(251,191,36,0.08);  border-color: rgba(251,191,36,0.25);  color: var(--yellow); }
.chip-blue   { background: rgba(96,165,250,0.08);  border-color: rgba(96,165,250,0.25);  color: var(--blue);   }
.chip-red    { background: rgba(248,113,113,0.08); border-color: rgba(248,113,113,0.25); color: var(--red);    }
.chip-accent { background: color-mix(in srgb, var(--accent) 8%, transparent); border-color: color-mix(in srgb, var(--accent) 25%, transparent); color: var(--accent); }
.chip-dim    { background: rgba(255,255,255,0.04); border-color: rgba(255,255,255,0.1);  color: var(--text-2); }

.att-name-txt {
  max-width: 180px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.dl-icon {
  width: 10px; height: 10px;
  margin-left: 2px;
  opacity: 0.6;
  transition: opacity 0.2s;
}
.att-card:hover .dl-icon { opacity: 1; }

/* Artifact Cards (Model Outputs) */
.side-artifacts {
  margin-top: 10px;
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(220px, 1fr));
  gap: 12px;
}

.canvas-artifact-card {
  width: min(420px, 100%);
  margin-top: 10px;
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 12px 13px;
  border: 1px solid color-mix(in srgb, var(--accent) 28%, transparent);
  border-radius: 8px;
  background:
    linear-gradient(135deg, rgba(41, 51, 118, 0.92), rgba(72, 51, 132, 0.78)),
    var(--surface-2);
  color: #f4f2ff;
  cursor: pointer;
  font: inherit;
  text-align: left;
  box-shadow: 0 10px 28px rgba(0, 0, 0, 0.24);
  transition: transform 0.18s ease, border-color 0.18s ease, box-shadow 0.18s ease;
}
.canvas-artifact-card:hover {
  transform: translateY(-2px);
  border-color: rgba(185, 172, 255, 0.56);
  box-shadow: 0 14px 34px rgba(0, 0, 0, 0.32), 0 0 22px color-mix(in srgb, var(--accent) 13%, transparent);
}
.canvas-art-icon {
  width: 30px;
  height: 30px;
  display: grid;
  place-items: center;
  border-radius: 7px;
  background: rgba(255, 255, 255, 0.12);
  color: #d9d2ff;
  flex-shrink: 0;
}
.canvas-art-icon svg {
  width: 15px;
  height: 15px;
}
.canvas-art-body {
  display: flex;
  flex-direction: column;
  min-width: 0;
  flex: 1;
}
.canvas-art-name {
  font-size: 13px;
  font-weight: 700;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.canvas-art-meta {
  margin-top: 3px;
  font-size: 10px;
  color: rgba(244, 242, 255, 0.68);
  letter-spacing: 0.05em;
}
.canvas-art-open {
  padding: 5px 9px;
  border-radius: 999px;
  background: rgba(255, 255, 255, 0.16);
  color: #fff;
  font-size: 11px;
  font-weight: 700;
  flex-shrink: 0;
}

.artifact-card {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 12px;
  background: var(--surface-2);
  border: 1px solid var(--border);
  border-radius: 12px;
  cursor: pointer;
  transition: all 0.25s cubic-bezier(0.4, 0, 0.2, 1);
  text-align: left;
  font-family: inherit;
  position: relative;
  overflow: hidden;
}

/* Arrived from Settings → Files: say which card is the one. An upload's card is
   its file, so a card gets the same signal. */
.artifact-card.artifact-focus,
.att-card.artifact-focus {
  outline: 2px solid var(--accent);
  outline-offset: 2px;
  animation: artifact-focus-pulse 0.8s ease-in-out 2;
}
@keyframes artifact-focus-pulse {
  50% { box-shadow: 0 0 0 6px color-mix(in srgb, var(--accent) 22%, transparent); }
}

/* Arrived from «Buscar a fondo»: the row the fragment came from says so. */
.msg-wrap.message-focus {
  outline: 2px solid var(--accent);
  outline-offset: 3px;
  border-radius: var(--r-sm);
  animation: artifact-focus-pulse 0.8s ease-in-out 2;
}

.artifact-card::before {
  content: '';
  position: absolute;
  inset: 0;
  background: radial-gradient(circle at top right, color-mix(in srgb, var(--accent) 8%, transparent), transparent 70%);
  opacity: 0;
  transition: opacity 0.3s;
}

.artifact-card:hover {
  border-color: color-mix(in srgb, var(--accent) 40%, transparent);
  transform: translateY(-3px) scale(1.01);
  box-shadow: 0 8px 24px rgba(0,0,0,0.25), 0 0 20px color-mix(in srgb, var(--accent) 10%, transparent);
  background: var(--surface-3);
}

.artifact-card:hover::before {
  opacity: 1;
}

.art-icon {
  width: 40px;
  height: 40px;
  background: color-mix(in srgb, var(--accent) 12%, transparent);
  border-radius: 10px;
  display: flex;
  align-items: center;
  justify-content: center;
  font-size: 20px;
  flex-shrink: 0;
  border: 1px solid color-mix(in srgb, var(--accent) 20%, transparent);
  transition: transform 0.3s;
}

.artifact-card:hover .art-icon {
  transform: scale(1.1) rotate(5deg);
  background: color-mix(in srgb, var(--accent) 20%, transparent);
}

.art-body { flex: 1; min-width: 0; }

.art-name {
  font-size: 13.5px;
  font-weight: 600;
  color: var(--text);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  margin-bottom: 2px;
}

.art-meta {
  font-size: 10px;
  text-transform: uppercase;
  letter-spacing: 0.05em;
  color: var(--text-3);
  font-weight: 700;
}

.art-dl {
  width: 32px;
  height: 32px;
  display: flex;
  align-items: center;
  justify-content: center;
  color: var(--text-3);
  opacity: 0.4;
  transition: all 0.2s;
}
.art-dl svg { width: 14px; height: 14px; }
.artifact-card:hover .art-dl { opacity: 1; color: var(--accent); transform: scale(1.1); }

/* Tool calls */
.tool-row {
  background: var(--bg); border: 1px solid var(--border);
  border-radius: var(--r-sm); margin: 3px 0;
  font-size: 12px; font-family: var(--font-mono);
  transition: all 0.2s ease;
  animation: scale-pop 0.25s ease-out;
}
.tool-summary {
  display: flex; align-items: center; gap: 8px;
  width: 100%; padding: 7px 12px;
  background: none; border: none; cursor: pointer;
  color: inherit; font: inherit; text-align: left;
}
.tool-chevron { color: var(--text-3); flex-shrink: 0; width: 10px; }
.tool-row .tool-approval { margin: 0; padding: 0 12px 8px; }
.tool-detail {
  border-top: 1px solid var(--border);
  padding: 8px 12px 10px;
  display: flex; flex-direction: column; gap: 4px;
}
.tool-detail-label { color: var(--text-3); font-size: 11px; margin-top: 4px; }
.tool-detail-label:first-child { margin-top: 0; }
.tool-detail-text {
  margin: 0; padding: 8px;
  max-height: 320px; overflow: auto;
  background: var(--surface); border-radius: var(--r-sm);
  color: var(--text-2);
  white-space: pre-wrap; overflow-wrap: anywhere;
}
.tool-detail-note { color: var(--text-3); }
.tool-failed { color: var(--red); }
.tool-row:hover {
  border-color: var(--border-2);
  background: var(--surface);
}
.tool-row.awaiting {
  border-color: color-mix(in srgb, var(--accent) 45%, transparent);
  background: color-mix(in srgb, var(--accent) 4%, transparent);
  animation: glow-pulse 2s ease-in-out infinite;
}

.tool-approval { display: flex; gap: 5px; margin-left: auto; flex-shrink: 0; flex-wrap: wrap; }
.risk-warning { width: 100%; color: #ef4444; font-weight: bold; font-size: 0.85em; padding: 2px 0; }
/* `set_config` (lote 135d): the diff the person says yes to. Wide, because it
   is the one thing in the card that has to be read, and neutral in colour
   because it is keys and values, not good and bad. */
.config-preview {
  width: 100%;
  border: 1px solid var(--border);
  border-radius: var(--r-sm);
  background: var(--surface);
  padding: 6px 8px;
  font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
  font-size: 11px;
}
.config-preview-file { color: var(--text-2); margin-bottom: 4px; word-break: break-all; }
.config-preview-lines { white-space: pre-wrap; word-break: break-word; color: var(--text-2); }
.config-preview-lines .added { color: var(--green); }
.config-preview-lines .removed { color: #ef4444; }
.config-preview-hint { color: var(--text-3); margin-top: 4px; }
.btn-allow, .btn-deny {
  padding: 4px 12px; border-radius: 6px;
  font-size: 11px; font-weight: 600; cursor: pointer;
  font-family: inherit; border: 1px solid; transition: all 0.15s;
}
.btn-allow {
  background: rgba(74,222,128,0.1); border-color: rgba(74,222,128,0.35);
  color: var(--green);
}
.btn-allow:hover { background: rgba(74,222,128,0.2); transform: translateY(-1px); }
.btn-deny {
  background: rgba(248,113,113,0.1); border-color: rgba(248,113,113,0.3);
  color: var(--red);
}
.btn-deny:hover { background: rgba(248,113,113,0.2); transform: translateY(-1px); }
/* Skill load note. Same geometry as .tool-row so it keeps the transcript's
   rhythm, but tinted with the accent and carrying no status badge, no
   approval buttons and no pulse — it must read as "the agent found the right
   instructions", never as an error, a warning or something awaiting the user. */
.skill-note {
  display: flex; align-items: center; gap: 8px;
  background: var(--accent-soft); border: 1px solid var(--border);
  border-radius: var(--r-sm); padding: 7px 12px; margin: 3px 0;
  font-size: 12px; font-family: var(--font-mono);
  animation: scale-pop 0.25s ease-out;
}
.skill-note-icon  { flex-shrink: 0; }
.skill-note-label { color: var(--text-2); flex-shrink: 0; }
/* The name is the payload — the answer to "which skill is this coming from" —
   so it gets the weight and the colour. */
.skill-note-name  {
  color: var(--accent); font-weight: 600;
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
}

.tool-name { color: var(--accent-light); font-weight: 600; }
/* A shell call is the order alone, in the middle's own face: it is what ran,
   not a tool that was called. The `$` comes with the text (toolArgs.ts). */
.tool-shell-command {
  color: var(--text-1); font-family: var(--font-mono); flex: 1;
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
}
.tool-args { color: var(--text-3); flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.tool-ok   { color: var(--green); font-size: 11px; margin-left: auto; white-space: nowrap; }
.tool-ok.tool-failed { color: var(--red); }

/* The job's own failure, standing where the log stopped. Same weight as the
   conversation around it, not a bubble: nobody said it, the run did. */
.job-failed-card {
  max-width: min(640px, 100%);
  border: 1px solid rgba(248, 113, 113, 0.32);
  border-radius: 10px;
  background: rgba(248, 113, 113, 0.07);
  overflow: hidden;
}
.job-failed-head {
  display: flex;
  align-items: center;
  gap: 7px;
  padding: 8px 12px;
  font-size: 12px;
  font-weight: 600;
  color: var(--red, #f87171);
  background: rgba(248, 113, 113, 0.1);
  border-bottom: 1px solid rgba(248, 113, 113, 0.2);
}
.job-failed-head svg { width: 14px; height: 14px; flex-shrink: 0; }
.job-failed-body {
  padding: 10px 12px;
  font-family: var(--mono, ui-monospace, monospace);
  font-size: 11.5px;
  line-height: 1.5;
  color: var(--text-2);
  white-space: pre-wrap;
  word-break: break-word;
  max-height: 200px;
  overflow: auto;
}

.error-bubble {
  margin-top: 8px;
  max-width: min(640px, 100%);
  border: 1px solid rgba(248, 113, 113, 0.32);
  border-radius: 10px;
  background: rgba(248, 113, 113, 0.07);
  overflow: hidden;
}
.error-bubble-head {
  display: flex;
  align-items: center;
  gap: 7px;
  padding: 8px 12px;
  font-size: 12px;
  font-weight: 600;
  color: var(--red, #f87171);
  background: rgba(248, 113, 113, 0.1);
  border-bottom: 1px solid rgba(248, 113, 113, 0.2);
}
.error-bubble-head svg { width: 14px; height: 14px; flex-shrink: 0; }
.error-bubble-body {
  padding: 10px 12px;
  font-family: var(--mono, ui-monospace, monospace);
  font-size: 11.5px;
  line-height: 1.5;
  color: var(--text-2);
  white-space: pre-wrap;
  word-break: break-word;
  max-height: 200px;
  overflow: auto;
}
/* The retry beside the sentence: same words, same bubble, one more try. */
.error-retry {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  min-height: 34px;
  padding: 5px 12px;
  border: 1px solid rgba(248, 113, 113, 0.4);
  border-radius: 7px;
  background: transparent;
  color: var(--text);
  font-family: inherit;
  font-size: 12px;
  cursor: pointer;
}
.error-retry:hover { background: rgba(248, 113, 113, 0.14); }
/* The second way out, and the one file at a time: quieter than the plain retry
   because «Reintentar» is still the first thing to try. Both wrap on a 390 px
   phone instead of running off the card. */
.error-retry-alt { border-style: dashed; color: var(--text-2); }
.error-retry-alt:hover { color: var(--text); }
.error-retry:disabled {
  opacity: 0.45;
  cursor: not-allowed;
  background: transparent;
}
.error-actions {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  padding: 0 12px 10px;
}
.error-drops {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  padding: 0 12px 8px;
}
.error-drop {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  max-width: 100%;
  min-height: 30px;
  padding: 4px 8px;
  border: 1px solid rgba(248, 113, 113, 0.3);
  border-radius: 999px;
  background: rgba(248, 113, 113, 0.06);
  color: var(--text-2);
  font-family: inherit;
  font-size: 11.5px;
  cursor: pointer;
}
.error-drop:hover { color: var(--text); border-color: rgba(248, 113, 113, 0.55); }
.error-drop-name {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.error-drop svg { width: 11px; height: 11px; flex-shrink: 0; }
.error-hint {
  margin: 0;
  padding: 0 12px 10px;
  font-size: 11.5px;
  line-height: 1.45;
  color: var(--text-2);
}

:global(.md-hr) {
  border: none;
  border-top: 1px solid var(--border-2);
  margin: 16px 0;
}

/* Thinking block */
.think-block {
  margin-bottom: 5px;
  border: 1px solid color-mix(in srgb, var(--accent) 20%, transparent);
  border-radius: var(--r-sm);
  background: color-mix(in srgb, var(--accent) 3%, transparent);
  transition: all 0.3s;
}
.think-block.pulse {
  border-color: color-mix(in srgb, var(--accent) 40%, transparent);
  box-shadow: 0 0 12px color-mix(in srgb, var(--accent) 10%, transparent);
}
.think-toggle {
  display: flex; align-items: center; gap: 6px;
  width: 100%; padding: 7px 10px;
  background: transparent; border: none; cursor: pointer;
  color: var(--text-3); font-size: 11.5px; font-family: inherit;
  text-align: left; transition: color 0.15s;
}
.think-toggle:hover { color: var(--accent); }
.think-icon { color: var(--accent); font-size: 10px; }
.think-lbl { flex-shrink: 0; }
.think-spinner {
  width: 12px; height: 12px; border-radius: 50%;
  border: 2px solid color-mix(in srgb, var(--accent) 20%, transparent);
  border-top-color: var(--accent);
  animation: spin 0.8s linear infinite;
  margin-left: 4px;
}
.think-arr {
  width: 9px; height: 9px; margin-left: auto; flex-shrink: 0;
  transition: transform 0.2s ease;
  transform: rotate(-90deg);
}
.think-arr.open { transform: rotate(0deg); }
.think-content {
  padding: 8px 12px 10px;
  font-size: 12px; color: var(--text-3); line-height: 1.55;
  border-top: 1px solid color-mix(in srgb, var(--accent) 12%, transparent);
  font-style: italic;
  overflow: hidden;
}

/* Bubble */
.bubble {
  padding: 12px 16px; border-radius: 14px;
  line-height: 1.6; font-size: 14.5px;
  background: var(--surface-2); border: 1px solid var(--border);
  transition: border-color 0.2s;
  word-break: break-word;
  overflow-wrap: anywhere;
}
.msg-wrap:hover .bubble {
  border-color: var(--border-2);
}
/* The «teach me» button under a bubble whose key is masked (lote 222): quiet,
   on the message's own side, next to the text it is about. */
.key-toggle {
  margin-top: 4px;
  align-self: flex-start;
  background: none;
  border: none;
  padding: 2px 4px;
  font-size: 11.5px;
  color: var(--muted);
  cursor: pointer;
}
.key-toggle:hover {
  color: var(--accent);
  text-decoration: underline;
}
/* User bubble: glassmorphism — frosted accent glass over the chat background,
   with a top inset highlight + soft shadow so it reads as a raised pane rather
   than a flat fill. Keeps the accent tint so a user turn is still recognisable. */
.msg-wrap.user .bubble {
  background: linear-gradient(135deg, color-mix(in srgb, var(--accent) 16%, transparent), color-mix(in srgb, var(--accent) 5%, transparent));
  backdrop-filter: blur(12px) saturate(150%);
  -webkit-backdrop-filter: blur(12px) saturate(150%);
  border-color: rgba(255,255,255,0.16);
  box-shadow: 0 4px 18px rgba(80,60,160,0.14), inset 0 1px 0 rgba(255,255,255,0.10);
}

/* Mobile: WhatsApp/ChatGPT-style layout. The speaker avatar (+ its 16px gap and
   the wide 40px side padding) ate most of the width on a ~396px viewport. Drop
   the avatar; keep a notable side margin so a right-aligned user turn and a
   left-aligned assistant turn read as clearly opposite sides. The assistant
   keeps near-full width so code blocks and tables aren't crushed. */
@media (max-width: 640px) {
  .msg-wrap { padding: 7px 16px; gap: 0; }
  .msg-ava { display: none; }
  .msg-wrap.user .msg-body { max-width: 85%; }
}

/* Estilo de las respuestas = "plain" (preferencia): la respuesta del asistente
   va directa sobre el fondo, sin tarjeta ni avatar. Solo afecta al asistente;
   el usuario y el modo "card" (por defecto) no cambian. */
:global(:root[data-answer-style="plain"]) .msg-wrap.assistant .msg-ava { display: none; }
:global(:root[data-answer-style="plain"]) .msg-wrap.assistant .bubble {
  background: transparent;
  border-color: transparent;
  box-shadow: none;
  backdrop-filter: none;
  -webkit-backdrop-filter: none;
  padding: 0;
}
:global(:root[data-answer-style="plain"]) .msg-wrap.assistant:hover .bubble {
  border-color: transparent;
}

/* Action row under a finished assistant answer. Only "Copiar" for now. */
.msg-actions {
  display: flex; align-items: center; justify-content: flex-start;
  margin-top: 4px; min-height: 26px;
  opacity: 0; transition: opacity 0.15s ease;
}
.msg-wrap:hover .msg-actions,
.msg-actions:focus-within { opacity: 1; }
@media (hover: none) { .msg-actions { opacity: 1; } }
.msg-action {
  display: inline-flex; align-items: center; justify-content: center;
  width: 26px; height: 26px; padding: 0;
  border: none; background: none; cursor: pointer;
  color: var(--text-3); border-radius: 6px;
}
.msg-action:hover { color: var(--text); }
.msg-action:focus-visible { outline: 2px solid var(--accent); outline-offset: 1px; }
.msg-action.copied { color: var(--text); }

/* Inside bubble: code blocks rendered via @html */
:global(.bubble code) {
  font-family: var(--font-mono); font-size: 12.5px;
  background: rgba(255,255,255,0.06); padding: 1px 5px; border-radius: 4px;
}
:global(.bubble pre) {
  font-family: var(--font-mono); font-size: 12px; line-height: 1.6;
  background: var(--bg); border: 1px solid var(--border);
  border-radius: var(--r-sm); padding: 10px 13px; margin-top: 8px;
  overflow-x: auto; white-space: pre;
}
.msg-wrap :global(pre) {
  background: var(--bg); border: 1px solid var(--border);
  border-radius: 0 0 var(--r-sm) var(--r-sm);
  padding: 12px; font-family: var(--font-mono); font-size: 12.5px;
  overflow-x: auto; margin-top: 0; line-height: 1.5;
}
.msg-wrap :global(.pre-lang) {
  background: var(--surface); border: 1px solid var(--border); border-bottom: none;
  border-radius: var(--r-sm) var(--r-sm) 0 0;
  padding: 4px 8px 4px 12px; font-size: 11px; font-family: var(--font-mono); color: var(--text-3);
  text-transform: uppercase; font-weight: 600; letter-spacing: 0.05em;
  margin-top: 10px;
  width: 100%; border-bottom: 1px solid var(--border);
  display: flex; align-items: center; justify-content: space-between; gap: 8px;
}
.msg-wrap :global(.code-copy) {
  display: inline-flex; align-items: center; gap: 5px;
  background: transparent; border: 1px solid var(--border); border-radius: 6px;
  padding: 2px 8px; cursor: pointer; color: var(--text-3);
  font-family: var(--font-mono); font-size: 10px; font-weight: 600;
  text-transform: none; letter-spacing: 0; line-height: 1.4;
  transition: color .12s ease, border-color .12s ease, background .12s ease;
}
.msg-wrap :global(.code-copy:hover) {
  color: var(--text); border-color: var(--accent); background: color-mix(in srgb, var(--accent) 8%, transparent);
}
.msg-wrap :global(.code-copy.copied) {
  color: var(--accent); border-color: var(--accent);
}
.msg-wrap :global(.code-copy svg) { flex-shrink: 0; }
.msg-wrap :global(.code-run) {
  display: inline-flex; align-items: center; gap: 5px;
  background: transparent; border: 1px solid var(--border); border-radius: 6px;
  padding: 2px 8px; cursor: pointer; color: var(--text-3);
  font-family: var(--font-mono); font-size: 10px; font-weight: 600;
  text-transform: none; letter-spacing: 0; line-height: 1.4;
  transition: color .12s ease, border-color .12s ease, background .12s ease;
}
.msg-wrap :global(.code-run:hover) {
  color: var(--accent); border-color: var(--accent); background: color-mix(in srgb, var(--accent) 8%, transparent);
}
.msg-wrap :global(.code-run svg) { flex-shrink: 0; }
.msg-wrap :global(code) {
  background: color-mix(in srgb, var(--accent) 10%, transparent); color: var(--accent);
  padding: 2px 5px; border-radius: 4px; font-family: var(--font-mono); font-size: 0.88em;
}
.msg-wrap :global(pre code) {
  background: transparent; color: var(--text-2); padding: 0; border-radius: 0;
}
.msg-wrap :global(ul), .msg-wrap :global(ol) {
  padding-left: 24px; margin: 4px 0;
}
.msg-wrap :global(li) {
  margin-bottom: 3px; line-height: 1.55;
}
.msg-wrap :global(blockquote) {
  border-left: 3px solid color-mix(in srgb, var(--accent) 40%, transparent);
  padding-left: 12px; margin: 6px 0;
  color: var(--text-3); font-style: italic;
}
.msg-wrap :global(h1), .msg-wrap :global(h2), .msg-wrap :global(h3) {
  margin: 10px 0 5px; color: var(--text); font-weight: 600;
}
/* Citations and the source list a research report ends with. */
.msg-wrap :global(sup.cite) {
  line-height: 0;
  font-size: 0.72em;
  margin-left: 1px;
}
.msg-wrap :global(sup.cite a) {
  color: var(--accent);
  text-decoration: none;
  padding: 0 2px;
  border-radius: 3px;
  background: var(--accent-soft);
}
.msg-wrap :global(sup.cite a:hover) {
  background: var(--accent);
  color: #fff;
}
.msg-wrap :global(ul.report-sources) {
  list-style: none;
  padding-left: 0;
  margin: 6px 0;
  display: flex;
  flex-direction: column;
  gap: 5px;
}
/* Flex, not grid: a site with no favicon.ico has its <img> remove itself, and
   a fixed icon column would leave a hole exactly where the icon isn't. */
.msg-wrap :global(li.report-source) {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 2px 6px;
  margin: 0;
}
.msg-wrap :global(li.report-source .src-n) {
  color: var(--text-3);
  font-size: 0.85em;
  min-width: 1.5em;
  text-align: right;
  font-variant-numeric: tabular-nums;
}
.msg-wrap :global(li.report-source .src-favicon) {
  width: 14px;
  height: 14px;
  border-radius: 3px;
  align-self: center;
}
.msg-wrap :global(li.report-source .src-text) {
  flex: 1 1 12ch;
  min-width: 0;
}
.msg-wrap :global(li.report-source .src-url) {
  flex: 1 0 100%;
  margin-left: calc(1.5em + 6px);
  color: var(--text-3);
  font-size: 0.85em;
  text-decoration: none;
  overflow-wrap: anywhere;
}
.msg-wrap :global(li.report-source .src-url:hover) {
  color: var(--accent);
  text-decoration: underline;
}

.msg-wrap :global(h1) { font-size: 1.25em; }
.msg-wrap :global(h2) { font-size: 1.15em; }
.msg-wrap :global(h3) { font-size: 1.05em; }

/* Tables */
.msg-wrap :global(.table-wrap) {
  overflow-x: auto;
  margin: 8px 0;
  border-radius: var(--r-sm);
  border: 1px solid var(--border);
}
.msg-wrap :global(table) {
  width: 100%;
  border-collapse: collapse;
  font-size: 13px;
}
.msg-wrap :global(th), .msg-wrap :global(td) {
  padding: 8px 12px;
  border: 1px solid var(--border);
  text-align: left;
}
.msg-wrap :global(th) {
  background: var(--surface);
  font-weight: 600;
  color: var(--text-2);
}
.msg-wrap :global(tr:nth-child(even)) {
  background: rgba(0, 0, 0, 0.02);
}
.msg-wrap.assistant :global(tr:nth-child(even)) {
  background: rgba(255, 255, 255, 0.02);
}
.msg-wrap :global(a) { color: var(--accent); text-decoration: none; }
.msg-wrap :global(a:hover) { text-decoration: underline; }

/* Agent asked the user a question. */
.ask-card {
  padding: 12px 15px; border-radius: 10px;
  background: color-mix(in srgb, var(--accent-soft) 70%, transparent);
  border: 1px solid rgba(124,106,247,0.4);
  align-self: stretch;
  margin-top: 10px;
}
.ask-label { font-size: 11px; color: var(--accent); font-weight: 600; text-transform: uppercase; letter-spacing: 0.04em; margin-bottom: 5px; }
.ask-card :global(p) { margin: 0; font-size: 13px; line-height: 1.55; color: var(--text); white-space: pre-wrap; }
.ask-hint { margin-top: 6px; font-size: 11.5px; color: var(--text-3); }

/* Job stopped by the user. */
.stopped-card {
  padding: 10px 14px; border-radius: 8px;
  background: color-mix(in srgb, var(--surface-2) 60%, transparent);
  border: 1px dashed var(--border);
  color: var(--text-2); font-size: 12.5px; align-self: stretch;
  margin-top: 10px;
}

/* Coder job opened a PR — mirrors coder/Pipeline.svelte's .pr-card. */
.pr-card {
  padding: 14px 16px; border-radius: 12px;
  background: rgba(74, 222, 128, 0.04);
  border: 1px solid rgba(74, 222, 128, 0.15);
  display: flex; flex-direction: column; gap: 9px;
  align-self: stretch; margin-top: 10px;
}
.pr-title { font-size: 13px; font-weight: 600; color: var(--green); }
.pr-link {
  display: inline-flex; align-items: center; justify-content: center;
  padding: 7px 12px; border-radius: 8px; width: fit-content;
  background: color-mix(in srgb, var(--green) 15%, transparent);
  color: var(--green); font-size: 12.5px; font-weight: 500;
  text-decoration: none; transition: all 0.2s ease;
  border: 1px solid rgba(74, 222, 128, 0.2);
}
.pr-link:hover { background: var(--green); color: black; }
</style>
