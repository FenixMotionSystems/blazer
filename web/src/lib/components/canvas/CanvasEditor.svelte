<script lang="ts">
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import { onDestroy, onMount } from 'svelte';
  import type { CanvasSnapshot, CanvasType } from '$lib/types';
  import { basicSetup } from 'codemirror';
  import { EditorState, Compartment } from '@codemirror/state';
  import { HighlightStyle, syntaxHighlighting } from '@codemirror/language';
  import { EditorView, type ViewUpdate } from '@codemirror/view';
  import { tags as t } from '@lezer/highlight';
  import { html } from '@codemirror/lang-html';
  import { css } from '@codemirror/lang-css';
  import { javascript } from '@codemirror/lang-javascript';
  import { json } from '@codemirror/lang-json';
  import { markdown } from '@codemirror/lang-markdown';
  import { python } from '@codemirror/lang-python';
  import { rust } from '@codemirror/lang-rust';
  import { xml } from '@codemirror/lang-xml';
  import { yaml } from '@codemirror/lang-yaml';
  const copy = $derived(copyFor(app.locale));

  let {
    snapshot,
    isStreaming = false,
    onEdited,
  }: {
    snapshot: CanvasSnapshot | null;
    isStreaming?: boolean;
    onEdited: (canvas: CanvasSnapshot, diff: string) => void;
  } = $props();

  let host = $state<HTMLDivElement | null>(null);
  let view: EditorView | null = null;
  let activeId: string | null = null;
  let activeLanguageKey = '';
  let suppressChange = false;

  const languageCompartment = new Compartment();

  function languageKey(canvas: CanvasSnapshot | null) {
    return (canvas?.language || canvas?.type || 'html').toLowerCase();
  }

  function languageFor(canvas: CanvasSnapshot | null) {
    const key = languageKey(canvas);
    if (key.includes('html') || key === 'slides') return html();
    if (key.includes('css')) return css();
    if (key.includes('js') || key.includes('ts') || key.includes('javascript') || key.includes('typescript')) {
      return javascript({ typescript: key.includes('ts') || key.includes('typescript'), jsx: true });
    }
    if (key.includes('json')) return json();
    if (key.includes('md') || key.includes('markdown')) return markdown();
    if (key.includes('py') || key.includes('python')) return python();
    if (key.includes('rs') || key.includes('rust')) return rust();
    if (key.includes('xml') || key.includes('svg')) return xml();
    if (key.includes('yaml') || key.includes('yml')) return yaml();
    if (canvas?.type === 'markdown') return markdown();
    if (canvas?.type === 'code') return javascript({ jsx: true, typescript: true });
    return html();
  }

  function editorTheme() {
    return EditorView.theme({
      '&': {
        height: '100%',
        backgroundColor: 'var(--bg, #0b0b10)',
        color: 'var(--text, #e5e7eb)',
        fontSize: 'calc(13.5px + var(--font-step, 0px))',
      },
      '.cm-scroller': {
        fontFamily: "'JetBrains Mono', var(--font-mono, ui-monospace, SFMono-Regular, monospace)",
        lineHeight: '1.6',
      },
      '.cm-content': {
        padding: '14px 0 72px',
        caretColor: 'var(--accent, #9b87ff)',
        minHeight: '100%',
      },
      '.cm-line': {
        padding: '0 16px',
      },
      '.cm-placeholder': {
        color: 'var(--text-3, #6f6f84)',
      },
      '.cm-gutters': {
        backgroundColor: 'color-mix(in srgb, var(--bg, #0b0b10) 88%, var(--surface, #1a1a24) 12%)',
        color: 'var(--text-3, #69697b)',
        borderRight: '1px solid var(--border, #222231)',
        minWidth: '44px',
      },
      '.cm-gutterElement': {
        padding: '0 10px 0 8px',
      },
      '.cm-activeLine': {
        backgroundColor: 'color-mix(in srgb, var(--accent) 5.5%, transparent)',
      },
      '.cm-activeLineGutter': {
        backgroundColor: 'color-mix(in srgb, var(--accent) 8%, transparent)',
        color: 'var(--text-2, #b7b7c8)',
      },
      '.cm-selectionBackground, &.cm-focused .cm-selectionBackground': {
        backgroundColor: 'color-mix(in srgb, var(--accent) 28%, transparent)',
      },
      '&.cm-focused': {
        outline: 'none',
      },
      '.cm-cursor': {
        borderLeftColor: 'var(--accent, #9b87ff)',
      },
      '.cm-matchingBracket, .cm-nonmatchingBracket': {
        backgroundColor: 'color-mix(in srgb, var(--accent) 14%, transparent)',
        outline: '1px solid color-mix(in srgb, var(--accent) 28%, transparent)',
      },
    });
  }

  function syntaxTheme() {
    return syntaxHighlighting(HighlightStyle.define([
      { tag: [t.keyword, t.operatorKeyword], color: '#c4b5fd' },
      { tag: [t.name, t.deleted, t.character, t.propertyName, t.macroName], color: '#e5e7eb' },
      { tag: [t.function(t.variableName), t.labelName], color: '#93c5fd' },
      { tag: [t.color, t.constant(t.name), t.standard(t.name)], color: '#f9a8d4' },
      { tag: [t.definition(t.name), t.separator], color: '#f8fafc' },
      { tag: [t.className, t.number, t.changed, t.annotation, t.modifier, t.self, t.namespace], color: '#67e8f9' },
      { tag: [t.typeName, t.angleBracket], color: '#5eead4' },
      { tag: [t.operator, t.url, t.escape, t.regexp, t.link], color: 'var(--accent-light)' },
      { tag: [t.meta, t.comment], color: '#7d8394' },
      { tag: t.strong, fontWeight: '700' },
      { tag: t.emphasis, fontStyle: 'italic' },
      { tag: t.strikethrough, textDecoration: 'line-through' },
      { tag: t.link, textDecoration: 'underline' },
      { tag: t.heading, color: '#f8fafc', fontWeight: '700' },
      { tag: [t.atom, t.bool, t.special(t.variableName)], color: '#fbbf24' },
      { tag: [t.processingInstruction, t.string, t.inserted], color: '#86efac' },
      { tag: t.invalid, color: '#fecaca' },
    ]));
  }

  function buildState(canvas: CanvasSnapshot | null) {
    return EditorState.create({
      doc: canvas?.content ?? '',
      extensions: [
        basicSetup,
        editorTheme(),
        syntaxTheme(),
        languageCompartment.of(languageFor(canvas)),
        EditorView.lineWrapping,
        EditorView.updateListener.of((update) => {
          if (!update.docChanged || suppressChange || !snapshot) return;
          const next = update.state.doc.toString();
          const diff = formatChangeDiff(update);
          snapshot.content = next;
          onEdited(snapshot, diff);
        }),
      ],
    });
  }

  function formatChangeDiff(update: ViewUpdate): string {
    const chunks: string[] = [];
    update.changes.iterChanges((fromA, toA, _fromB, _toB, inserted) => {
      const oldLine = update.startState.doc.lineAt(Math.min(fromA, update.startState.doc.length));
      const oldText = update.startState.doc.sliceString(fromA, toA);
      const newText = inserted.toString();
      const lineLabel = oldText.includes('\n') || newText.includes('\n')
        ? `ln ${oldLine.number}-${oldLine.number + Math.max(oldText.split('\n').length, newText.split('\n').length) - 1}`
        : `ln ${oldLine.number}`;
      chunks.push(`${lineLabel}\n- ${oldText || ''}\n+ ${newText || ''}`);
    });
    return chunks.slice(0, 3).join('\n');
  }

  function syncFromSnapshot(canvas: CanvasSnapshot | null) {
    if (!view) return;
    const next = canvas?.content ?? '';
    const current = view.state.doc.toString();
    if (next === current && activeId === canvas?.id) return;

    const scroller = view.scrollDOM;
    const wasNearBottom = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 24;
    suppressChange = true;
    try {
      if (activeId !== canvas?.id) {
        activeId = canvas?.id ?? null;
        activeLanguageKey = languageKey(canvas);
        view.setState(buildState(canvas));
      } else if (next.startsWith(current)) {
        view.dispatch({
          changes: { from: current.length, insert: next.slice(current.length) },
        });
      } else {
        view.dispatch({
          changes: { from: 0, to: view.state.doc.length, insert: next },
        });
      }
      const nextLanguageKey = languageKey(canvas);
      if (nextLanguageKey !== activeLanguageKey) {
        activeLanguageKey = nextLanguageKey;
        view.dispatch({ effects: languageCompartment.reconfigure(languageFor(canvas)) });
      }
    } finally {
      suppressChange = false;
    }
    if (wasNearBottom) {
      requestAnimationFrame(() => {
        scroller.scrollTop = scroller.scrollHeight;
      });
    }
  }

  onMount(() => {
    if (!host) return;
    view = new EditorView({
      state: buildState(snapshot),
      parent: host,
    });
    activeId = snapshot?.id ?? null;
    activeLanguageKey = languageKey(snapshot);
  });

  onDestroy(() => {
    view?.destroy();
    view = null;
  });

  $effect(() => {
    syncFromSnapshot(snapshot);
  });
