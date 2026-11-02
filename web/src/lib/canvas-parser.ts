/**
 * Canvas streaming parser.
 *
 * Detects `:::canvas type=html title="..."` / `:::canvasedit ...` and `:::end` markers inside
 * streaming tokens. When a canvas block is detected, content is routed
 * to the canvas panel instead of the chat bubble.
 *
 * Protocol:
 *   :::canvas type=html title="My App"
 *   <!DOCTYPE html>...
 *   :::end
 *
 * Supported types: html, markdown, code, slides
 */

import type { CanvasType } from '$lib/types';

const ATTR_RE = /(\w+)=(?:"([^"]*)"|(\S+))/g;

export interface CanvasParseResult {
  /** Content that should go to the chat bubble (everything outside canvas blocks) */
  chatContent: string;
  /** Whether we're currently inside a canvas block (streaming in progress) */
  inCanvas: boolean;
}

export interface ParsedCanvasState {
  active: boolean;
  title: string;
  type: CanvasType;
  content: string;
  language?: string;
  viewMode: 'code' | 'preview';
}

export interface ParsedCanvasEditState {
  title: string;
  type: CanvasType;
  content: string;
  language?: string;
}

/**
 * Stateful canvas parser. Create one per streaming turn, feed it chunks,
 * and query `.state` for the current canvas content.
 */
export class CanvasParser {
  private _block: 'canvas' | 'canvasedit' | null = null;
  private _buffer = '';
  private _chatPrefix = '';
  private _canvasContent = '';
  private _canvasType: CanvasType = 'html';
  private _canvasTitle = '';
  private _canvasLanguage?: string;
  private _editContent = '';
  private _editType: CanvasType = 'html';
  private _editTitle = '';
  private _editLanguage?: string;
  private _completedEdits: ParsedCanvasEditState[] = [];
  private _completedCanvases: ParsedCanvasState[] = [];

  /** Reset for a new streaming turn */
  reset(): void {
    this._block = null;
    this._buffer = '';
    this._chatPrefix = '';
    this._canvasContent = '';
    this._canvasType = 'html';
    this._canvasTitle = '';
    this._canvasLanguage = undefined;
    this._editContent = '';
    this._editType = 'html';
    this._editTitle = '';
    this._editLanguage = undefined;
    this._completedEdits = [];
    this._completedCanvases = [];
  }

  /** Feed a raw chunk from the stream. Returns chat content to display. */
  feed(raw: string): string {
    this._buffer += raw;
    return this._flush();
  }

  /** Get the current canvas state */
  get state(): ParsedCanvasState {
    return {
      active: this._block === 'canvas' || this._canvasContent.length > 0,
      title: this._canvasTitle,
      type: this._canvasType,
      content: this._canvasContent,
      language: this._canvasLanguage,
      viewMode: this._canvasType === 'html' ? 'preview' : 'code',
    };
  }

  /** Whether a canvas block is currently open (streaming in progress) */
  get inCanvas(): boolean {
    return this._block === 'canvas';
  }

  /** Whether a canvas edit block is currently open (streaming in progress) */
  get inCanvasEdit(): boolean {
    return this._block === 'canvasedit';
  }

  /** Whether a canvas block was completed this turn */
  get hasCanvasContent(): boolean {
    return this._canvasContent.length > 0;
  }

  /** Current streamed edit patch, for display/debug purposes */
  get editState(): ParsedCanvasEditState {
    return {
      title: this._editTitle,
      type: this._editType,
      content: this._editContent,
      language: this._editLanguage,
    };
  }

  consumeCompletedEdits(): ParsedCanvasEditState[] {
    const edits = this._completedEdits;
    this._completedEdits = [];
    return edits;
  }

  /** Plain (non-edit) canvas blocks completed this turn, one entry per :::canvas...:::end. */
  consumeCompletedCanvases(): ParsedCanvasState[] {
    const canvases = this._completedCanvases;
    this._completedCanvases = [];
    return canvases;
  }

