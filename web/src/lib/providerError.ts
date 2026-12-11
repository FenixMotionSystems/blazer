import { copyFor } from '$lib/i18n';
import type { Locale } from '$lib/stores/app.svelte';

/**
 * A provider failure, with Blazer's own label and advice said in the language of
 * the person reading it (lot 205, decision 17.1).
 *
 * The text arrives composed by `blazer-common`: the provider's words, then an
 * English label in parentheses (`HTTP 429 (rate limit / quota): …`) and, under a
 * blank line, one sentence of advice written in BOTH languages, because that
 * crate has no interface to ask. Neither belongs on a screen in Spanish.
 *
 * What is replaced here is Blazer's own text, never the provider's prose: the
 * table below holds the exact phrases `provider_error::describe` writes and the
 * exact openings `provider_error::advice` writes. A new class there needs a row
 * here, exactly as it needs a key in the TUI's `.ftl` files.
 */

type Row = { opens: string[]; label: string; advice: string; wait?: string };

const ROWS: Row[] = [
  {
    opens: ['context window exceeded'],
    label: 'providerErrorLabelContext',
    advice: 'providerErrorAdviceContext',
  },
  {
    opens: ['request body too large'],
    label: 'providerErrorLabelRequestTooLarge',
    advice: 'providerErrorAdviceRequestTooLarge',
  },
  {
    opens: ['no first byte from the provider'],
    label: 'providerErrorLabelNoFirstByte',
    advice: '',
  },
  {
    opens: ['rate limit / quota'],
    label: 'providerErrorLabelRateLimit',
    advice: 'providerErrorAdviceRateLimit',
    wait: 'providerErrorAdviceRateLimitWait',
  },
  {
    opens: ['subscription window spent'],
    label: 'providerErrorLabelSubscription',
    advice: '',
  },
  {
    opens: ['provider key limit'],
    label: 'providerErrorLabelKeyLimit',
    advice: 'providerErrorAdviceKeyLimit',
  },
  {
    opens: ['provider balance exhausted'],
    label: 'providerErrorLabelBalance',
    advice: 'providerErrorAdviceBalance',
  },
  { opens: ['authentication failed'], label: 'providerErrorLabelAuth', advice: '' },
  { opens: ['provider server error'], label: 'providerErrorLabelServer', advice: '' },
];

/** The advice `provider_error::advice` writes, by the sentences it opens with. */
const ADVICES: Array<{ opens: string[]; key: string; wait?: string }> = [
  {
    opens: [
      'El saldo de la cuenta del proveedor está agotado',
      'The provider account is out of balance',
    ],
    key: 'providerErrorAdviceBalance',
  },
  {
    opens: ['El tope de gasto de esta clave está agotado', "This key's own spend limit is spent"],
    key: 'providerErrorAdviceKeyLimit',
  },
  {
    opens: ['El proveedor limita el ritmo', 'The provider is rate-limiting'],
    key: 'providerErrorAdviceRateLimit',
    wait: 'providerErrorAdviceRateLimitWait',
  },
  {
    opens: [
      'La petición es demasiado grande para el proveedor',
      'The request is too large for the provider',
    ],
    key: 'providerErrorAdviceRequestTooLarge',
  },
  {
    opens: [
      'La sesión no cabe en la ventana del proveedor',
      "The session does not fit the provider's window",
    ],
    key: 'providerErrorAdviceContext',
  },
];

/**
 * The same failure, in `locale`: Blazer's label and advice translated, the
 * provider's words untouched. A sentence this module does not recognise is left
 * exactly as it came — never reworded, never dropped.
 */
export function providerErrorText(text: string, locale: Locale): string {
  if (!text) return text;
  const words = copyFor(locale) as unknown as Record<string, string>;
  let body = text;

  let labelKey: string | undefined;
  for (const row of ROWS) {
    const marked = ` (${row.opens[0]})`;
    if (body.includes(marked)) {
      labelKey = row.label;
      body = body.replace(marked, '');
    }
  }

  let adviceKey: string | undefined;
  let secs: string | undefined;
  const cut = body.lastIndexOf('\n\n');
  if (cut >= 0) {
    const tail = body.slice(cut + 2);
    for (const row of ADVICES) {
      if (row.opens.some((open) => tail.startsWith(open))) {
        // Only the rate-limit sentence names the wait, and the figure travels
        // inside the sentence being replaced.
        const wait = row.wait ? /\b(\d+)\s*s\b/.exec(tail) : null;
        adviceKey = wait ? row.wait : row.key;
        secs = wait?.[1];
        body = body.slice(0, cut);
        break;
      }
    }
  }

  if (labelKey && words[labelKey]) {
    body = `${body} (${words[labelKey]})`;
  }
  if (adviceKey && words[adviceKey]) {
    const sentence = secs ? words[adviceKey].replace('{ $secs }', secs) : words[adviceKey];
    body = `${body}\n\n${sentence}`;
  }
  return body;
}
