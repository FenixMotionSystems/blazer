import { describe, test, expect } from 'bun:test';
import { migrateLegacyServerUrl, pickServerUrl, LEGACY_LOCALHOST_DEFAULT } from './serverUrl';

describe('migrateLegacyServerUrl', () => {
  test('maps the legacy localhost default to empty (so same-origin wins)', () => {
    expect(migrateLegacyServerUrl(LEGACY_LOCALHOST_DEFAULT)).toBe('');
    expect(migrateLegacyServerUrl('  http://localhost:8080  ')).toBe('');
  });

  test('maps blank/undefined to empty', () => {
    expect(migrateLegacyServerUrl(undefined)).toBe('');
    expect(migrateLegacyServerUrl(null)).toBe('');
    expect(migrateLegacyServerUrl('   ')).toBe('');
  });

  test('keeps a genuine user-set override', () => {
    expect(migrateLegacyServerUrl('https://blazer.example.com')).toBe('https://blazer.example.com');
    // A different localhost port is a real choice, not the legacy default.
    expect(migrateLegacyServerUrl('http://localhost:9000')).toBe('http://localhost:9000');
  });
});

describe('pickServerUrl', () => {
  // The core bug: a server-served web at a LAN IP / Tailscale host must talk to
  // that same origin, not the baked-in localhost default.
  test('uses the page origin when no real override is set', () => {
    expect(pickServerUrl(LEGACY_LOCALHOST_DEFAULT, 'http://192.0.2.10:8181')).toBe(
      'http://192.0.2.10:8181',
    );
    expect(pickServerUrl('', 'https://blazer.example.ts.net')).toBe('https://blazer.example.ts.net');
    expect(pickServerUrl(undefined, 'http://192.0.2.10:8181')).toBe('http://192.0.2.10:8181');
  });

  test('a genuine override still wins over the origin', () => {
    expect(pickServerUrl('https://remote.example.com', 'http://192.0.2.10:8181')).toBe(
      'https://remote.example.com',
    );
  });

  test('strips trailing slashes from an override', () => {
    expect(pickServerUrl('https://remote.example.com/', 'http://x')).toBe(
      'https://remote.example.com',
    );
    expect(pickServerUrl('https://remote.example.com///', 'http://x')).toBe(
      'https://remote.example.com',
    );
  });

  test('falls back to empty string when there is neither override nor origin (SSR)', () => {
    expect(pickServerUrl(undefined, undefined)).toBe('');
  });
});