  private _flush(): string {
    let chat = '';

    while (this._buffer.length > 0) {
      if (!this._block) {
        // Look for canvas/canvasedit open marker at start of line
        const marker = this._findOpenMarker();
        if (!marker) {
          // No marker found. If buffer ends with a partial marker, hold it back.
          // Otherwise, emit everything but the last potential partial marker.
          const partialLen = this._partialMarkerLength();
          if (this._buffer.length > partialLen) {
            const safe = this._buffer.slice(0, this._buffer.length - partialLen);
            if (safe.length > 0) {
              chat += safe;
              this._buffer = this._buffer.slice(safe.length);
            }
          }
          break;
        }

        // Content before the marker → chat
        if (marker.idx > 0) {
          chat += this._buffer.slice(0, marker.idx);
        }

        // Parse the marker line to get attributes
        const afterMarker = this._buffer.slice(marker.idx);
        const newlineIdx = afterMarker.indexOf('\n');
        if (newlineIdx === -1) {
          // Marker line incomplete — hold back everything from marker onward
          this._buffer = afterMarker;
          break;
        }

        const markerLine = afterMarker.slice(0, newlineIdx).trim();
        const attrs = this._parseAttrs(markerLine);
        if (marker.kind === 'canvas') {
          this._canvasType = (attrs.type as CanvasType) || 'html';
          this._canvasTitle = attrs.title || '';
          this._canvasLanguage = attrs.language;
          this._canvasContent = '';
        } else {
          this._editType = (attrs.type as CanvasType) || 'html';
          this._editTitle = attrs.title || '';
          this._editLanguage = attrs.language;
          this._editContent = '';
        }

        this._block = marker.kind;
        this._buffer = afterMarker.slice(newlineIdx + 1);
        continue;
      }

      // Inside canvas/canvasedit — look for close marker
      const closeIdx = this._buffer.indexOf(':::end');
      if (closeIdx === -1) {
        // Hold back everything (could be split ":::en" + "d")
        // But still accumulate content (except potential partial marker)
        const partialEnd = this._partialEndLength();
        if (this._buffer.length > partialEnd) {
          this._appendBlockContent(this._buffer.slice(0, this._buffer.length - partialEnd));
          this._buffer = this._buffer.slice(this._buffer.length - partialEnd);
        }
        break;
      }

      // Content before close marker → active block
      if (closeIdx > 0) {
        this._appendBlockContent(this._buffer.slice(0, closeIdx));
      }

      if (this._block === 'canvasedit') {
        this._completedEdits.push({
          title: this._editTitle,
          type: this._editType,
          content: this._editContent,
          language: this._editLanguage,
        });
      } else if (this._block === 'canvas') {
        this._completedCanvases.push({
          active: true,
          title: this._canvasTitle,
          type: this._canvasType,
          content: this._canvasContent,
          language: this._canvasLanguage,
          viewMode: this._canvasType === 'html' ? 'preview' : 'code',
        });
      }

      this._block = null;
      this._buffer = this._buffer.slice(closeIdx + 6); // skip ':::end'
    }

    return chat;
  }

  private _appendBlockContent(content: string): void {
    if (this._block === 'canvas') {
      this._canvasContent += content;
    } else if (this._block === 'canvasedit') {
      this._editContent += content;
    }
  }

  /** Find position of canvas markers in buffer (must be at line start or after newline) */
  private _findOpenMarker(): { idx: number; kind: 'canvas' | 'canvasedit' } | null {
    let searchFrom = 0;
    while (searchFrom < this._buffer.length) {
      const idx = this._buffer.indexOf(':::canvas', searchFrom);
      if (idx === -1) return null;
      // Must be at start of line (start of buffer or preceded by newline)
      if (idx === 0 || this._buffer[idx - 1] === '\n') {
        const kind = this._buffer.startsWith(':::canvasedit', idx) ? 'canvasedit' : 'canvas';
        return { idx, kind };
      }
      searchFrom = idx + 1;
    }
    return null;
  }

  /** How many chars at end of buffer could be a partial canvas marker */
  private _partialMarkerLength(): number {
    const markers = [':::canvas', ':::canvasedit'];
    let best = 0;
    for (const marker of markers) {
      for (let len = Math.min(marker.length - 1, this._buffer.length); len > 0; len--) {
        if (this._buffer.endsWith(marker.slice(0, len))) {
          best = Math.max(best, len);
        }
      }
    }
    return best;
  }

  /** How many chars at end of buffer could be a partial ":::end" marker */
  private _partialEndLength(): number {
    const marker = ':::end';
    for (let len = Math.min(marker.length - 1, this._buffer.length); len > 0; len--) {
      if (this._buffer.endsWith(marker.slice(0, len))) {
        return len;
      }
    }
    return 0;
  }

  private _parseAttrs(markerLine: string): Record<string, string> {
    const attrs: Record<string, string> = {};
    const rest = markerLine.replace(/^:::canvasedit\s*/, '').replace(/^:::canvas\s*/, '');
    let match: RegExpExecArray | null;
    ATTR_RE.lastIndex = 0;
    while ((match = ATTR_RE.exec(rest)) !== null) {
      attrs[match[1]] = match[2] ?? match[3];
    }
    return attrs;
  }
}

/**
 * `canvas_edit` carries its changes as `edits` (2026-11-02, no more
 * :::canvasedit blocks). Each valid edit becomes the patch text the
 * search/replace applier already reads; malformed ones are skipped (the
 * server refuses a call whose edits are malformed before it reaches here).
 */
export function patchesFromEdits(edits: unknown): string[] {
  if (!Array.isArray(edits)) return [];
  const patches: string[] = [];
  for (const edit of edits) {
    if (!edit || typeof edit !== 'object') continue;
    const e = edit as Record<string, unknown>;
    const str = (key: string) => (typeof e[key] === 'string' ? (e[key] as string) : undefined);
    const search = str('search');
    const replace = str('replace');
    if (search && replace !== undefined) {
      patches.push(`<<<<<<< SEARCH\n${search}\n=======\n${replace}\n>>>>>>> REPLACE`);
      continue;
    }
    const text = str('text');
    const after = str('insert_after');
    const before = str('insert_before');
    const anchor = after ?? before;
    if (anchor && text !== undefined) {
      // The applier reads the anchor between quotes: pick the kind it lacks.
      const quoted = anchor.includes('"') ? `'${anchor}'` : `"${anchor}"`;
      patches.push(`@@ insert ${after !== undefined ? 'after' : 'before'} ${quoted}\n${text}`);
    }
  }
  return patches;
}
