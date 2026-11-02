/**
 * Clipboard writes that also work on plain http:// (LAN / self-hosted).
 *
 * Browsers expose `navigator.clipboard` only in secure contexts (https or
 * localhost). On http:// it is `undefined`, so we fall back to the legacy
 * `document.execCommand('copy')` path, which still works from a user gesture.
 */

export interface ClipboardWriter {
  writeText(text: string): Promise<void>;
}

export interface CopyDeps {
  clipboard: ClipboardWriter | null | undefined;
  isSecureContext: boolean;
  fallback: (text: string) => boolean;
}

/** Testable core: modern API when available and secure, else the fallback. Never throws. */
export async function copyTextWith(deps: CopyDeps, text: string): Promise<boolean> {
  if (deps.isSecureContext && typeof deps.clipboard?.writeText === 'function') {
    try {
      await deps.clipboard.writeText(text);
      return true;
    } catch {
      // Permission denied or similar: try the legacy path below.
    }
  }
  try {
    return deps.fallback(text) === true;
  } catch {
    return false;
  }
}

/** Legacy copy via an off-screen textarea and execCommand. Returns whether it worked. */
export function legacyCopy(text: string): boolean {
  if (typeof document === 'undefined' || !document.body) return false;
  const previous = document.activeElement as HTMLElement | null;
  const ta = document.createElement('textarea');
  ta.readOnly = true;
  ta.value = text;
  ta.style.cssText = 'position:fixed; top:-1000px; opacity:0';
  let ok = false;
  try {
    document.body.appendChild(ta);
    ta.select();
    ta.setSelectionRange(0, text.length);
    ok = document.execCommand('copy');
  } catch {
    ok = false;
  } finally {
    ta.remove();
    previous?.focus?.();
  }
  return ok;
}

/** Copy text to the clipboard. Resolves to true on success; never rejects. */
export async function copyText(text: string): Promise<boolean> {
  return copyTextWith(
    {
      clipboard: typeof navigator !== 'undefined' ? navigator.clipboard : undefined,
      isSecureContext: typeof window !== 'undefined' && window.isSecureContext === true,
      fallback: legacyCopy,
    },
    text,
  );
}