</script>

<div class="editor-wrap">
  <div bind:this={host} class="editor-host"></div>
  {#if !snapshot?.content}
    <div class="editor-empty" aria-hidden="true">
      {isStreaming ? copy.canvasWaitingTokens : copy.canvasNoContentYet}
    </div>
  {/if}
  {#if isStreaming}
    <div class="stream-badge">
      <span></span>
      Generando
    </div>
  {/if}
</div>

<style>
  .editor-wrap {
    position: relative;
    height: 100%;
    min-height: 0;
    background: var(--surface, #161622);
  }

  .editor-host {
    height: 100%;
  }

  .editor-empty {
    pointer-events: none;
    position: absolute;
    left: 62px;
    top: 16px;
    color: var(--text-3, #6f6f84);
    font-size: 12.5px;
    font-family: 'JetBrains Mono', var(--font-mono, ui-monospace, monospace);
    opacity: 0.62;
  }

  .stream-badge {
    position: absolute;
    right: 12px;
    bottom: 12px;
    display: inline-flex;
    align-items: center;
    gap: 7px;
    padding: 6px 9px;
    border: 1px solid rgba(125, 211, 252, 0.28);
    border-radius: 7px;
    background: rgba(15, 23, 42, 0.78);
    color: #bae6fd;
    font-size: 11px;
    backdrop-filter: blur(8px);
  }

  .stream-badge span {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: #38bdf8;
    animation: blink 1.1s ease-in-out infinite;
  }

  @keyframes blink {
    0%, 100% { opacity: 0.35; transform: scale(0.85); }
    50% { opacity: 1; transform: scale(1.2); }
  }
</style>
