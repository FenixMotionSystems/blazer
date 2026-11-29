import { describe, expect, test } from 'bun:test';
import { I18N } from '$lib/i18n';

const ES = I18N.es as Record<string, string>;
const EN = I18N.en as Record<string, string>;

/**
 * The ChatGPT subscription works, but OpenAI has not approved reaching it from
 * a client that is not theirs (`docs/specs/2026-09-12-chatgpt-subscription-permission.md`),
 * and the owner decided on 2026-11-29 to keep the code and say so
 * (`intern/DECISIONES.md`, «Resueltas por Javiju el 29-11», point 4). The
 * settings screen is where that shows, so the notice under the option has to
 * carry both halves of the truth in both languages: experimental, and still
 * waiting for OpenAI. This guards the wording, not the markup.
 */
describe('the ChatGPT subscription notice', () => {
  const notices = [
    ['es', ES.chatgptExperimentalNotice],
    ['en', EN.chatgptExperimentalNotice],
  ] as const;

  test('it exists in Spanish and in English', () => {
    for (const [locale, notice] of notices) {
      expect({ locale, missing: !notice }).toEqual({ locale, missing: false });
    }
  });

  test('both languages call it experimental', () => {
    for (const [locale, notice] of notices) {
      expect({ locale, experimental: /experimental/i.test(notice ?? '') }).toEqual({
        locale,
        experimental: true,
      });
    }
  });

  test('both languages say the permission from OpenAI is still pending', () => {
    for (const [locale, notice] of notices) {
      expect({ locale, openai: /openai/i.test(notice ?? '') }).toEqual({ locale, openai: true });
      expect({ locale, pending: /permiso|permission/i.test(notice ?? '') }).toEqual({
        locale,
        pending: true,
      });
    }
  });
});
