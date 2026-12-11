import { describe, expect, test } from 'bun:test';
import { I18N } from '$lib/i18n';

const ES = I18N.es as Record<string, string>;
const EN = I18N.en as Record<string, string>;

/**
 * The ChatGPT subscription is reached through OpenAI's official path for a
 * client that is not theirs (lot 86), and since lot 197 that path is what a
 * fresh installation starts on — so the notice under the option can no longer
 * say OpenAI has not given permission. What is still true, and what the person
 * has to know before spending a plan, is that it spends the plan of the account
 * that signs in, and that it has only ever been tried against fake servers.
 * This guards the wording, not the markup.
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

  test('both languages name OpenAI and its official path', () => {
    for (const [locale, notice] of notices) {
      expect({ locale, openai: /openai/i.test(notice ?? '') }).toEqual({ locale, openai: true });
      expect({ locale, official: /oficial|official/i.test(notice ?? '') }).toEqual({
        locale,
        official: true,
      });
    }
  });

  test('both languages say the plan spent is the one of the account that signs in', () => {
    for (const [locale, notice] of notices) {
      expect({ locale, plan: /plan/i.test(notice ?? '') }).toEqual({ locale, plan: true });
      expect({ locale, own: /tu propia cuenta|your own account/i.test(notice ?? '') }).toEqual({
        locale,
        own: true,
      });
    }
  });

  test('neither language claims OpenAI has not given permission', () => {
    for (const [locale, notice] of notices) {
      expect({ locale, permission: /permiso|permission/i.test(notice ?? '') }).toEqual({
        locale,
        permission: false,
      });
    }
  });
});
