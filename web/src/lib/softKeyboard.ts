/**
 * Does Enter send the message, or does it type a newline?
 *
 * On a physical keyboard the contract is Enter = send, Shift+Enter = newline.
 * On a touch keyboard there is no Shift+Enter, so that contract leaves no way
 * at all to write a second line: every Enter sent the message. WhatsApp,
 * Telegram and ChatGPT all solve this the same way — on a phone Enter types a
 * newline and the send button is the only way to send — and so do we.
 *
 * That means guessing whether the keyboard is glass or plastic. There is no
 * API for "is this a soft keyboard", so this is a heuristic; the two signals
 * below are the least wrong ones available, and the failure mode of each is
 * documented where it is used.
 */

/** The subset of `Navigator` + `matchMedia` the guess needs, so it can be tested. */
export interface InputEnvironment {
  /** `(q) => window.matchMedia(q).matches` */
  matches?: (query: string) => boolean;
  /** `navigator.userAgentData` — Chromium only. */
  userAgentData?: { mobile?: boolean };
  /** `navigator.userAgent` */
  userAgent?: string;
}

/**
 * True when the device's keyboard is drawn on glass.
 *
 * Signal 1 — `(pointer: coarse)`: the *primary* pointing device is imprecise,
 * i.e. a finger. This is the honest signal and covers phones and tablets,
 * including an iPad with a trackpad (iPadOS keeps the primary pointer coarse).
 * It is deliberately not `(any-pointer: coarse)`, which is also true of a
 * touchscreen laptop — that machine has a real keyboard and must keep
 * Enter-to-send. Viewport width is not used at all: a narrow desktop window is
 * not a phone, and a phone in the browser's "desktop mode" reports a wide one.
 *
 * Signal 2 — the user agent, but only ever to *add* a phone, never to remove
 * one. Chromium and Firefox on Android trust a "virtual mouse" input device
 * that some OEM firmware (Samsung, older OnePlus) always reports, so those
 * phones claim `pointer: fine` and signal 1 misses them
 * (https://github.com/mdn/browser-compat-data/issues/24451). The match is
 * narrow — an Android phone or an iPhone — because a wrong "yes" here costs a
 * real keyboard its Enter-to-send.
 *
 * What it still gets wrong:
 *  - A tablet or phone with a Bluetooth keyboard attached reads as touch, so
 *    Enter types a newline and sending needs the button. Nothing distinguishes
 *    that setup from a bare tablet, and this way round the message is only
 *    slower to send, never sent half-written.
 *  - A phone in the browser's "desktop mode" is telling every API to lie about
 *    being a phone; both signals go with the lie and Enter goes back to
 *    sending. The `keyCode === 229` guard in `shouldSendOnEnter` still catches
 *    the soft keyboards that route Enter through the IME, and the point of
 *    this whole change is that reaching for desktop mode is no longer needed.
 */
export function hasSoftKeyboard(env: InputEnvironment): boolean {
  if (env.matches?.('(pointer: coarse)')) return true;
  if (env.userAgentData?.mobile === true) return true;
  const ua = env.userAgent ?? '';
  return /iPhone|iPod/.test(ua) || (/Android/.test(ua) && /Mobile/.test(ua));
}

/** The part of a `KeyboardEvent` the decision reads. */
export interface EnterKeyPress {
  key: string;
  shiftKey: boolean;
  /** True while an IME is composing (predictive text, CJK candidates). */
  isComposing?: boolean;
  /** 229 is the "the IME is handling this" placeholder. */
  keyCode?: number;
}

/**
 * True only when the handler should swallow the key and send. Every other
 * case returns false and lets the textarea do what it would have done, which
 * for Enter is a newline.
 */
export function shouldSendOnEnter(e: EnterKeyPress, softKeyboard: boolean): boolean {
  if (e.key !== 'Enter') return false;
  // Shift+Enter is the explicit newline on a physical keyboard.
  if (e.shiftKey) return false;
  // The keypress belongs to an IME, not to the user: Android soft keyboards
  // and every CJK input method confirm a candidate with Enter, and sending
  // there would fire off a half-composed word. True on a desktop too, which is
  // why this is checked before the device guess.
  if (e.isComposing || e.keyCode === 229) return false;
  return !softKeyboard;
}
