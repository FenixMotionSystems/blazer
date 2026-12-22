<script lang="ts">
  import Icon from '$lib/components/ui/Icon.svelte';
  import { onDestroy, onMount, tick, untrack } from 'svelte';
  import { fly } from 'svelte/transition';
  import { copyFor } from '$lib/i18n';
  import { composerDrafts, draftKeyFor, NEW_CHAT_DRAFT_KEY, storeDraft, takeDraft } from '$lib/composerDrafts';
  import ModelChip          from '$lib/components/chat/ModelChip.svelte';
  import { design } from '$lib/stores/design.svelte';
  import AttachPopover      from '$lib/components/ui/AttachPopover.svelte';
  import { requestCompact, sendChatMessage, stopGeneration } from '$lib/stores/ws.svelte';
  import { app, ensureCanvasState, requestChatSearchFocus, ensureActiveChatSessionId, updateActiveChatSession, toggleDeepResearch, startNewChat, setChatSessionMetadata } from '$lib/stores/app.svelte';
  import { setChatModeForChat } from '$lib/stores/sessionPrefs.svelte';
  import { conn, serverAssetUrl, serverFetch, effectiveServerUrl, isServerMode as isServerConnectionMode, persistConfig, probeServer } from '$lib/stores/connection.svelte';
  import { applyModelSelection, applyEffortSelection, applyProviderSelection, openModelModal } from '$lib/stores/modelSelection.svelte';
  import { runSlash, type SlashDeps } from '$lib/chat/commands';
  import { fetchSessionStatus, type SessionPair } from '$lib/chat/statusCard';
  import { selectedPair } from '$lib/stores/sessionModel.svelte';
  import { sessionCost } from '$lib/stores/sessionCost.svelte';
  import { fetchSessionCost } from '$lib/sessionCost';
  import { fetchRecap } from '$lib/chat/recap';
  import { cleanSessionTitle, renameSessionOnServer } from '$lib/sessionRename';
  import { APP_HOST } from '$lib/runtime';
  import { CHAT_MODES, CHAT_MODE_DESCRIPTION, type ChatMode } from '$lib/chat/chatModes';
  import { applySlashPick, moveSlashIndex, slashMenuItems, type SlashMenuItem } from '$lib/chat/slashMenu';
  import LibraryPicker from '$lib/components/chat/LibraryPicker.svelte';
  import { adoptLibraryItem } from '$lib/stores/library.svelte';
  import {
    MAX_LIBRARY_ATTACHMENTS,
    applyMentionPick,
    attachmentFromItem,
    canAddMore,
    mentionQuery,
  } from '$lib/chat/mentionMenu';
  import type { LibraryChat, LibraryItem } from '$lib/artifactLibrary';
  import { hasSoftKeyboard } from '$lib/softKeyboard';
  import { sendKindFor, type SendKind } from '$lib/sendShortcut';
  import type { InjectionDelivery } from '$lib/messageQueue';
  import { composerSend } from '$lib/chat/composerSend';
  import { attachmentIcon, attachmentKind, attachmentTint } from '$lib/attachments';
  import type { AttachType, Attachment } from '$lib/types';
  import {
    MAX_VOICE_SECONDS,
    VoiceMeter,
    VoiceNoteError,
    encodeWav,
    formatElapsed,
    prepareVoiceSamples,
  } from '$lib/voiceNote';
  import { DictationJob, insertDictated, toBase64 } from '$lib/dictation';
  import { pushToast } from '$lib/stores/toasts.svelte';
  import { makeQuote, normalizeQuoteText, withQuotes, type QuoteBlock } from '$lib/chat/quotes';

  let {
    placeholder,
    sendLabel,
    showStop = false,
    showAttachments = true,
    showTools = true,
    slashCommands = false,
    draftKey: draftKeyOverride,
    remoteSession = false,
    onsend,
    onstop,
    onaside
  }: {
    placeholder?: string;
    sendLabel?: string;
    showStop?: boolean;
    showAttachments?: boolean;
    /** The canvas and Deep Research buttons: they act on THIS window, so a
     *  composer writing somewhere else (a remote session) leaves them out. */
    showTools?: boolean;
    slashCommands?: boolean;
    /** The chat this composer writes for, when it is not `app.activeChatId`
     *  (a remote session). Left out, the window's open chat is the one. */
    draftKey?: string;
    /** A session that runs on somebody's computer: its TUI has no queue, so
     *  Enter is read at the next safe point and the hint must not promise one. */
    remoteSession?: boolean;
    onsend?: (text: string, attachments: Attachment[], opts?: { delivery?: InjectionDelivery }) => boolean | void;
    onstop?: () => void;
    /** `/btw`: open the margin on this chat. The panel lives in the pane, so
     *  the composer only says that somebody asked for one. */
    onaside?: (question: string) => void;
  } = $props();

  // The draft belongs to the open chat. ChatPane does not key this component by
  // session, so without this the text typed in one chat stayed in the box after
  // switching to another. draftKey is the chat `text` and `pending` belong to.
  const currentDraftKey = () => draftKeyOverride ?? draftKeyFor(app.activeChatId);

  /** The project the `@` picker offers: the one this conversation is in.
   *  A brand-new chat inherits the project that is open; a chat with none asks
   *  for the loose library, never for «other projects» (lote 87). */
  function libraryProject(): string {
    const key = currentDraftKey();
    const session = app.chatSessions.find((entry) => entry.id === key);
    if (session) return session.projectSlug ?? '';
    return key === NEW_CHAT_DRAFT_KEY ? (app.activeProjectSlug ?? '') : '';
  }
  let draftKey = currentDraftKey();
  const initialDraft = takeDraft(composerDrafts, draftKey);
  let text = $state(initialDraft.text);
  let pending: Attachment[] = $state(initialDraft.pending);
  /** Selections waiting above the text (encargo 268). They are part of the
   *  draft, so a chat switch carries them the way it carries the words. */
  let quotes: QuoteBlock[] = $state(initialDraft.quotes);
  /** The blocks shown folded (clamped to two lines) until clicked open. */
  let expandedQuotes = $state<ReadonlySet<string>>(new Set());
  let taEl = $state<HTMLTextAreaElement | null>(null);

  // Runs when the open chat changes. The outgoing draft is saved here, not in a
  // teardown: a teardown can run in the middle of a write to `text` and read the
  // value from before it, which saved a message that had just been sent as a draft.
  $effect(() => {
    const key = currentDraftKey();
    untrack(() => {
      if (key === draftKey) return;
      // Changing chat mid-recording cancels the take and releases the mic
      // (lote 233): a note never lands in a chat it was not spoken in.
      cancelVoiceNote();
      // A dictation already being heard goes on: its words land in the draft
      // of the chat it was said in.
      dictation = null;
      storeDraft(composerDrafts, draftKey, { text, pending, quotes });
      const next = takeDraft(composerDrafts, key);
      draftKey = key;
      text = next.text;
      pending = next.pending;
      quotes = next.quotes;
      void tick().then(autoGrow);
    });
  });
  onDestroy(() => {
    disposed = true;
    releaseVoiceMic();
    storeDraft(composerDrafts, draftKey, { text, pending, quotes });
  });

  /** Applies a change to the attachments of the chat an upload started in. When
   *  that chat is no longer open the change goes to its saved draft, so a finished
   *  upload never lands in whichever chat is open now. */
  function changePendingFor(key: string, change: (list: Attachment[]) => Attachment[]) {
    if (key === draftKey) {
      pending = change(pending);
      return;
    }
    const saved = takeDraft(composerDrafts, key);
    storeDraft(composerDrafts, key, { text: saved.text, pending: change(saved.pending), quotes: saved.quotes });
  }
  // The slash menu: it opens on "/" and narrows with the word being typed,
  // listing the orders this chat runs (never the TUI's, which it does not
  // understand). Escape closes it until the next keystroke.
  let slashIndex = $state(0);
  let slashDismissed = $state(false);
  const slashItems = $derived(slashCommands ? slashMenuItems(text, app.locale) : []);
  const slashOpen = $derived(!slashDismissed && slashItems.length > 0);
  const slashSelected = $derived(slashOpen ? Math.min(Math.max(slashIndex, 0), slashItems.length - 1) : -1);

  function pickSlash(item: SlashMenuItem) {
    text = applySlashPick(item);
    slashDismissed = true;
    slashIndex = 0;
    void tick().then(() => {
      autoGrow();
      taEl?.focus();
    });
  }

  function onComposerInput() {
    // Every keystroke is a fresh intention: the menu comes back after Escape,
    // and the highlight returns to the first row that matches.
    slashDismissed = false;
    slashIndex = 0;
    autoGrow();
    openMentionFromCursor();
  }

  // The @ selector. `null` is closed; a string is the filter it opened with,
  // taken from whatever had been typed after the `@`.
  let mentionFilter = $state<string | null>(null);

  /**
   * `@` at the start of a word opens the library selector. Nothing is taken
   * out of the sentence yet: the `@…` stays where it was typed, the selector
   * filters by it, and only picking something removes it, so a person who
   * closes the selector keeps the words they wrote.
   *
   * A session that runs on somebody's computer has no pile on this server to
   * adopt from, so the selector stays out of its way instead of failing later.
   * A chat that has not been sent yet is not refused: the chip mints the chat's
   * id when the item is picked, the way an upload does.
   */
  function openMentionFromCursor() {
    if (!showAttachments) return;
    if (!isServerConnectionMode(conn.config) || app.activeRemoteId) return;
    const cursor = taEl?.selectionStart ?? text.length;
    const mention = mentionQuery(text, cursor);
    if (!mention) {
      // The word is over — a space, or no `@` left — so there is nothing to
      // filter by and the selector goes away.
      mentionFilter = null;
      return;
    }
    // Ten files a message, the same cap the core puts on citations. Said once,
    // when the selector is asked for, not on every letter typed after it.
    if (!canAddMore(pending.length)) {
      if (mentionFilter === null) {
        uploadError = copy.libraryMax.replace('{count}', String(MAX_LIBRARY_ATTACHMENTS));
        setTimeout(() => { uploadError = null; }, 6000);
      }
      mentionFilter = null;
      return;
    }
    mentionFilter = mention.query;
  }

  function closeMentionPicker() {
    mentionFilter = null;
    void tick().then(() => taEl?.focus());
  }

  /** Picking an item adopts it into this chat and shows its chip here; the
   *  message is sent with the id the server just minted, like an upload. The
   *  `@…` the selector opened on leaves the sentence now, and not before. */
  async function pickFromLibrary(item: LibraryItem, _chat: LibraryChat) {
    mentionFilter = null;
    const mention = mentionQuery(text, taEl?.selectionStart ?? text.length);
    if (mention) {
      text = applyMentionPick(text, mention);
      void tick().then(() => autoGrow());
    }
    const sessionId = app.activeChatId ?? ensureActiveChatSessionId();
    if (!sessionId) return;
    try {
      const adopted = await adoptLibraryItem(sessionId, item);
      addAttachment(sessionId, {
        id: adopted.id,
        ...attachmentFromItem(item),
        name: adopted.name,
        kind: adopted.kind,
        mimeType: adopted.mimeType,
      });
    } catch (error) {
      uploadError = copy.libraryAddFailed.replace('{error}', String(error));
      setTimeout(() => { uploadError = null; }, 6000);
    }
  }

  let uploadError = $state<string | null>(null);
  /** An attachment without a server id yet can't be sent. */
  const uploadInFlight = $derived(pending.some((att) => att.uploading));
  /** Files being read or uploaded right now. Counted by `uploadFiles` before its
   *  first `await`, so a paste that has not produced its chip yet still holds
   *  the Send key back (lote 138). */
  let preparing = $state(0);
  /** What Enter says when it is refused because something is still on its way. */
  let preparingNotice = $state<string | null>(null);
  /** Thumbnail URLs that failed to load (server unreachable, file already gone).
   *  Without this the tile would show the browser's broken-image glyph instead of
   *  falling back to the type icon. */
  let thumbFailed: string[] = $state([]);

  // Mobile (≤768px): the whole toolbar (Adjuntar / Canvas / Investigar)
  // collapses into a single dropdown (spec §B1 "UX decision").
  let mobileToolsOpen = $state(false);
  /** The permission-mode menu, which the chip in the toolbar opens. */
  let modeMenuOpen = $state(false);
  /** The near-miss order the last Enter answered (lote 222, punto 8): the
   *  same line submitted again goes to the model as typed. Component state,
   *  never stored — a reopened chat suggests from scratch. */
  let nearMissRemembered = $state<string | null>(null);
  /** The three ways to send while the agent works, on a phone with no Ctrl. */
  let sendMenuOpen = $state(false);

  /** Enter types a newline on a touch keyboard and sends on a physical one.
   *  Note this is NOT the ≤768px breakpoint the toolbar uses: that one is about
   *  how much room there is, and it answers "phone" for a narrow desktop window
   *  and "desktop" for a phone in the browser's desktop mode. Which keyboard the
   *  user is typing on is a different question — see $lib/softKeyboard. */
  let softKeyboard = $state(false);

  onMount(() => {
    // Re-run on change: plugging a mouse into a tablet flips the primary pointer,
    // and the hint has to stop promising Shift+Enter the moment it stops working.
    const coarse = window.matchMedia('(pointer: coarse)');
    const detect = () => {
      softKeyboard = hasSoftKeyboard({
        matches: (query) => window.matchMedia(query).matches,
        userAgentData: (navigator as Navigator & { userAgentData?: { mobile?: boolean } }).userAgentData,
        userAgent: navigator.userAgent,
      });
    };
    detect();
    coarse.addEventListener('change', detect);
    return () => coarse.removeEventListener('change', detect);
  });

  function toggleCanvas() {
    const canvas = ensureCanvasState();
    if (canvas.active) {
      canvas.active = false;
      canvas.userClosed = true;
    } else {
      // Reopen last canvas or create empty state
      if (canvas.canvases.length > 0 && !canvas.activeCanvasId) {
        canvas.activeCanvasId = canvas.canvases[canvas.canvases.length - 1].id;
      }
      canvas.active = true;
      canvas.userClosed = false;
    }
  }

  function pickFilesAnyType() {
    const input = document.createElement('input');
    input.type = 'file';
    input.multiple = true;
    input.accept = '*/*';
    input.onchange = (e) => {
      const files = (e.target as HTMLInputElement).files;
      if (!files || files.length === 0) return;
      void uploadFiles(Array.from(files));
    };
    input.click();
  }

  /** The phone's toolbar has no room for a menu: the row steps to the next
   *  mode, and its label already says which one is in force. */
  function cycleChatMode() {
    const at = CHAT_MODES.indexOf(app.chatMode);
    setChatModeForChat(CHAT_MODES[(at + 1) % CHAT_MODES.length] as ChatMode);
  }

  function onDocClickMobileTools() {
    mobileToolsOpen = false;
    modeMenuOpen = false;
    sendMenuOpen = false;
  }

  // "Type anywhere" — when a printable key is pressed while no input/textarea/
  // contenteditable has focus, redirect focus to the chat input.
  onMount(() => {
    function onDocKeydown(e: KeyboardEvent) {
      // Only single printable characters (length === 1), no modifier combos
      if (e.key.length !== 1) return;
      if (e.ctrlKey || e.metaKey || e.altKey) return;

      // Don't steal focus if another interactive element already has it
      const active = document.activeElement;
      if (active && (
        active.tagName === 'INPUT' ||
        active.tagName === 'TEXTAREA' ||
        (active as HTMLElement).isContentEditable
      )) return;

      // Don't redirect if a modal is open
      if (app.modal !== null) return;

      // Don't redirect if currently generating (user may want to stop with keyboard)
      if (app.isGenerating) return;

      if (!taEl) return;
      e.preventDefault();
      taEl.focus();
      // Append the pressed character so the user doesn't have to re-type it
      text += e.key;
      // Trigger height recalculation
      setTimeout(() => autoGrow(), 0);
    }

    document.addEventListener('keydown', onDocKeydown);
    return () => document.removeEventListener('keydown', onDocKeydown);
  });

  function addAttachment(key: string, att: Attachment) {
    changePendingFor(key, (list) => [...list, att]);
  }
  function removeAtt(i: number) {
    pending = pending.filter((_, idx) => idx !== i);
  }

  // ── Citas (encargo 268): a selection from the transcript, offered by the
  // pane's floating button, waits here as a block above the text. On send it
  // leaves as `> …` lines before the message (see withQuotes), so the queue, an
  // edit, a reload and a retry carry it the way they carry the words.

  /** Adds a selection as a quote block. `false` when there is nothing to quote
   *  or the same words are already waiting — quoting twice would send twice. */
  export function addQuote(raw: string): boolean {
    const text = normalizeQuoteText(raw);
    if (!text) return false;
    if (quotes.some((quote) => quote.text === text)) return false;
    quotes = [...quotes, makeQuote(text)];
    // The words are next: the box takes the focus so the person can type.
    void tick().then(() => taEl?.focus());
    return true;
  }

  function removeQuote(id: string) {
    quotes = quotes.filter((quote) => quote.id !== id);
  }

  function toggleQuote(id: string) {
    const next = new Set(expandedQuotes);
    if (next.has(id)) next.delete(id);
    else next.add(id);
    expandedQuotes = next;
  }

  function attachmentPreviewUrl(att: Attachment): string | undefined {
    if (att.previewUrl) return serverAssetUrl(att.previewUrl);
    // A session on the person's computer has no workspace here: the bytes came
    // in with the message, already a `data:` URL.
    if (att.dataUrl) return att.dataUrl;
    if (!att.id || !app.activeChatId) return undefined;
    const base = effectiveServerUrl();
    return serverAssetUrl(`${base}/api/files/download/${app.activeChatId}/${att.id}`);
  }
  function previewAtt(att: Attachment) {
    if (att.type !== 'img' && att.type !== 'pdf' && att.type !== 'aud') return;
    app.modal = {
      type: att.type,
      name: att.name,
      url: attachmentPreviewUrl(att),
    };
  }

  // ── Nota de voz (lote 233): grabar audio como adjunto, sin dictado ─────────
  //
  // El botón sale solo si el modelo elegido admite audio (las capacidades que
  // el servidor publica por proveedor, las mismas que pinta el selector) y los
  // adjuntos están permitidos. Graba con MediaRecorder, suelta el micro en
  // todos los caminos, decodifica con el AudioContext propio y entrega el WAV
  // de `voiceNote` por el camino de siempre (`uploadFiles`). Un audio por
  // mensaje: con uno ya en la caja el botón queda desactivado y lo dice.

  /** ¿El par de este turno admite audio? La misma lectura que ModelChip. */
  const turnAudioSupported = $derived.by(() => {
    if (!isServerConnectionMode(conn.config)) return false;
    const pair = turnPair();
    const providerId = pair?.providerId ?? conn.backend?.activeProviderId;
    const provider = conn.backend?.providers.find((p) => p.id === providerId);
    const model = pair?.model ?? provider?.activeModel ?? conn.caps.agentModel ?? '';
    if (!provider || !model) return false;
    return (provider.modelCapabilities?.[model] ?? []).includes('audio');
  });

  const micAvailable = $state(
    typeof navigator !== 'undefined' && !!navigator.mediaDevices?.getUserMedia,
  );
  const voiceSupported = $derived(showAttachments && turnAudioSupported);
  /** Con qué pasa el servidor la voz a texto, o `null` si no puede. */
  const dictationEar = $derived(
    isServerConnectionMode(conn.config) ? (conn.caps.dictationEar ?? null) : null,
  );
  /** Un micro para las dos cosas (lote 240): la nota, si el modelo oye; el
   *  texto, si oye el servidor. Se elige al acabar de hablar. */
  const micSupported = $derived(voiceSupported || dictationEar !== null);
  /** Esperando el permiso del micro (todavía no hay grabación que enseñar). */
  let voicePending = $state(false);
  /** Un audio ya está en la caja: la nota nueva no cabe en el mismo mensaje. */
  const hasAudioPending = $derived(
    pending.some((att) => att.kind === 'audio' || att.mimeType?.startsWith('audio/')),
  );
  const noteAllowed = $derived(voiceSupported && !hasAudioPending);
  const micLabel = $derived.by(() => {
    const words = copyFor(app.locale);
    if (!voiceSupported) return words.dictationStart;
    return dictationEar ? words.dictationStartBoth : words.voiceNoteStart;
  });
  const voiceDisabledReason = $derived(
    hasAudioPending && dictationEar === null
      ? copyFor(app.locale).voiceNoteOneAudio
      : voicePending
        ? copyFor(app.locale).voiceNoteRecording
        : micAvailable
          ? null
          : copyFor(app.locale).voiceNoteUnavailable,
  );

  let voiceRecording = $state(false);
  let voiceSeconds = $state(0);
  let voiceStream: MediaStream | null = null;
  let voiceRecorder: MediaRecorder | null = null;
  let voiceChunks: Blob[] = [];
  let voiceTimer: ReturnType<typeof setInterval> | null = null;
  let voiceFinish = $state<HTMLButtonElement | null>(null);
  let voiceToText = $state<HTMLButtonElement | null>(null);
  /** La onda: una altura de 0 a 1 por cada `WAVE_STEP_MS`, la última a la
   *  derecha. Las que no caben se recortan por la izquierda. */
  const WAVE_STEP_MS = 80;
  const WAVE_BARS = 200;
  let voiceLevels = $state<number[]>([]);
  let voiceMeterTimer: ReturnType<typeof setInterval> | null = null;
  let voiceMeterContext: AudioContext | null = null;
  // Marca del intento en curso (revisión, punto 3): `getUserMedia` puede
  // tardar — la ventana de permiso — y mientras tanto la persona cambia de
  // chat, cierra la vista o pulsa otra vez. Cada intento lleva su número;
  // cancelar, desmontar o cambiar de chat lo invalida, y al volver el intento
  // que ya no vale suelta las pistas y no graba en ningún chat.
  let voiceAttempt = 0;
  let voiceChatKey: string | null = null;

  /** Dibuja lo que entra por el micro. Es un adorno de la grabación: si el
   *  navegador no puede medir, la línea se queda plana y la nota sale igual. */
  function startVoiceMeter(stream: MediaStream): void {
    voiceLevels = [];
    try {
      const context = new AudioContext();
      voiceMeterContext = context;
      const analyser = context.createAnalyser();
      analyser.fftSize = 1024;
      context.createMediaStreamSource(stream).connect(analyser);
      const samples = new Float32Array(analyser.fftSize);
      const meter = new VoiceMeter();
      voiceMeterTimer = setInterval(() => {
        analyser.getFloatTimeDomainData(samples);
        voiceLevels = [...voiceLevels, meter.level(samples)].slice(-WAVE_BARS);
      }, WAVE_STEP_MS);
    } catch {
      stopVoiceMeter();
    }
  }

  function stopVoiceMeter(): void {
    if (voiceMeterTimer) {
      clearInterval(voiceMeterTimer);
      voiceMeterTimer = null;
    }
    void voiceMeterContext?.close().catch(() => {});
    voiceMeterContext = null;
    voiceLevels = [];
  }

  /** Suelta el micro y el temporizador, siempre: al terminar, cancelar, fallar
   *  o desmontar. Si queda algo, no es el micro: es un olvido. */
  function releaseVoiceMic(): void {
    stopVoiceMeter();
    // Invalida cualquier intento que siga esperando el permiso: sus pistas,
    // cuando lleguen, se sueltan en `startVoiceNote` sin grabar nada.
    voiceAttempt += 1;
    // Y deja el botón libre: si el permiso se niega después, ese intento ya no
    // es quien para apagar esta marca y el micro quedaría bloqueado.
    voicePending = false;
    if (voiceTimer) {
      clearInterval(voiceTimer);
      voiceTimer = null;
    }
    if (voiceStream) {
      for (const track of voiceStream.getTracks()) track.stop();
      voiceStream = null;
    }
    voiceRecorder = null;
    voiceChunks = [];
    voiceRecording = false;
    voiceSeconds = 0;
  }

  /** Cancela sin enviar: detiene la grabación y suelta el micro. También vale
   *  mientras se espera el permiso (todavía no hay `voiceStream`): invalida
   *  el intento para que, al concederse, las pistas se suelten sin grabar. */
  function cancelVoiceNote(): void {
    voiceAttempt += 1;
    try {
      voiceRecorder?.stop();
    } catch {
      // Ya parado: el suelto de abajo es lo que importa.
    }
    releaseVoiceMic();
  }

  function voiceError(message: string): void {
    uploadError = message;
    setTimeout(() => { uploadError = null; }, 6000);
  }

  /** La toma acabó sin que nadie pulsara nada: se queda en la caja, como nota
   *  si el modelo oye y como texto si no. */
  function keepVoiceTake(): void {
    if (noteAllowed) void finishVoiceNote('attach');
    else void finishDictation();
  }

  async function startVoiceNote(): Promise<void> {
    // Un intento en curso — grabando o esperando el permiso — no admite otro
    // clic: abriría un segundo micro sin dueño.
    if (voiceRecording || voicePending || dictation || voiceDisabledReason) return;
    if (!navigator.mediaDevices?.getUserMedia) {
      voiceError(copyFor(app.locale).voiceNoteUnavailable);
      return;
    }
    const attempt = ++voiceAttempt;
    voicePending = true;
    voiceChatKey = draftKey;
    let stream: MediaStream;
    try {
      stream = await navigator.mediaDevices.getUserMedia({ audio: true });
    } catch (error) {
      if (attempt !== voiceAttempt) return;
      voicePending = false;
      const name = (error as { name?: string })?.name ?? '';
      voiceError(
        name === 'NotAllowedError' || name === 'SecurityError'
          ? copyFor(app.locale).voiceNoteDenied
          : name === 'NotFoundError' || name === 'OverconstrainedError'
            ? copyFor(app.locale).voiceNoteNoDevice
            : copyFor(app.locale).voiceNoteFailed,
      );
      return;
    }
    // El permiso llegó tarde: si el intento ya no vale (cambió el chat, se
    // desmontó o se canceló mientras se esperaba), el micro no tiene dueño:
    // se suelta y no se graba nada, en ningún chat.
    if (attempt !== voiceAttempt || voiceChatKey !== draftKey) {
      for (const track of stream.getTracks()) track.stop();
      // Solo si nadie ha empezado otro intento entre tanto: la marca es suya.
      if (attempt === voiceAttempt) voicePending = false;
      return;
    }
    voicePending = false;
    voiceStream = stream;
    voiceChunks = [];
    let recorder: MediaRecorder;
    try {
      const mime = ['audio/webm;codecs=opus', 'audio/webm', 'audio/mp4', 'audio/ogg']
        .find((type) => typeof MediaRecorder !== 'undefined' && MediaRecorder.isTypeSupported(type));
      recorder = new MediaRecorder(stream, mime ? { mimeType: mime } : undefined);
    } catch {
      for (const track of stream.getTracks()) track.stop();
      releaseVoiceMic();
      voicePending = false;
      voiceError(copyFor(app.locale).voiceNoteFailed);
      return;
    }
    voiceRecorder = recorder;
    recorder.ondataavailable = (event) => {
      if (event.data.size > 0) voiceChunks.push(event.data);
    };
    // Si el grabador falla a mitad (micro desenchufado, punto 6) la barra no
    // puede quedarse grabando: se dice y se suelta el micro.
    recorder.onerror = () => {
      if (!voiceRecording) return;
      releaseVoiceMic();
      voiceError(copyFor(app.locale).voiceNoteFailed);
    };
    // Y si una pista termina sola, se acaba con lo que haya grabado.
    for (const track of stream.getTracks()) {
      track.addEventListener('ended', () => {
        if (voiceRecording) keepVoiceTake();
      });
    }
    recorder.start();
    voiceRecording = true;
    voiceSeconds = 0;
    voiceTimer = setInterval(() => {
      voiceSeconds += 1;
      // El tope de 10 minutos para la toma y la deja adjunta: enviar es cosa
      // de la persona, no del reloj.
      if (voiceSeconds >= MAX_VOICE_SECONDS) keepVoiceTake();
    }, 1000);
    startVoiceMeter(stream);
    void tick().then(() => (voiceFinish ?? voiceToText)?.focus());
  }

  /** Para la grabación, suelta el micro y devuelve la voz lista (16 kHz, nivel y
   *  recorte). `null` cuando no hay nada que valga, y ya se ha dicho por qué. */
  async function closeVoiceTake(recorder: MediaRecorder): Promise<Float32Array | null> {
    // Si el grabador ya paró solo (micro desenchufado, punto 6), su `onstop`
    // ya pasó y nadie lo repetirá: no esperar a un evento que no vendrá.
    if (recorder.state !== 'inactive') {
      const stopped = new Promise<void>((resolve) => {
        recorder.onstop = () => resolve();
      });
      try {
        recorder.stop();
      } catch {
        // Grabación ya parada: seguimos con lo que haya en `voiceChunks`.
      }
      await stopped;
    }
    // Suelta el micro sin tocar los fragmentos: son la toma que se va a usar.
    const chunks = voiceChunks;
    releaseVoiceMic();

    const blob = new Blob(chunks, { type: recorder.mimeType || 'audio/webm' });
    try {
      const buffer = await blob.arrayBuffer();
      const context = new AudioContext();
      try {
        const decoded = await context.decodeAudioData(buffer);
        const channel = decoded.numberOfChannels > 1
          ? mixToMono(decoded)
          : decoded.getChannelData(0).slice();
        return prepareVoiceSamples(channel, decoded.sampleRate);
      } finally {
        void context.close().catch(() => {});
      }
    } catch (error) {
      if (error instanceof VoiceNoteError) {
        voiceError(
          error.kind === 'silence'
            ? copyFor(app.locale).voiceNoteSilence
            : copyFor(app.locale).voiceNoteTooShort,
        );
      } else {
        voiceError(copyFor(app.locale).voiceNoteFailed);
      }
      return null;
    }
  }

  // ── Dictado (lote 240): la misma toma, pasada a texto por el servidor ──────
  //
  // Nunca envía: las palabras caen donde estaba el cursor y la persona las lee.
  // Si la transcripción falla, la toma espera a «Reintentar»; lo dicho no se
  // repite. Y pertenece al chat donde se dictó: si ya no está abierto, el texto
  // va a su borrador.

  interface Dictation {
    key: string;
    at: [number, number];
    job: DictationJob | null;
    failed: boolean;
  }
  let dictation = $state.raw<Dictation | null>(null);
  let dictationRequest: AbortController | null = null;
  let disposed = false;
  const DICTATION_NOTICE_KEY = 'blazer.dictationNotice';

  /** La barra de «pasando a texto» solo tapa la caja del chat donde se dictó. */
  const voiceBarOpen = $derived(voiceRecording || dictation !== null);

  async function transcribe(wav: Uint8Array, key: string, signal: AbortSignal): Promise<string> {
    const res = await serverFetch(`${effectiveServerUrl()}/api/audio/transcribe`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        audio: toBase64(wav),
        format: 'wav',
        ...(key === NEW_CHAT_DRAFT_KEY ? {} : { session: key }),
      }),
      signal,
    });
    const answer = (await res.json().catch(() => ({}))) as { text?: string; error?: string };
    if (!res.ok || typeof answer.text !== 'string') {
      throw new Error(answer.error ?? `HTTP ${res.status}`);
    }
    return answer.text;
  }

  async function finishDictation(): Promise<void> {
    const recorder = voiceRecorder;
    if (!recorder || !voiceRecording) return;
    const take: Dictation = {
      key: draftKey,
      at: [taEl?.selectionStart ?? text.length, taEl?.selectionEnd ?? text.length],
      job: null,
      failed: false,
    };
    dictation = take;
    if (dictationEar === 'api') tellWhereTheVoiceGoes();
    const samples = await closeVoiceTake(recorder);
    if (dictation !== take && take.key === draftKey) return;
    if (!samples) {
      if (dictation === take) dictation = null;
      return;
    }
    take.job = DictationJob.from(samples);
    await runDictation(take);
  }

  async function runDictation(take: Dictation): Promise<void> {
    if (!take.job) return;
    const request = new AbortController();
    dictationRequest = request;
    if (take.key === draftKey) dictation = { ...take, failed: false };
    let said: string;
    try {
      said = await take.job.run((wav) => transcribe(wav, take.key, request.signal));
    } catch {
      if (request.signal.aborted) return;
      if (take.key === draftKey && !disposed) {
        dictation = { ...take, failed: true };
      } else {
        voiceError(copyFor(app.locale).dictationLost);
      }
      return;
    }
    const open = take.key === draftKey && !disposed;
    if (open) dictation = null;
    if (!said) {
      voiceError(copyFor(app.locale).dictationEmpty);
      return;
    }
    if (!open) {
      const saved = takeDraft(composerDrafts, take.key);
      const next = insertDictated(saved.text, take.at[0], take.at[1], said);
      storeDraft(composerDrafts, take.key, { text: next.text, pending: saved.pending, quotes: saved.quotes });
      return;
    }
    const next = insertDictated(text, take.at[0], take.at[1], said);
    text = next.text;
    await tick();
    autoGrow();
    taEl?.focus();
    taEl?.setSelectionRange(next.cursor, next.cursor);
  }

  function discardDictation(): void {
    dictationRequest?.abort();
    dictation = null;
    void tick().then(() => taEl?.focus());
  }

  /** Once per browser: with no ear of its own, the server passes the voice on. */
  function tellWhereTheVoiceGoes(): void {
    try {
      if (localStorage.getItem(DICTATION_NOTICE_KEY)) return;
      localStorage.setItem(DICTATION_NOTICE_KEY, '1');
    } catch {
      return;
    }
    const words = copyFor(app.locale);
    pushToast({ kind: 'info', title: words.dictation, body: words.dictationGoesToApi, sticky: true });
  }

  /** Termina, prepara el WAV y lo sube por el camino de siempre. Con `attach`
   *  (parar) la nota se queda en la caja como un adjunto más y se sigue
   *  escribiendo; con `send` (la flecha) sale ya, con lo que hubiera escrito.
   *  Si falla la subida no se envía, se dice, y lo escrito no se pierde.
   *
   *  La nota pertenece al chat donde se grabó (revisión, punto 4): entre
   *  «terminar» y que acabe la subida cabe cambiar de chat, y entonces no se
   *  sube en otro sitio. Si cambió antes de subir se descarta y se dice; si
   *  cambió durante, `uploadFiles` ya dejó el adjunto en el borrador de su
   *  chat (`changePendingFor`) y no se envía nada en el nuevo, sin decir que
   *  la subida falló. Que un chat nuevo reciba su id al subir no es cambiar
   *  de chat: `uploadFiles` mueve la clave del borrador con él. */
  async function finishVoiceNote(then: 'attach' | 'send'): Promise<void> {
    const recorder = voiceRecorder;
    if (!recorder || !voiceRecording) return;
    // Desde «terminar» la caja está «preparando» (punto 5): un Enter mientras
    // se decodifica no puede mandar el texto sin la nota. La propia llamada a
    // `send` de abajo baja el contador un instante para pasar su puerta.
    preparing += 1;
    let handedOff = false;
    const finishPreparing = () => {
      if (!handedOff) {
        handedOff = true;
        preparing -= 1;
      }
    };
    /** ¿Sigue abierto el chat donde se grabó? La clave nueva de un chat recién
     *  creado cuenta como el mismo: es `uploadFiles` quien la mueve. */
    const stillInChat = () =>
      voiceChatKey === null || voiceChatKey === draftKey || voiceChatKey === app.activeChatId;
    const chatNow = () => voiceChatKey ?? draftKey;
    try {
      const samples = await closeVoiceTake(recorder);
      if (!samples) return;
      const wav = encodeWav(samples);
      // Cambió de chat antes de subir: la nota no se sube en el otro chat.
      if (!stillInChat()) {
        voiceError(copyFor(app.locale).voiceChatChanged);
        return;
      }
      const note = new File([wav as BlobPart], 'nota-voz.wav', { type: 'audio/wav' });
      const beforeIds = new Set(pending.filter((a) => a.id).map((a) => a.id as string));
      const beforeTexts = text;
      const recordedKey = chatNow();
      await uploadFiles([note]);
      // La subida deja el adjunto donde toca (`changePendingFor`): si la
      // persona cambió de chat durante, queda en el borrador de su chat y
      // aquí no se envía nada — y no se dice que la subida falló, porque no
      // falló. Que un chat nuevo recibiera su id al subir cuenta como el
      // mismo chat, no como un cambio.
      const switchedAway =
        app.activeChatId !== null &&
        recordedKey !== NEW_CHAT_DRAFT_KEY &&
        recordedKey !== draftKeyFor(app.activeChatId);
      const landedInDraft = (composerDrafts.get(recordedKey)?.pending ?? []).some(
        (a) => a.id && !beforeIds.has(a.id) && (a.kind === 'audio' || a.mimeType === 'audio/wav'),
      );
      if (switchedAway) {
        // Aterrizó en su chat (o ni siquiera llegó a subir allí): nada que
        // enviar en el nuevo, y nada que decir como fallo.
        return;
      }
      const landed = pending.find(
        (a) => a.id && !beforeIds.has(a.id) && (a.kind === 'audio' || a.mimeType === 'audio/wav'),
      );
      if (!landed) {
        voiceError(copyFor(app.locale).voiceNoteUploadFailed);
        // Lo escrito sigue en la caja: `uploadFiles` no tocó `text`.
        text = beforeTexts;
        return;
      }
      if (then === 'attach') {
        await tick();
        taEl?.focus();
        return;
      }
      // La nota ya está en la caja: se baja `preparing` para que el propio
      // `send` pase su puerta, y se envía con lo que hubiera escrito.
      finishPreparing();
      await send('queue');
    } finally {
      finishPreparing();
    }
  }

  /** Mezcla los canales a mono promediando: la nota es una sola voz. */
  function mixToMono(buffer: AudioBuffer): Float32Array {
    const channels = buffer.numberOfChannels;
    const mixed = new Float32Array(buffer.length);
    for (let c = 0; c < channels; c++) {
      const data = buffer.getChannelData(c);
      for (let i = 0; i < data.length; i++) mixed[i] += data[i] / channels;
    }
    return mixed;
  }

  function onVoiceKeydown(event: KeyboardEvent): void {
    if (event.key !== 'Escape') return;
    if (voiceRecording) {
      event.preventDefault();
      cancelVoiceNote();
      void tick().then(() => taEl?.focus());
    } else if (dictation) {
      event.preventDefault();
      discardDictation();
    }
  }

  // Escape cancels from anywhere while recording (lote 233): the bar's own
  // handler only sees keys pressed inside it, and the focus may be in the box.
  onMount(() => {
    const handler = (event: KeyboardEvent) => onVoiceKeydown(event);
    document.addEventListener('keydown', handler, true);
    return () => document.removeEventListener('keydown', handler, true);
  });

  // Shared upload path for paste and drag-and-drop.
  async function uploadFiles(filesToUpload: File[]) {
    if (filesToUpload.length === 0) return;
    // Counted before the first `await`, so the Send gate is already closed when
    // a large image is still being read: an Enter pressed now would have left
    // it out of the message and the paste would land in the next one (lote 138).
    preparing += 1;
    try {
      // A session that runs on the person's computer has no workspace here: the
      // file travels inside the message instead of being uploaded to the server
      // (design point 8). The PC writes it into the session's own assets.
      if (app.activeRemoteId) {
        await attachForRemoteSession(filesToUpload);
        return;
      }

      if (!app.activeChatId) updateActiveChatSession();
      const sessionId = app.activeChatId ?? ensureActiveChatSessionId();
      if (!sessionId) return;
      // A new chat gets its id here, before the effect above has seen it. The text
      // typed so far is for this chat now, so the draft follows the id rather than
      // being saved away under the new-chat key.
      if (draftKey === NEW_CHAT_DRAFT_KEY) draftKey = sessionId;
      // Where the attachments land when the upload finishes. The user may have
      // switched chats by then.
      const key = sessionId;

      const formData = new FormData();
      for (const file of filesToUpload) {
        formData.append('file', file);
      }

      // Show a chip per file straight away. The server only answers once it has
      // extracted the document's text — ~a minute for a 3000-page datasheet — so
      // without this the UI stayed empty and the upload looked like it had failed
      // (users re-picked the same file over and over).
      const batchId = `up-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
      const placeholders: Attachment[] = filesToUpload.map((file, i) => ({
        tempId: `${batchId}-${i}`,
        type: file.type.includes('pdf') ? 'pdf' : 'doc',
        name: file.name,
        size: formatBytes(file.size),
        sizeBytes: file.size,
        uploading: true,
      }));
      changePendingFor(key, (list) => [...list, ...placeholders]);
      const dropPlaceholders = () => {
        changePendingFor(key, (list) => list.filter((att) => !att.tempId?.startsWith(batchId)));
      };

      try {
        const res = await serverFetch(`${effectiveServerUrl()}/api/files/upload/${sessionId}`, {
          method: 'POST',
          body: formData
        });
        if (!res.ok) throw new Error('Upload failed');
        const data = await res.json();
        dropPlaceholders();
        for (const f of data.files) {
          const id = f.id;
          addAttachment(key, {
            id,
            type: classifyToAttachType(f.kind),
            name: f.originalName ?? f.original_name ?? 'upload',
            size: formatBytes(f.sizeBytes ?? f.size_bytes ?? 0),
            sizeBytes: f.sizeBytes ?? f.size_bytes ?? undefined,
            mimeType: f.mimeType ?? f.mime_type,
            kind: f.kind,
            relativePath: f.relativePath ?? f.relative_path,
            previewUrl: id ? `${effectiveServerUrl()}/api/files/download/${sessionId}/${id}` : undefined,
          });
        }
      } catch (err) {
        // Drop the spinners rather than leaving them stuck forever, and say so.
        dropPlaceholders();
        uploadError = filesToUpload.length === 1
          ? `No se pudo subir ${filesToUpload[0].name}`
          : `No se pudieron subir ${filesToUpload.length} archivos`;
        setTimeout(() => { uploadError = null; }, 6000);
        console.error('File upload err:', err);
      }
    } finally {
      preparing -= 1;
    }
  }

  async function onPaste(e: ClipboardEvent) {
    if (!showAttachments) return;
    const items = e.clipboardData?.items;
    if (!items) return;

    let filesToUpload: File[] = [];
    for (let i = 0; i < items.length; i++) {
      const item = items[i];
      if (item.kind === 'file') {
        const file = item.getAsFile();
        if (file) filesToUpload.push(file);
      }
    }

    if (filesToUpload.length === 0) return;
    e.preventDefault();
    await uploadFiles(filesToUpload);
  }

  let isDragOver = $state(false);

  function onDragOver(e: DragEvent) {
    if (!showAttachments) return;
    if (!e.dataTransfer?.types?.includes('Files')) return;
    e.preventDefault();
    isDragOver = true;
  }

  function onDragLeave(e: DragEvent) {
    // Only clear when leaving the drop zone itself, not a child element.
    if (e.currentTarget === e.target) isDragOver = false;
  }

  async function onDrop(e: DragEvent) {
    if (!showAttachments) return;
    const files = e.dataTransfer?.files;
    if (!files || files.length === 0) return;
    e.preventDefault();
    isDragOver = false;
    await uploadFiles(Array.from(files));
  }

  function formatBytes(bytes: number) {
    if (bytes === 0) return '0 B';
    const k = 1024, sizes = ['B', 'KB', 'MB', 'GB'], i = Math.floor(Math.log(bytes) / Math.log(k));
    return parseFloat((bytes / Math.pow(k, i)).toFixed(1)) + ' ' + sizes[i];
  }

  /** Cap on one attachment sent to a remote session — the same ceiling the TUI
   *  enforces when it writes it to the session, said here first so the file is
   *  not sent to be refused. */
  const REMOTE_ATTACHMENT_MAX_BYTES = 25 * 1024 * 1024;

  function readAsDataUrl(file: File): Promise<string> {
    return new Promise((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => resolve(String(reader.result ?? ''));
      reader.onerror = () => reject(reader.error ?? new Error('read failed'));
      reader.readAsDataURL(file);
    });
  }

  /** The composer for a remote session: each file becomes a `data:` URL with its
   *  name in it, which is what the TUI's order carries (the same shape the server
   *  accepts for its own chats). */
  async function attachForRemoteSession(files: File[]) {
    const copy = copyFor(app.locale);
    for (const file of files) {
      if (file.size > REMOTE_ATTACHMENT_MAX_BYTES) {
        uploadError = `${file.name}: ${copy.remoteAttachmentTooBig.replace('{limit}', String(REMOTE_ATTACHMENT_MAX_BYTES / (1024 * 1024)))}`;
        setTimeout(() => { uploadError = null; }, 6000);
        continue;
      }
      try {
        const raw = await readAsDataUrl(file);
        const comma = raw.indexOf(',');
        const header = comma >= 0 ? raw.slice(5, comma) : (file.type || 'application/octet-stream');
        const payload = comma >= 0 ? raw.slice(comma + 1) : '';
        if (!payload) continue;
        const kind = file.type.startsWith('image/')
          ? 'image'
          : file.type === 'application/pdf'
            ? 'pdf'
            : 'document';
        changePendingFor(draftKey, (list) => [
          ...list,
          {
            type: classifyToAttachType(kind),
            name: file.name,
            size: formatBytes(file.size),
            sizeBytes: file.size,
            mimeType: file.type || 'application/octet-stream',
            kind,
            dataUrl: `data:${header};name=${file.name};base64,${payload}`,
          },
        ]);
      } catch {
        uploadError = `${file.name}: ${copy.remoteAttachmentSendFailed}`;
        setTimeout(() => { uploadError = null; }, 6000);
      }
    }
  }

  function classifyToAttachType(backendKind: string): AttachType {
    const k = (backendKind || '').toLowerCase();
    switch (k) {
      case 'image': return 'img';
      case 'audio': return 'aud';
      case 'pdf': return 'pdf';
      case 'docx': return 'doc';
      case 'spreadsheet': return 'xls';
      case 'presentation': return 'ppt';
      case 'markdown': return 'md';
      case 'code': return 'code';
      default: return 'code';
    }
  }

  function autoGrow() {
    if (!taEl) return;
    taEl.style.height = 'auto';
    taEl.style.height = Math.min(taEl.scrollHeight, 180) + 'px';
  }

  function onKeydown(e: KeyboardEvent) {
    if (slashOpen) {
      if (e.key === 'ArrowDown') {
        e.preventDefault();
        slashIndex = moveSlashIndex(slashSelected, 1, slashItems.length);
        return;
      }
      if (e.key === 'ArrowUp') {
        e.preventDefault();
        slashIndex = moveSlashIndex(slashSelected, -1, slashItems.length);
        return;
      }
      if (e.key === 'Enter' && !e.shiftKey) {
        e.preventDefault();
        pickSlash(slashItems[slashSelected]);
        return;
      }
      if (e.key === 'Escape') {
        e.preventDefault();
        slashDismissed = true;
        return;
      }
    }
    // The three kinds the TUI has (lote 192): Enter leaves the message for the
    // end of the turn, Ctrl+Enter is a «ya» and Ctrl+Shift+Enter cuts the
    // generation and redirects. Anything this does not claim falls through to
    // the textarea, which for Enter means a newline — the only way to write one
    // on a phone.
    const kind = sendKindFor(e, softKeyboard);
    if (kind) {
      e.preventDefault();
      void send(kind);
    }
  }

  function slashDeps(): SlashDeps {
    return {
      isServerMode: () => isServerConnectionMode(conn.config),
      activeProviderId: () => turnPair()?.providerId ?? null,
      activeModel: () => turnPair()?.model ?? conn.config.model ?? null,
      setServerModel: (m) => applyModelSelection(m, turnPair()?.providerId ?? null),
      setServerProvider: (p) => applyProviderSelection(p),
      setDirectModel: (m) => {
        conn.config.model = m;
        persistConfig();
        void probeServer();
      },
      setEffort: (v) =>
        applyEffortSelection(
          turnPair()?.providerId ?? '',
          turnPair()?.model ?? conn.config.model ?? '',
          v,
        ),
      setConnectionMode: (m) => {
        conn.config.mode = m;
        // Leave serverUrl empty on purpose: empty means same-origin (talk to
        // the server that served this page), which is the right default.
        persistConfig();
      },
      compactSession: () => requestCompact(),
      // `/rename`: the same save the sidebar's pencil makes, in the same order:
      // the server first, and the row follows only when it took the title.
      renameChat: async (title) => {
        if (app.activeRemoteId) return { ok: false, reason: 'remote' as const };
        const clean = cleanSessionTitle(title);
        if (!clean) return { ok: false, reason: 'empty' as const };
        const id = app.activeChatId ?? '';
        if (!id) return { ok: false, reason: 'server' as const };
        if (APP_HOST === 'web' && isServerConnectionMode(conn.config)) {
          const outcome = await renameSessionOnServer(
            effectiveServerUrl(),
            id,
            clean,
            serverFetch as unknown as (input: string, init: RequestInit) => Promise<Response>,
          );
          if (outcome.ok) setChatSessionMetadata(id, { title: outcome.title });
          return outcome;
        }
        setChatSessionMetadata(id, { title: clean });
        return { ok: true as const, title: clean };
      },
      // `/recap`: a side call on the server; it never enters the conversation.
      recapChat: () => {
        const id = app.activeChatId ?? '';
        if (!id.trim()) return Promise.resolve(null);
        return fetchRecap(
          effectiveServerUrl(),
          id,
          serverFetch as unknown as (input: string, init: RequestInit) => Promise<Response>,
        );
      },
      // The mode the server applies to this chat's turns: `auto` unless this
      // window chose another, and remembered after a reload.
      currentChatMode: () => app.chatMode,
      setChatMode: (m) => setChatModeForChat(m as ChatMode),
      newChat: () => startNewChat(),
      // `/status`: the pair the next turn will carry, and the session's own
      // figures, measured by the server that holds the transcript.
      sessionPair: () => currentPair(),
      sessionStatus: () =>
        fetchSessionStatus(
          effectiveServerUrl(),
          app.activeChatId ?? '',
          currentPair(),
          serverFetch as unknown as (input: string, init: RequestInit) => Promise<Response>,
        ),
      // `/cost`: asked again now, so the card is the book's figure and not
      // whatever the header happened to cache.
      sessionSpend: async () => {
        const id = app.activeChatId ?? '';
        const cost = await fetchSessionCost(
          effectiveServerUrl(),
          id,
          serverFetch as unknown as (input: string, init: RequestInit) => Promise<Response>,
        );
        return cost ?? (sessionCost.id === id ? sessionCost.cost : null);
      },
      isBusy: () => app.isGenerating,
    };
  }

  /** The provider and model this chat's next turn is sent with: the pair of the
   *  open chat, else the server's default. Choosing a model for a chat never
   *  moves that default (design 2026-11-14-modelo-por-sesion, step 7). */
  function turnPair() {
    return selectedPair(app.activeChatId);
  }

  function currentPair(): SessionPair {
    const pair = turnPair();
    return { providerId: pair?.providerId ?? null, model: pair?.model ?? null };
  }

  /** The card a command drew (`/status`, `/cost`): a picture, not prose. */
  function pushSystemCard(card: import('$lib/types').CommandCard, command: string) {
    app.messages.push({
      id: crypto.randomUUID(),
      role: 'system',
      content: '',
      command,
      card,
      timestamp: new Date().toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }),
    });
  }

  /** The answer to a slash command, kept with the command that asked for it. */
  function pushSystemNote(note: string, command: string) {
    app.messages.push({
      id: crypto.randomUUID(),
      role: 'system',
      content: note,
      command,
      // Same clock format as every other message in the list.
      timestamp: new Date().toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }),
    });
  }

  /** Which of the three kinds this message is (lote 192). Enter queues it for
   *  the end of the turn; Ctrl+Enter and Ctrl+Shift+Enter are the two
   *  injections, and the phone picks any of them in the send button's menu. */
  async function send(delivery: InjectionDelivery = 'queue') {
    // A message never leaves with an attachment still on its way — a chip the
    // server has not registered, or a paste still being read (lote 138). The
    // person is told why the key did nothing; "nothing happened" reads as a
    // broken key.
    const gate = composerSend({
      text,
      attachments: pending.length,
      chipsWaitingForServer: uploadInFlight,
      preparing,
    });
    if (gate === 'empty') return;
    if (gate === 'preparing') {
      preparingNotice = copyFor(app.locale).waitForAttachment;
      setTimeout(() => { preparingNotice = null; }, 3000);
      return;
    }
    // Slash commands
    if (text.trim() === '/canvas') {
      // A real order, like any other line that leaves the box, forgets the
      // near miss the previous Enter answered (the TUI forgets it too).
      nearMissRemembered = null;
      const canvas = ensureCanvasState();
      if (canvas.active) {
        canvas.active = false;
      } else {
        if (canvas.canvases.length > 0 && !canvas.activeCanvasId) {
          canvas.activeCanvasId = canvas.canvases[canvas.canvases.length - 1].id;
        }
        canvas.active = true;
      }
      text = '';
      if (taEl) taEl.style.height = 'auto';
      return;
    }
    // Slash commands answer INSTANTLY and are launchable mid-generation: they
    // never become a chat message and never an injection into the running turn
    // (2026-10-21: "el comando slash responde de forma instantanea, no a la
    // cola"). The guard used to be `!onsend`, but every composer passes
    // `onsend`, so commands never ran anywhere; the main chat opts in instead.
    //
    // Lote 222, punto 8: a near miss answered with its suggestion leaves the
    // line in the composer, and the SAME line submitted again is a person
    // insisting — it skips this branch and goes to the model as typed.
    // Anything else forgets the remembered line.
    const nearMissFirstToken = text.trim().split(/\s+/)[0] ?? '';
    const nearMissInsisted = nearMissFirstToken === nearMissRemembered;
    if (nearMissInsisted) {
      nearMissRemembered = null;
    }
    if (!nearMissInsisted && slashCommands && text.trim().startsWith('/')) {
      nearMissRemembered = null;
      const result = await runSlash(text.trim(), slashDeps(), app.locale);
      if (result.kind !== 'passthrough') {
        if (result.kind === 'answer') pushSystemNote(result.text, text.trim());
        else if (result.kind === 'card') pushSystemCard(result.card, text.trim());
        else if (result.kind === 'compact') {
          // Nothing to paint: the server answers with `compacting` and then
          // `compacted`, which the transcript already knows how to show.
        } else if (result.kind === 'open-model') {
          // The order configures: it opens the control it configures, on the
          // part it names (decided 02-12).
          openModelModal(result.focus);
        } else if (result.kind === 'aside') {
          // The margin opens beside the chat and never inside it: nothing of
          // what is asked there reaches this transcript.
          onaside?.(result.question);
        } else if (result.kind === 'open-mode-menu') {
          // `/mode`: the picker is the chip's own menu, right above the box,
          // with the mode in force marked (13-12, like the TUI). Settings keeps
          // its block; the order stopped travelling there.
          modeMenuOpen = true;
        } else if (result.kind === 'near-miss') {
          // Lote 222, punto 8: the line stays for the person to fix or to
          // insist on; the note says both. Remembering it is what tells the
          // insisted second Enter apart from a fresh typo.
          pushSystemNote(result.text, text.trim());
          nearMissRemembered = result.name;
          if (taEl) taEl.style.height = 'auto';
          return;
        }
        // Only the command text goes: attachments waiting in the composer stay.
        text = '';
        if (taEl) taEl.style.height = 'auto';
        return;
      }
    }
    // Whatever reached here — a plain message, a path, a passthrough order,
    // the insisted near miss — leaves no near miss remembered, exactly like
    // the TUI: a different line in between starts the suggestion over.
    nearMissRemembered = null;
    // Cleared before the hand-off, not after. Sending can switch the open chat (a
    // new chat gets its id here), and the draft effect saves the box's text at
    // that switch. If the box still held the message, it would come back as a draft.
    const words = text.trim();
    const body = withQuotes(quotes, words);
    const attachments = pending;
    const carriedQuotes = quotes;
    text = '';
    pending = [];
    quotes = [];
    if (taEl) taEl.style.height = 'auto';
    const took = onsend
      ? onsend(body, attachments, { delivery })
      : sendChatMessage(body, attachments, { delivery });
    // A surface that did not take the message says so by answering `false`, and
    // the box gets both halves back: a session on somebody's computer cannot
    // carry a file mid-turn, and the file has to wait here for the next turn
    // instead of being thrown away (decision 7.1). The words come back with it —
    // nothing left, so nothing of the message may be lost. The quotes come back
    // as blocks, not as markdown pasted into the text.
    if (took === false) {
      text = words;
      pending = attachments;
      quotes = carriedQuotes;
      void tick().then(autoGrow);
    }
  }

  const copy = $derived(copyFor(app.locale));
</script>

<svelte:document onclick={onDocClickMobileTools} />

<div class="input-zone">
  <div
    class="input-card"
    class:incognito={app.incognito}
    class:drag-over={isDragOver}
    role="group"
    ondragover={onDragOver}
    ondragleave={onDragLeave}
    ondrop={onDrop}
  >
    {#key app.activeChatId}
      {#if app.theme === 'fenix'}
        <!-- La secuencia del fénix (app.css): las luces recorren el borde, se
             apagan, reaparecen de golpe y se quedan fijas. El bloque se monta
             con el tema y con la conversación —el cuadro no se desmonta al
             cambiar de chat, así que la clave es lo que lo hace «aparecer»—;
             en los otros dos temas no existe, así que no hay nada que animar. -->
        <div class="fenix-ring" aria-hidden="true">
          <span class="fenix-glow"></span>
          <span class="fenix-trail"></span>
          <span class="fenix-halo"></span>
          <span class="fenix-edge"></span>
          <span class="fenix-flash"></span>
        </div>
      {/if}
    {/key}
    {#if isDragOver}
      <div class="drop-overlay">
        <svg viewBox="0 0 16 16" fill="currentColor"><path d="M.5 9.9a.5.5 0 0 1 .5.5v2.5a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-2.5a.5.5 0 0 1 1 0v2.5a2 2 0 0 1-2 2H2a2 2 0 0 1-2-2v-2.5a.5.5 0 0 1 .5-.5z"/><path d="M7.646 1.146a.5.5 0 0 1 .708 0l3 3a.5.5 0 0 1-.708.708L8.5 2.707V11.5a.5.5 0 0 1-1 0V2.707L5.354 4.854a.5.5 0 1 1-.708-.708l3-3z"/></svg>
        <span>Suelta para adjuntar</span>
      </div>
    {/if}
    <!-- Pending attachments — a single horizontal strip of fixed-size tiles.
         They used to wrap, and on a phone each filename filled a row, so eight
         files were enough to push the textarea and the send button off screen. -->
    {#if pending.length > 0}
      <div class="pending-atts">
        {#each pending as att, i}
          {@const kind = attachmentKind(att)}
          {@const thumb = !att.uploading && kind === 'image' ? attachmentPreviewUrl(att) : undefined}
          <button
            type="button"
            class="att-tile"
            class:att-tile-img={Boolean(thumb && !thumbFailed.includes(thumb))}
            class:uploading={att.uploading}
            onclick={() => { if (!att.uploading) previewAtt(att); }}
            title={att.uploading ? `${att.name} — extrayendo texto…` : att.name}
          >
            {#if thumb && !thumbFailed.includes(thumb)}
              <!-- A caption over a photo is unreadable at this size, so an image
                   tile is the thumbnail alone and the name lives in the tooltip. -->
              <img
                class="att-thumb"
                src={thumb}
                alt={att.name}
                loading="lazy"
                onerror={() => { thumbFailed = [...thumbFailed, thumb]; }}
              />
            {:else}
              <!-- Anything else is a file card: the icon of its family in a
                   tinted square, then the name. A pill of text made every
                   attachment look like the same word. -->
              <span class="att-kind tint-{attachmentTint(kind)}" aria-hidden="true">
                {#if att.uploading}
                  <span class="chip-spinner" aria-label="Subiendo"></span>
                {:else}
                  <Icon name={attachmentIcon(kind)} size={15} />
                {/if}
              </span>
              <span class="att-name">{att.name}</span>
            {/if}
            <span
              class="chip-rm"
              role="button"
              tabindex="0"
              aria-label={copy.removeAttachment}
              onclick={(event) => { event.stopPropagation(); removeAtt(i); }}
              onkeydown={(event) => {
                if (event.key === 'Enter' || event.key === ' ') {
                  event.preventDefault();
                  event.stopPropagation();
                  removeAtt(i);
                }
              }}>×</span>
          </button>
        {/each}
      </div>
    {/if}

    {#if uploadError}
      <div class="upload-error">{uploadError}</div>
    {/if}
    {#if preparingNotice}
      <div class="upload-note">{preparingNotice}</div>
    {/if}
    {#if mentionFilter !== null}
      <LibraryPicker
        filter={mentionFilter}
        project={libraryProject()}
        takenIds={pending.map((att) => att.id).filter((id): id is string => Boolean(id))}
        onpick={pickFromLibrary}
        onclose={closeMentionPicker}
      />
    {/if}
    {#if slashOpen}
      <div class="slash-menu" role="listbox" aria-label={copy.slashMenuLabel}>
        {#each slashItems as item, i (item.name)}
          <button
            type="button"
            class="slash-item"
            class:sel={i === slashSelected}
            role="option"
            aria-selected={i === slashSelected}
            onmousedown={(event) => { event.preventDefault(); pickSlash(item); }}
          >
            <span class="slash-name">{item.name}</span>
            {#if item.args}<span class="slash-args">{item.args}</span>{/if}
            <span class="slash-desc">{item.description}</span>
          </button>
        {/each}
      </div>
    {/if}
    {#if quotes.length > 0}
      <!-- The quotes wait directly above the words they belong to. Folded they
           clamp to two lines; a click opens the whole selection. -->
      <div class="quote-blocks">
        {#each quotes as quote (quote.id)}
          <div class="quote-block" class:expanded={expandedQuotes.has(quote.id)}>
            <button
              type="button"
              class="quote-toggle"
              aria-expanded={expandedQuotes.has(quote.id)}
              onclick={() => toggleQuote(quote.id)}
            >
              <span class="quote-label">{copy.quoteLabel}</span>
              <span class="quote-text">{quote.text}</span>
            </button>
            <button
              type="button"
              class="quote-remove"
              aria-label={copy.quoteRemove}
              title={copy.quoteRemove}
              onclick={() => removeQuote(quote.id)}
            >×</button>
          </div>
        {/each}
      </div>
    {/if}
    <div class="input-row" class:recording={voiceBarOpen}>
      {#if voiceRecording}
        <!-- The take sits where the words go (lote 234): the box is either being
             typed in or spoken to. The textarea stays mounted behind it, so what
             was already written is there when the recording ends. -->
        <div class="voice-bar" role="group" aria-label={copy.voiceNoteRecording}>
          <button
            type="button"
            class="voice-act"
            data-testid="voice-cancel"
            aria-label={copy.voiceNoteCancel}
            title={copy.voiceNoteCancel}
            onclick={cancelVoiceNote}
          >
            <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true"><path d="M4 4l8 8M12 4l-8 8" stroke-linecap="round" /></svg>
          </button>
          <div class="voice-wave" aria-hidden="true">
            {#each voiceLevels as level}<i style:--level={level.toFixed(2)}></i>{/each}
          </div>
          <span class="voice-time" aria-live="off">{formatElapsed(voiceSeconds)}</span>
          {#if dictationEar}
            <button
              type="button"
              bind:this={voiceToText}
              class="voice-text"
              data-testid="voice-text"
              title={dictationEar === 'api' ? copy.dictationToTextApi : copy.dictationToText}
              onclick={() => void finishDictation()}
            >{copy.dictationText}</button>
          {/if}
          {#if noteAllowed}
            <button
              type="button"
              bind:this={voiceFinish}
              class="voice-act voice-finish"
              data-testid="voice-finish"
              aria-label={copy.voiceNoteStop}
              title={copy.voiceNoteStop}
              onclick={() => void finishVoiceNote('attach')}
            >
              <svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true"><rect x="4" y="4" width="8" height="8" rx="1.5" /></svg>
            </button>
            <button
              type="button"
              class="send-btn"
              data-testid="voice-send"
              aria-label={copy.voiceNoteSend}
              title={copy.voiceNoteSend}
              onclick={() => void finishVoiceNote('send')}
            >
              <svg viewBox="0 0 16 16" fill="white" aria-hidden="true"><path d="M15.854.146a.5.5 0 0 1 .11.54l-5.819 14.547a.75.75 0 0 1-1.329.124l-3.178-4.995L.643 7.184a.75.75 0 0 1 .124-1.33L15.314.037a.5.5 0 0 1 .54.11"/></svg>
            </button>
          {/if}
        </div>
      {:else if dictation}
        <div class="voice-bar" role="status">
          <button
            type="button"
            class="voice-act"
            data-testid="voice-cancel"
            aria-label={copy.dictationDiscard}
            title={copy.dictationDiscard}
            onclick={discardDictation}
          >
            <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true"><path d="M4 4l8 8M12 4l-8 8" stroke-linecap="round" /></svg>
          </button>
          <span class="voice-status" class:working={!dictation.failed}>
            {dictation.failed ? copy.dictationFailed : copy.dictationWorking}
          </span>
          {#if dictation.failed}
            <button
              type="button"
              class="voice-text"
              data-testid="voice-retry"
              onclick={() => { if (dictation) void runDictation(dictation); }}
            >{copy.dictationRetry}</button>
          {/if}
        </div>
      {/if}
      <textarea
        bind:this={taEl}
        bind:value={text}
        oninput={onComposerInput}
        onkeydown={onKeydown}
        onpaste={onPaste}
        placeholder={placeholder ?? copy.askAnything}
        enterkeyhint={softKeyboard ? 'enter' : undefined}
        rows={1}
      ></textarea>
    </div>
    <!-- While recording only Stop stays, and only if the agent is working: it
         must be reachable at any moment. -->
    <div class="composer-row" class:recording={voiceBarOpen} class:busy={showStop || app.isGenerating}>
      <!-- Toolbar -->
      <div class="toolbar">
        {#if showAttachments}
          <span class="desktop-tool">
            <AttachPopover onFiles={uploadFiles} />
          </span>
        {/if}
        {#if micSupported}
          <button
            type="button"
            class="canvas-btn voice-btn desktop-tool"
            data-testid="voice-note"
            aria-label={micLabel}
            title={voiceDisabledReason ?? micLabel}
            disabled={!!voiceDisabledReason}
            onclick={() => void startVoiceNote()}
          >
            <svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true"><path d="M8 1a3 3 0 0 0-3 3v3a3 3 0 0 0 6 0V4a3 3 0 0 0-3-3zM3.5 7a.75.75 0 0 1 1.5 0 3.5 3.5 0 0 0 7 0 .75.75 0 0 1 1.5 0 4.5 4.5 0 0 1-4 4.47V14h1.75a.75.75 0 0 1 0 1.5H5.75a.75.75 0 0 1 0-1.5H7.5v-2.53A4.5 4.5 0 0 1 3.5 7z" /></svg>
          </button>
        {/if}
        {#if showTools}
        <button
          type="button"
          class="canvas-btn desktop-tool"
          class:active={app.canvas?.active ?? false}
          title={copy.canvasEditor}
          onclick={toggleCanvas}
        >
          <svg viewBox="0 0 16 16" fill="currentColor">
            <rect x="2" y="2" width="5" height="5" rx="1" />
            <rect x="9" y="2" width="5" height="5" rx="1" />
            <rect x="2" y="9" width="5" height="5" rx="1" />
            <rect x="9" y="9" width="5" height="5" rx="1" />
          </svg>
          {copy.canvas}
        </button>
        {#if slashCommands && onaside}
        <button
          type="button"
          class="canvas-btn btw-btn desktop-tool"
          title={copy.asideOpen}
          onclick={() => onaside?.('')}
        >
          <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true">
            <path d="M2 3.5h5.5v9H2zM8.5 5.5H14v7H8.5z" />
          </svg>
          {copy.aside}
        </button>
        {/if}
        <button
          type="button"
          class="canvas-btn research-btn desktop-tool"
          class:active={app.deepResearch}
          title={copy.deepResearchDesc}
          onclick={toggleDeepResearch}
        >
          <svg viewBox="0 0 16 16" fill="currentColor">
            <path d="M11.742 10.344a6.5 6.5 0 1 0-1.397 1.398h-.001q.044.06.098.115l3.85 3.85a1 1 0 0 0 1.415-1.414l-3.85-3.85a1 1 0 0 0-.115-.1zM12 6.5a5.5 5.5 0 1 1-11 0 5.5 5.5 0 0 1 11 0"/>
          </svg>
          {copy.deepResearch}
        </button>

        <!-- The permission mode of this conversation (`/mode`), where the TUI
             keeps it: a chip that says what the next turn runs as. `auto` by
             default, because the tools run in the runner's jail and asking for
             each write in a sandbox bought nothing (06-12).

             When the chat's agent file names a mode, that is what the turn
             runs with (decided 13-12-2026), so that is what the chip paints
             and the picker steps aside rather than offering buttons that
             would not change anything. -->
        <div class="mode-picker desktop-tool">
          <button
            type="button"
            class="canvas-btn mode-chip"
            class:mode-loud={(app.agentChatMode ?? app.chatMode) !== 'auto'}
            class:mode-profile={app.agentChatMode !== null}
            title={app.agentChatMode ? copy.chatModeByProfile : copy.chatModeChipTitle}
            aria-haspopup="listbox"
            aria-expanded={modeMenuOpen}
            onclick={(event) => { event.stopPropagation(); modeMenuOpen = !modeMenuOpen; }}
          >
            <svg viewBox="0 0 16 16" fill="currentColor">
              <path d="M8 1a3 3 0 0 0-3 3v3H4.5A1.5 1.5 0 0 0 3 8.5v5A1.5 1.5 0 0 0 4.5 15h7a1.5 1.5 0 0 0 1.5-1.5v-5A1.5 1.5 0 0 0 11.5 7H11V4a3 3 0 0 0-3-3zm-1.5 3a1.5 1.5 0 1 1 3 0v3h-3z"/>
            </svg>
            {app.agentChatMode ?? app.chatMode}
          </button>
          {#if modeMenuOpen}
            {#if app.agentChatMode}
              <div class="mode-menu" role="listbox" aria-label={copy.chatModeTitle}>
                <div class="mode-row is-on" role="option" aria-selected="true">
                  <span class="mode-name">{app.agentChatMode}</span>
                  <span class="mode-desc">{copy.chatModeByProfile}</span>
                </div>
              </div>
            {:else}
            <div class="mode-menu" role="listbox" aria-label={copy.chatModeTitle}>
              {#each CHAT_MODES as mode (mode)}
                <button
                  type="button"
                  class="mode-row"
                  class:is-on={app.chatMode === mode}
                  role="option"
                  aria-selected={app.chatMode === mode}
                  onclick={(event) => {
                    event.stopPropagation();
                    setChatModeForChat(mode as ChatMode);
                    modeMenuOpen = false;
                  }}
                >
                  <span class="mode-name">{mode}</span>
                  <span class="mode-desc">{CHAT_MODE_DESCRIPTION[mode][app.locale] ?? CHAT_MODE_DESCRIPTION[mode].es}</span>
                </button>
              {/each}
            </div>
            {/if}
          {/if}
        </div>

        <!-- Mobile (≤768px): Adjuntar / Canvas / Investigar collapse here -->
        <div class="mobile-tools">
          <button
            type="button"
            class="canvas-btn"
            title={copy.moreTools}
            onclick={(event) => {
              event.stopPropagation();
              mobileToolsOpen = !mobileToolsOpen;
            }}
          >
            <svg viewBox="0 0 16 16" fill="currentColor">
              <circle cx="8" cy="2.5" r="1.5" />
              <circle cx="8" cy="8" r="1.5" />
              <circle cx="8" cy="13.5" r="1.5" />
            </svg>
          </button>
          {#if mobileToolsOpen}
            <!-- y: 8 starts the sheet nearer the trigger and lifts it into place,
                 which is the motion of a menu that opens upward (see the CSS). -->
            <div class="mobile-tools-pop" transition:fly={{ y: 8, duration: 200 }}>
              {#if showAttachments}
                <button class="mobile-tool-item" onclick={() => { mobileToolsOpen = false; pickFilesAnyType(); }}>
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round">
                    <path d="M21.44 11.05l-9.19 9.19a6 6 0 0 1-8.49-8.49l9.19-9.19a4 4 0 0 1 5.66 5.66l-9.2 9.19a2 2 0 0 1-2.83-2.83l8.49-8.48"></path>
                  </svg>
                  {copy.attach}
                </button>
              {/if}
              {#if micSupported}
                <button
                  class="mobile-tool-item"
                  data-testid="voice-note-mobile"
                  aria-label={micLabel}
                  title={voiceDisabledReason ?? micLabel}
                  disabled={!!voiceDisabledReason}
                  onclick={() => { mobileToolsOpen = false; void startVoiceNote(); }}
                >
                  <svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><path d="M12 2a3 3 0 0 0-3 3v6a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3zM5.5 11a.75.75 0 0 1 1.5 0 5 5 0 0 0 10 0 .75.75 0 0 1 1.5 0 6.5 6.5 0 0 1-5.75 6.45V20h2.5a.75.75 0 0 1 0 1.5H8.75a.75.75 0 0 1 0-1.5h2.5v-2.55A6.5 6.5 0 0 1 5.5 11z" /></svg>
                  {voiceSupported ? (dictationEar ? copy.dictationVoice : copy.voiceNote) : copy.dictation}
                </button>
              {/if}
              <button
                class="mobile-tool-item"
                class:active={app.canvas?.active ?? false}
                onclick={() => { mobileToolsOpen = false; toggleCanvas(); }}
              >
                <svg viewBox="0 0 16 16" fill="currentColor">
                  <rect x="2" y="2" width="5" height="5" rx="1" />
                  <rect x="9" y="2" width="5" height="5" rx="1" />
                  <rect x="2" y="9" width="5" height="5" rx="1" />
                  <rect x="9" y="9" width="5" height="5" rx="1" />
                </svg>
                {copy.canvas}
              </button>
              <button
                class="mobile-tool-item"
                onclick={() => { mobileToolsOpen = false; cycleChatMode(); }}
              >
                <svg viewBox="0 0 16 16" fill="currentColor">
                  <path d="M8 1a3 3 0 0 0-3 3v3H4.5A1.5 1.5 0 0 0 3 8.5v5A1.5 1.5 0 0 0 4.5 15h7a1.5 1.5 0 0 0 1.5-1.5v-5A1.5 1.5 0 0 0 11.5 7H11V4a3 3 0 0 0-3-3zm-1.5 3a1.5 1.5 0 1 1 3 0v3h-3z"/>
                </svg>
                {copy.chatModeTitle}: {app.chatMode}
              </button>
              <button
                class="mobile-tool-item"
                class:active={app.deepResearch}
                onclick={() => { mobileToolsOpen = false; toggleDeepResearch(); }}
              >
                <svg viewBox="0 0 16 16" fill="currentColor">
                  <path d="M11.742 10.344a6.5 6.5 0 1 0-1.397 1.398h-.001q.044.06.098.115l3.85 3.85a1 1 0 0 0 1.415-1.414l-3.85-3.85a1 1 0 0 0-.115-.1zM12 6.5a5.5 5.5 0 1 1-11 0 5.5 5.5 0 0 1 11 0"/>
                </svg>
                {copy.deepResearch}
              </button>
            </div>
          {/if}
        </div>
        {/if}
      </div>
      <div class="model-slot">
        {#if design.modelPlacement === 'favorites'}<ModelChip />{/if}
      </div>
      <!-- Keyboard hint beside the send button, desktop only: on a touch
           screen Enter is a new line and the button sends, which needs no
           explaining (and Shift+Enter cannot be typed there). It is the first
           thing to go when the row runs out of room. -->
      <div class="send-group">
        {#if !softKeyboard}
          <!-- The three kinds, in three words: the title spells all of them out,
               Shift+Enter included. It is the first thing to go when the row
               runs out of room. A session on a PC knows two: Enter is a «now»
               there, so the row says so instead of promising a queue that the
               TUI on the other side does not have. -->
          {#if remoteSession}
            <span class="hint" title={copy.sendHintRemote}>
              <kbd>↵</kbd> {copy.sendHintNow} · <kbd>Ctrl+⇧↵</kbd> {copy.sendHintSteer}
            </span>
          {:else}
            <span class="hint" title={copy.sendHint}>
              <kbd>↵</kbd> {copy.sendHintQueue} · <kbd>Ctrl+↵</kbd> {copy.sendHintNow} · <kbd>Ctrl+⇧↵</kbd> {copy.sendHintSteer}
            </span>
          {/if}
        {/if}
        {#if showStop || app.isGenerating}
          <!-- Enter steers while the agent runs, but the only button was Stop, so
               the action existed with nothing to click and read as "typing here
               does nothing". Show both while there is something to send: stopping
               must stay reachable even with text in the box. -->
          <button class="send-btn stop" aria-label={copy.stopGenerating} title={copy.stopGenerating} onclick={() => { if (onstop) onstop(); else stopGeneration(); }}>
            <svg viewBox="0 0 16 16" fill="white">
              <rect x="4" y="4" width="8" height="8" rx="1" />
            </svg>
          </button>
          {#if text.trim() || pending.length}
            {#if softKeyboard}
              <!-- A phone has no Ctrl: the button opens the three options. -->
              <button
                class="send-btn steer"
                aria-haspopup="menu"
                aria-expanded={sendMenuOpen}
                aria-label={copy.sendMenuTitle}
                title={copy.sendMenuTitle}
                onclick={() => (sendMenuOpen = !sendMenuOpen)}
                disabled={uploadInFlight || preparing > 0}
              >
                <svg viewBox="0 0 16 16" fill="white">
                  <path d="M15.854.146a.5.5 0 0 1 .11.54l-5.819 14.547a.75.75 0 0 1-1.329.124l-3.178-4.995L.643 7.184a.75.75 0 0 1 .124-1.33L15.314.037a.5.5 0 0 1 .54.11"/>
                </svg>
              </button>
              {#if sendMenuOpen}
                <div class="send-menu" role="menu" aria-label={copy.sendMenuTitle}>
                  <button class="send-menu-row" role="menuitem" data-send-kind="queue" onclick={() => { sendMenuOpen = false; void send('queue'); }}>
                    <span class="send-menu-name">{copy.sendQueue}</span>
                    <span class="send-menu-note">{copy.sendQueueNote}</span>
                  </button>
                  <button class="send-menu-row" role="menuitem" data-send-kind="now" onclick={() => { sendMenuOpen = false; void send('now'); }}>
                    <span class="send-menu-name">{copy.sendNow}</span>
                    <span class="send-menu-note">{copy.sendNowNote}</span>
                  </button>
                  <button class="send-menu-row" role="menuitem" data-send-kind="steer" onclick={() => { sendMenuOpen = false; void send('steer'); }}>
                    <span class="send-menu-name">{copy.sendRedirect}</span>
                    <span class="send-menu-note">{copy.sendRedirectNote}</span>
                  </button>
                </div>
              {/if}
            {:else}
              <button
                class="send-btn steer"
                aria-label={copy.sendSteer}
                title={copy.sendSteer}
                onclick={() => send('now')}
                disabled={uploadInFlight || preparing > 0}
              >
                <svg viewBox="0 0 16 16" fill="white">
                  <path d="M15.854.146a.5.5 0 0 1 .11.54l-5.819 14.547a.75.75 0 0 1-1.329.124l-3.178-4.995L.643 7.184a.75.75 0 0 1 .124-1.33L15.314.037a.5.5 0 0 1 .54.11"/>
                </svg>
              </button>
            {/if}
          {/if}
        {:else}
          <button
            class="send-btn"
            aria-label={copy.send}
            onclick={() => send()}
            title={uploadInFlight || preparing > 0 ? copy.waitForAttachment : undefined}
            disabled={(!text.trim() && !pending.length) || uploadInFlight || preparing > 0}
          >
            {#if sendLabel}
              {sendLabel}
            {:else}
              <svg viewBox="0 0 16 16" fill="white">
                <path d="M15.854.146a.5.5 0 0 1 .11.54l-5.819 14.547a.75.75 0 0 1-1.329.124l-3.178-4.995L.643 7.184a.75.75 0 0 1 .124-1.33L15.314.037a.5.5 0 0 1 .54.11"/>
              </svg>
            {/if}
          </button>
        {/if}
      </div>
    </div>
  </div>
</div>

<style>
.input-zone {
  padding: 10px 36px calc(16px + env(safe-area-inset-bottom, 0px)); flex-shrink: 0;
  max-width: 860px; width: 100%; align-self: center;
}

.input-card {
  position: relative;
  display: flex; flex-direction: column; gap: 10px;
  background: var(--surface);
  border: 1px solid var(--border);
  border-radius: var(--r-lg);
  padding: 14px 12px 10px 18px;
  transition: all 0.25s ease;
  box-shadow: 0 2px 12px rgba(0,0,0,0.08);
}
.input-card:focus-within {
  border-color: color-mix(in srgb, var(--accent) 45%, var(--border));
  box-shadow: 0 0 0 3px color-mix(in srgb, var(--accent) 8%, transparent), 0 4px 20px rgba(0,0,0,0.12);
}
.input-card.drag-over {
  border-color: var(--accent);
  border-style: dashed;
  box-shadow: 0 0 0 3px color-mix(in srgb, var(--accent) 18%, transparent);
}
.drop-overlay {
  position: absolute;
  inset: 0;
  z-index: 5;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 8px;
  background: color-mix(in srgb, var(--surface) 86%, var(--accent));
  border-radius: 16px;
  color: var(--accent);
  font-size: 13px;
  font-weight: 600;
  pointer-events: none;
  backdrop-filter: blur(2px);
}
.drop-overlay svg { width: 26px; height: 26px; opacity: 0.85; }
.input-card.incognito {
  border-color: color-mix(in srgb, var(--accent) 40%, transparent);
  background: color-mix(in srgb, var(--accent) 3%, transparent);
  box-shadow: 0 0 20px color-mix(in srgb, var(--accent) 6%, transparent);
}

.toolbar {
  display: flex; align-items: center; gap: 4px;
  min-width: 0;
}
/* Second row of the composer: tools on the left, a gap for a future model
   selector, and send/stop/steer pushed to the right edge. */
.composer-row {
  display: flex; align-items: center; gap: 6px;
  container-type: inline-size;
}
.model-slot { flex: 0 1 auto; min-width: 0; }
.send-group {
  display: flex; align-items: center;
  margin-left: auto;
  min-width: 0;
  position: relative;
}
/* The phone's three ways to send while the agent works (lote 192): they open
   above the button, one line each, with the sentence that says what it does. */
.send-menu {
  position: absolute;
  bottom: calc(100% + 8px); right: 0;
  width: 260px;
  display: flex; flex-direction: column; gap: 2px;
  padding: 6px;
  background: var(--surface);
  border: 1px solid var(--border);
  border-radius: var(--r-sm);
  box-shadow: 0 12px 40px rgba(0,0,0,0.5);
  z-index: 60;
}
.send-menu-row {
  display: flex; flex-direction: column; gap: 2px;
  width: 100%; text-align: left;
  padding: 8px 10px; border: none; border-radius: 8px;
  background: transparent; color: var(--text); font: inherit;
  cursor: pointer;
}
.send-menu-row:hover, .send-menu-row:focus-visible { background: var(--surface-2); }
.send-menu-name { font-size: 13px; font-weight: 600; }
.send-menu-note { font-size: 11.5px; color: var(--text-3); line-height: 1.3; }
.canvas-btn {
  display: flex; align-items: center; gap: 4px;
  padding: 4px 8px; border-radius: 5px;
  background: transparent; border: 1px solid transparent;
  color: var(--text-3); font-size: 12px; cursor: pointer;
  font-family: inherit; transition: all 0.15s;
}
.canvas-btn svg { width: 12px; height: 12px; }
.canvas-btn:hover { background: var(--surface-2); color: var(--text-2); }
.canvas-btn.active {
  background: color-mix(in srgb, var(--accent) 12%, transparent);
  border-color: color-mix(in srgb, var(--accent) 30%, transparent);
  color: var(--accent);
}
.sep { width: 1px; height: 13px; background: var(--border); margin: 0 2px; }
/* Deep Research toggle — same family as .canvas-btn, accent when on. */
.research-btn.active {
  background: color-mix(in srgb, var(--accent) 14%, transparent);
  border-color: color-mix(in srgb, var(--accent) 35%, transparent);
  color: var(--accent);
}
.desktop-tool { display: inline-flex; }

/* The permission-mode chip and its menu. Same family as the other toolbar
   buttons; louder than `auto` when the mode asks more, so a conversation that
   stops asking is visible at a glance. */
.mode-picker { position: relative; }
.mode-chip { text-transform: none; letter-spacing: 0.01em; }
.mode-chip.mode-loud {
  background: color-mix(in srgb, var(--accent) 12%, transparent);
  border-color: color-mix(in srgb, var(--accent) 30%, transparent);
  color: var(--accent);
}
/* The chat's agent file decides this one (13-12-2026): the chip says so with a
   dashed edge, so it does not read as a choice this window can change. */
.mode-chip.mode-profile {
  border-style: dashed;
}
/* Opens upward, like the phone's tools: the composer sits at the bottom edge. */
.mode-menu {
  position: absolute;
  bottom: calc(100% + 8px); left: 0;
  z-index: 40;
  min-width: 230px;
  padding: 4px;
  display: flex; flex-direction: column; gap: 2px;
  background: var(--surface);
  backdrop-filter: blur(28px) saturate(180%);
  -webkit-backdrop-filter: blur(28px) saturate(180%);
  border: 1px solid var(--border);
  border-radius: 10px;
  box-shadow: 0 12px 32px rgba(0, 0, 0, 0.35);
}
.mode-row {
  display: flex; flex-direction: column; align-items: flex-start; gap: 1px;
  padding: 6px 8px; border-radius: 7px;
  background: transparent; border: 0;
  color: var(--text-2); text-align: left;
  font-family: inherit; font-size: 12px; cursor: pointer;
}
.mode-row:hover { background: var(--surface-2); }
.mode-row.is-on { background: color-mix(in srgb, var(--accent) 14%, transparent); }
.mode-name { font-weight: 600; color: var(--text); }
.mode-desc { font-size: 11px; color: var(--text-3); }

/* Mobile toolbar dropdown — hidden on desktop (unifying desktop into the
   dropdown is deferred on purpose, spec §B1). */
.mobile-tools { display: none; position: relative; }
/* Opens UPWARD. The trigger lives in the input bar pinned to the bottom of the
   viewport, so a menu dropping down ran straight off the screen and the user saw
   only a sliver of "Adjuntar / Canvas". The height cap plus the scroll mean it
   can never leave the viewport again, however many entries it grows. */
.mobile-tools-pop {
  position: absolute;
  bottom: calc(100% + 10px); left: 0;
  background: var(--surface);
  backdrop-filter: blur(28px) saturate(180%);
  -webkit-backdrop-filter: blur(28px) saturate(180%);
  border: 1px solid rgba(255, 255, 255, 0.08);
  border-radius: 14px;
  padding: 6px; min-width: 190px;
  max-width: min(280px, calc(100vw - 32px));
  /* dvh where it exists: with the browser chrome showing, 50vh overshoots. */
  max-height: min(50vh, 320px);
  max-height: min(50dvh, 320px);
  overflow-y: auto;
  overscroll-behavior: contain;
  box-shadow:
    0 20px 50px rgba(0,0,0,0.3),
    0 0 0 1px rgba(255,255,255,0.05) inset;
  z-index: 1000;
  display: flex; flex-direction: column; gap: 2px;
}
.mobile-tools-pop::-webkit-scrollbar { width: 5px; }
.mobile-tools-pop::-webkit-scrollbar-thumb { background: var(--border-2); border-radius: 3px; }
.mobile-tools-pop::-webkit-scrollbar-track { background: transparent; }
.mobile-tool-item {
  display: flex; align-items: center; gap: 10px;
  /* flex-shrink: 0 — in a column with a max-height the items would otherwise
     squash to fit rather than let the sheet scroll. */
  width: 100%; flex-shrink: 0; padding: 10px 12px; border-radius: 10px;
  background: transparent; border: none; cursor: pointer;
  color: var(--text-2); font-size: 13.5px; font-weight: 500;
  font-family: inherit; text-align: left;
  transition: all 0.15s;
}
.mobile-tool-item svg { width: 15px; height: 15px; opacity: 0.85; flex-shrink: 0; }
.mobile-tool-item:hover { background: rgba(255, 255, 255, 0.04); color: var(--text); }
.mobile-tool-item.active { color: var(--accent); background: color-mix(in srgb, var(--accent) 12%, transparent); }
.tool-btn {
  display: flex; align-items: center; gap: 4px;
  padding: 4px 8px; border-radius: 5px;
  background: transparent; border: none;
  color: var(--text-3); font-size: 12px; cursor: pointer;
  font-family: inherit; transition: all 0.15s;
}

.tool-btn:hover { background: var(--surface-2); color: var(--text-2); }
.tool-btn.active { color: var(--accent); background: color-mix(in srgb, var(--accent) 15%, transparent); }

/* Voice note (lotes 233 and 234). While recording, the bar takes the place of
   the textarea and the tools step aside: cancel, the wave, stop, send. */
.voice-btn:disabled, .mobile-tool-item:disabled { opacity: .45; cursor: default; }
.input-row.recording textarea { display: none; }
.composer-row.recording:not(.busy),
.composer-row.recording .toolbar,
.composer-row.recording .model-slot,
.composer-row.recording .hint,
.composer-row.recording .send-btn:not(.stop) { display: none; }
.voice-bar { display: flex; align-items: center; gap: 10px; flex: 1; min-width: 0; min-height: 66px; }
.voice-act {
  display: grid; place-items: center; flex: none;
  width: 32px; height: 32px; padding: 0; border: 0; border-radius: 50%;
  background: transparent; color: var(--text-2); cursor: pointer;
  transition: background 0.15s, color 0.15s;
}
.voice-act:hover { background: var(--surface-2); color: var(--text); }
.voice-act svg { width: 16px; height: 16px; }
.voice-finish { background: var(--surface-2); color: var(--text); }
/* The newest sound is at the right edge and the old ones leave by the left.
   What has not been spoken yet is a dotted line, so silence still looks alive. */
.voice-wave {
  flex: 1; min-width: 0; height: 32px; overflow: hidden;
  display: flex; align-items: center; justify-content: flex-end; gap: 3px;
  background: radial-gradient(circle, var(--text-3) 1px, transparent 1.2px) right center / 5px 100%;
}
.voice-wave i {
  flex: none; width: 2px; border-radius: 1px;
  height: calc(2px + 28px * var(--level, 0));
  background: var(--accent);
  box-shadow: 0 0 0 1.5px var(--surface);
}
.voice-time { flex: none; font-size: 12px; color: var(--text-2); font-variant-numeric: tabular-nums; }
.voice-text {
  flex: none; height: 32px; padding: 0 13px; border-radius: 16px;
  border: 1px solid var(--border-2); background: var(--surface-2); color: var(--text);
  font: inherit; font-size: 12.5px; font-weight: 600; cursor: pointer;
  transition: border-color 0.15s;
}
.voice-text:hover { border-color: var(--accent); }
.voice-status { flex: 1; min-width: 0; font-size: 13px; color: var(--text-2); }
.voice-status.working { animation: voice-working 1.4s ease-in-out infinite; }
@keyframes voice-working { 50% { opacity: .45; } }
@media (prefers-reduced-motion: reduce) { .voice-status.working { animation: none; } }

/* One row that scrolls sideways instead of wrapping. Wrapped rows had no height
   cap, so N attachments meant N rows and the column grew until the textarea and
   the send button were below the fold. A strip of fixed-size tiles has one height
   whatever N is. */
.pending-atts {
  display: flex; flex-wrap: nowrap; gap: 6px;
  /* The bottom padding is the gutter the horizontal scrollbar sits in: an
     auto-height scroll box does not grow for it, so with less room the bar
     would clip the bottom of the tiles. */
  padding: 8px 9px 8px;
  overflow-x: auto; overflow-y: hidden;
  overscroll-behavior-x: contain;
  scrollbar-width: thin;
  scrollbar-color: var(--border-2) transparent;
}
.pending-atts::-webkit-scrollbar { height: 5px; }
.pending-atts::-webkit-scrollbar-thumb { background: var(--border-2); border-radius: 3px; }
.pending-atts::-webkit-scrollbar-track { background: transparent; }

/* flex: 0 0 auto with a fixed width — a long filename must never widen a tile,
   it scrolls the strip instead. */
.att-tile {
  position: relative;
  flex: 0 0 auto;
  box-sizing: border-box;
  width: 150px; height: 64px;
  display: flex; align-items: center; gap: 8px;
  padding: 8px 10px;
  border-radius: 10px;
  font-size: 11.5px; font-weight: 500;
  /* A button's own text colour is the browser's black: on the dark theme the
     file name could not be read (lote 234). */
  color: var(--text);
  background: var(--surface-2);
  border: 1px solid var(--border);
  font-family: inherit; cursor: pointer;
  overflow: hidden;
  animation: scale-pop 0.2s ease-out;
}
/* An image is the photo, nothing else: a square thumbnail, and the name goes to
   the tooltip (a caption over a photo at this size is unreadable). */
.att-tile.att-tile-img {
  width: 64px; padding: 0; gap: 0;
  border: none; background: transparent;
}
.att-thumb {
  position: absolute; inset: 0;
  width: 100%; height: 100%;
  object-fit: cover; display: block;
}
/* The icon of the family in a tinted square — the same shape the sent message
   uses, so a file looks the same before and after sending. */
.att-kind {
  flex: 0 0 auto;
  width: 26px; height: 26px;
  display: flex; align-items: center; justify-content: center;
  border-radius: 7px;
}
/* Two lines then clipped; the whole name stays reachable through the tooltip. */
.att-name {
  min-width: 0; flex: 1;
  font-size: 10.5px; line-height: 1.25; text-align: left;
  max-height: 26px; overflow: hidden;
  display: -webkit-box; -webkit-box-orient: vertical;
  -webkit-line-clamp: 2; line-clamp: 2;
  overflow-wrap: anywhere;
}
/* A badge in the corner of the tile now, not a glyph after the filename. */
.chip-rm {
  position: absolute; top: 3px; right: 3px;
  width: 17px; height: 17px; border-radius: 50%;
  display: flex; align-items: center; justify-content: center;
  background: color-mix(in srgb, var(--bg) 72%, transparent);
  backdrop-filter: blur(3px);
  -webkit-backdrop-filter: blur(3px);
  border: none; cursor: pointer;
  color: var(--text); opacity: .8;
  font-size: 13px; line-height: 1;
  padding: 0; font-family: inherit;
  transition: opacity 0.15s;
}
.chip-rm:hover { opacity: 1; }

/* Upload in flight: the server answers only after extracting the text, which for
   a very large PDF takes ~a minute. Spin so the wait reads as progress. */
.att-tile.uploading { opacity: .75; cursor: default; }
.chip-spinner {
  width: 10px; height: 10px; border-radius: 50%; flex-shrink: 0;
  border: 1.5px solid currentColor; border-top-color: transparent;
  animation: chip-spin 0.7s linear infinite;
}
@keyframes chip-spin { to { transform: rotate(360deg); } }
.upload-error {
  margin-top: 6px; font-size: 11.5px; color: var(--red, #f87171);
}

/* Why Enter did nothing while an attachment is still on its way (lote 138):
   dim, not red — nothing failed, the message is just waiting for its image. */
.upload-note {
  margin-top: 6px; font-size: 11.5px; color: var(--dim, #9ca3af);
}

.input-row {
  display: flex; align-items: flex-end;
}

/* Quote blocks (encargo 268): the accent edge marks them as borrowed words,
   the same accent the transcript's own blockquotes wear. */
.quote-blocks {
  display: flex; flex-direction: column; gap: 6px;
}
.quote-block {
  display: flex; align-items: flex-start; gap: 6px;
  padding: 6px 8px;
  border-left: 3px solid color-mix(in srgb, var(--accent) 55%, transparent);
  border-radius: var(--r-sm);
  background: color-mix(in srgb, var(--accent) 6%, transparent);
}
.quote-toggle {
  flex: 1; min-width: 0;
  display: flex; flex-direction: column; gap: 2px;
  padding: 0; border: none; background: transparent;
  font: inherit; text-align: left; cursor: pointer;
  color: var(--text-2);
}
.quote-label {
  font-size: 10.5px; font-weight: 600;
  letter-spacing: 0.05em; text-transform: uppercase;
  color: var(--accent);
}
/* Folded: two lines and an ellipsis. The whole selection stays one click away. */
.quote-text {
  font-size: 12.5px; line-height: 1.45;
  white-space: pre-wrap; overflow-wrap: anywhere;
  display: -webkit-box; -webkit-box-orient: vertical;
  -webkit-line-clamp: 2; line-clamp: 2;
  overflow: hidden;
}
.quote-block.expanded .quote-text {
  display: block;
  -webkit-line-clamp: unset; line-clamp: unset;
  overflow: visible;
}
.quote-remove {
  flex: none;
  width: 20px; height: 20px; padding: 0;
  display: flex; align-items: center; justify-content: center;
  border: none; border-radius: 50%;
  background: transparent; color: var(--text-3);
  font: inherit; font-size: 14px; line-height: 1; cursor: pointer;
}
.quote-remove:hover { background: var(--surface-2); color: var(--text); }

/* The slash menu sits just above the box, as wide as it, and scrolls on a
   phone where eight rows would cover the conversation. */
.slash-menu {
  position: absolute; left: 0; right: 0; bottom: calc(100% + 8px);
  max-height: 288px; overflow-y: auto;
  padding: 6px; z-index: 40;
  background: var(--surface); border: 1px solid var(--border);
  border-radius: var(--r); box-shadow: 0 12px 40px rgba(0,0,0,0.35);
}
.slash-item {
  display: flex; align-items: baseline; gap: 8px; width: 100%;
  padding: 7px 9px; border: none; border-radius: var(--r-sm);
  background: transparent; color: var(--text-2); text-align: left;
  font: inherit; font-size: 13px; cursor: pointer;
}
.slash-item.sel { background: var(--surface-2); color: var(--text); }
.slash-name { color: var(--text); font-weight: 600; font-family: var(--mono, monospace); }
.slash-args { color: var(--text-3); font-size: 12px; }
.slash-desc { margin-left: auto; color: var(--text-3); font-size: 12px; text-align: right; }

textarea {
  flex: 1; background: transparent; border: none; outline: none;
  color: var(--text); font-size: 16px; resize: none;
  font-family: inherit; line-height: 1.5;
  min-height: 24px; max-height: 180px;
  padding: 2px 0 0;
}
textarea::placeholder { color: var(--text-3); }

.send-btn {
  width: 30px; height: 30px;
  background: linear-gradient(135deg, var(--accent), var(--accent-light));
  border: none;
  border-radius: 8px; cursor: pointer;
  display: flex; align-items: center; justify-content: center;
  flex-shrink: 0;
  transition: all 0.2s ease;
  box-shadow: 0 2px 8px color-mix(in srgb, var(--accent) 25%, transparent);
}
.send-btn:disabled { opacity: .3; cursor: default; box-shadow: none; }
.send-btn:not(:disabled):hover {
  transform: translateY(-1px) scale(1.05);
  box-shadow: 0 4px 16px color-mix(in srgb, var(--accent) 35%, transparent);
}
.send-btn.stop {
  background: var(--surface-2); border: 1px solid var(--border-2);
}
.send-btn.stop svg { fill: var(--text-2); }
/* Shown beside Stop while generating. Stop keeps the muted surface and this one
   keeps the accent, so the primary action reads as "send", not "cancel". */
.send-btn.steer { margin-left: 6px; }
.send-btn:not(:disabled):active {
  transform: translateY(0) scale(0.97);
}
.send-btn svg { width: 12px; height: 12px; }

.hint {
  padding-right: 10px;
  font-size: 11px;
  color: var(--text-3);
  white-space: nowrap;
  overflow: hidden;
  min-width: 0;
}
.hint kbd { font: inherit; color: var(--text-2); }
@container (max-width: 620px) { .hint { display: none; } }
/* A narrow composer on a wide screen (the canvas open beside the chat) gets
   the phone toolbar too: the labelled tools and the model chip side by side
   need ~600px, and below that they ran over each other. */
@container (max-width: 600px) {
  .desktop-tool { display: none; }
  .mobile-tools { display: inline-flex; }
}

@media (max-width: 768px) {
  .input-zone { padding: 8px 12px calc(12px + env(safe-area-inset-bottom, 0px)); }
  .input-card { border-radius: 16px; padding: 12px 10px 8px 14px; }
  /* The toolbar collapses into the single dropdown (spec §B1). */
  .desktop-tool { display: none; }
  .mobile-tools { display: inline-flex; }
  .mobile-tools > .canvas-btn {
    min-height: 44px;
    padding: 8px 14px;
    font-size: 13.5px;
    border-radius: 10px;
  }
  .canvas-btn {
    min-height: 44px;
    padding: 8px 14px;
    font-size: 13.5px;
    border-radius: 10px;
  }
  .send-btn {
    width: 44px;
    height: 44px;
    border-radius: 10px;
  }
  textarea {
    font-size: 16px;
  }
  /* Bigger hit area for the remove badge on a touch screen. */
  .chip-rm {
    width: 20px; height: 20px;
    top: 2px; right: 2px;
    font-size: 15px;
  }
}
</style>
