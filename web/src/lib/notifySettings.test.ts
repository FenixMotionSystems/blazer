import { describe, test, expect } from 'bun:test';
import {
  ASK_GRACE_MS,
  DEFAULT_LONG_TASK_SECONDS,
  DEFAULT_NOTIFY_SETTINGS,
  claimFor,
  isLongTask,
  mayAnnounce,
  notifySettingsBody,
  parseNotifySettings,
  waitsOutItsGrace,
} from './notifySettings';

const on = { ...DEFAULT_NOTIFY_SETTINGS, enabled: true };

describe('the notices switch', () => {
  test('absent means off: a page that has not heard from the server is not a yes', () => {
    expect(DEFAULT_NOTIFY_SETTINGS.enabled).toBe(false);
    expect(parseNotifySettings(undefined).enabled).toBe(false);
    expect(parseNotifySettings({}).enabled).toBe(false);
    expect(parseNotifySettings({ enabled: 'yes' }).enabled).toBe(false);
  });

  test('the three boxes are on under the master switch, and sixty seconds is long', () => {
    const settings = parseNotifySettings({ enabled: true });
    expect(settings).toEqual({
      enabled: true,
      coder: true,
      long_tasks: true,
      permissions: true,
      long_task_seconds: 60,
    });
    expect(DEFAULT_LONG_TASK_SECONDS).toBe(60);
  });

  test('a body the server wrote is read as written, and a zero threshold is a typo', () => {
    expect(
      parseNotifySettings({
        enabled: true,
        coder: false,
        long_tasks: false,
        permissions: false,
        long_task_seconds: 300,
      }),
    ).toEqual({
      enabled: true,
      coder: false,
      long_tasks: false,
      permissions: false,
      long_task_seconds: 300,
    });
    expect(parseNotifySettings({ long_task_seconds: 0 }).long_task_seconds).toBe(60);
    expect(parseNotifySettings({ long_task_seconds: -5 }).long_task_seconds).toBe(60);
  });

  test('a save carries only what changed, so one tab cannot overwrite the rest', () => {
    expect(notifySettingsBody({ enabled: true })).toEqual({ enabled: true });
    expect(notifySettingsBody({ long_tasks: false, long_task_seconds: 120 })).toEqual({
      long_tasks: false,
      long_task_seconds: 120,
    });
    expect(notifySettingsBody({})).toEqual({});
  });
});

describe('what is worth a notice', () => {
  test('a Coder job is the Coder box, whatever it says', () => {
    expect(claimFor('done', 'coder')).toBe('coder');
    expect(claimFor('permission', 'coder')).toBe('coder');
    expect(mayAnnounce({ ...on, coder: false }, 'coder', false)).toBe(false);
    expect(mayAnnounce({ ...on, long_tasks: false }, 'coder', false)).toBe(true);
  });

  test('a permission and a question are the permissions box', () => {
    expect(claimFor('permission', 'chat')).toBe('permissions');
    expect(claimFor('answer', 'remote')).toBe('permissions');
    expect(mayAnnounce({ ...on, permissions: false }, 'permissions', false)).toBe(false);
  });

  test('the normal chat never speaks: a two-second turn is not a long task', () => {
    expect(claimFor('done', 'chat')).toBe('long_tasks');
    expect(isLongTask(on, 2_000)).toBe(false);
    expect(mayAnnounce(on, 'long_tasks', isLongTask(on, 2_000))).toBe(false);
    expect(isLongTask(on, 60_000)).toBe(true);
    expect(mayAnnounce(on, 'long_tasks', isLongTask(on, 60_000))).toBe(true);
  });

  test('the master switch closes everything, and the threshold is the one set', () => {
    for (const claim of ['coder', 'long_tasks', 'permissions'] as const) {
      expect(mayAnnounce({ ...on, enabled: false }, claim, true)).toBe(false);
    }
    expect(isLongTask({ ...on, long_task_seconds: 300 }, 60_000)).toBe(false);
    expect(isLongTask({ ...on, long_task_seconds: 300 }, 300_000)).toBe(true);
    expect(mayAnnounce({ ...on, long_tasks: false }, 'long_tasks', true)).toBe(false);
  });

  test('an ask waits fifteen seconds before it is worth showing', () => {
    expect(ASK_GRACE_MS).toBe(15_000);
    expect(waitsOutItsGrace('permission')).toBe(true);
    expect(waitsOutItsGrace('answer')).toBe(true);
    expect(waitsOutItsGrace('done')).toBe(false);
  });
});
