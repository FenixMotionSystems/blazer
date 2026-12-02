import { describe, test, expect } from 'bun:test';
import {
  notificationText,
  presenceBody,
  pushSupport,
  remoteTransitionReason,
  serverFrameReason,
  shouldNotify,
  type NotifyCopy,
} from './notifications';
import { copyFor } from '$lib/i18n';

const es = copyFor('es');
const copy: NotifyCopy = {
  permissionTool: es.notifyPermissionTool,
  permission: es.notifyPermission,
  answer: es.notifyAnswer,
  done: es.notifyDone,
};

describe('notification wording', () => {
  test('a remote session names its computer and says what it waits for', () => {
    expect(
      notificationText('permission', { id: 'tui-1', title: 'Arreglar el build', machine: 'workstation' }, copy, 'bash'),
    ).toEqual({ title: 'Blazer · workstation', body: 'espera tu permiso para bash' });
  });

  test('a server session falls back to its own name when no computer is given', () => {
    expect(
      notificationText('done', { id: 's1', title: 'USB para comercializar' }, copy),
    ).toEqual({ title: 'Blazer · USB para comercializar', body: 'ha terminado' });
  });

  test('a permission without a tool name still reads as a sentence', () => {
    expect(notificationText('permission', { id: 'x', title: 'Workstation' }, copy).body).toBe(
      'espera tu permiso',
    );
  });

  test('a question says it waits for an answer, in English too', () => {
    const en = copyFor('en');
    expect(
      notificationText('answer', { id: 'x', title: 'Workstation' }, {
        permissionTool: en.notifyPermissionTool,
        permission: en.notifyPermission,
        answer: en.notifyAnswer,
        done: en.notifyDone,
      }).body,
    ).toBe('is waiting for your answer');
  });

  test('a nameless session still says Blazer', () => {
    expect(notificationText('done', { id: 'x', title: '' }, copy).title).toBe('Blazer');
  });
});

describe('when a notification is shown', () => {
  const granted = { enabled: true, permission: 'granted' as const };

  test('nothing when the person switched them off', () => {
    expect(shouldNotify({ ...granted, enabled: false, openSessionId: null, pageVisible: true }, 's1')).toBe(false);
  });

  test('nothing when the browser never granted permission', () => {
    expect(
      shouldNotify({ enabled: true, permission: 'default', openSessionId: null, pageVisible: false }, 's1'),
    ).toBe(false);
    expect(
      shouldNotify({ enabled: true, permission: 'denied', openSessionId: null, pageVisible: false }, 's1'),
    ).toBe(false);
  });

  test('nothing for the session being watched in the tab in front', () => {
    expect(shouldNotify({ ...granted, openSessionId: 's1', pageVisible: true }, 's1')).toBe(false);
  });

  test('yes for another session, and for the open one when the tab is hidden', () => {
    expect(shouldNotify({ ...granted, openSessionId: 's1', pageVisible: true }, 's2')).toBe(true);
    expect(shouldNotify({ ...granted, openSessionId: 's1', pageVisible: false }, 's1')).toBe(true);
  });
});

describe('remote state transitions', () => {
  test('a session that starts waiting for a permission or an answer is news', () => {
    expect(remoteTransitionReason('working', 'waiting_permission')).toBe('permission');
    expect(remoteTransitionReason('idle', 'waiting_answer')).toBe('answer');
  });

  test('staying in the same waiting state is not', () => {
    expect(remoteTransitionReason('waiting_permission', 'waiting_permission')).toBeNull();
    expect(remoteTransitionReason('waiting_answer', 'waiting_answer')).toBeNull();
  });

  test('a turn that finishes is news only when it was working', () => {
    expect(remoteTransitionReason('working', 'idle')).toBe('done');
    expect(remoteTransitionReason('waiting_permission', 'idle')).toBeNull();
    expect(remoteTransitionReason(undefined, 'idle')).toBeNull();
  });
});

describe('server frames', () => {
  test('only a call that needs approval is a permission', () => {
    expect(serverFrameReason({ type: 'tool_request', requires_approval: true })).toBe('permission');
    expect(serverFrameReason({ type: 'tool_request', requires_approval: false })).toBeNull();
  });

  test('a question and the end of a turn', () => {
    expect(serverFrameReason({ type: 'ask_user_question' })).toBe('answer');
    expect(serverFrameReason({ type: 'done' })).toBe('done');
    expect(serverFrameReason({ type: 'chunk' })).toBeNull();
  });
});

describe('web push support', () => {
  const base = {
    notifications: true,
    serviceWorker: true,
    pushManager: true,
    secureContext: true,
    ios: false,
    standalone: false,
  };

  test('a secure desktop browser has everything', () => {
    expect(pushSupport(base)).toBe('supported');
  });

  test('http and a browser without the APIs are told apart', () => {
    expect(pushSupport({ ...base, secureContext: false })).toBe('insecure');
    expect(pushSupport({ ...base, pushManager: false })).toBe('no-push');
    expect(pushSupport({ ...base, notifications: false })).toBe('no-notifications');
  });

  test('on iOS an installed web app is required', () => {
    expect(pushSupport({ ...base, ios: true })).toBe('ios-needs-install');
    expect(pushSupport({ ...base, ios: true, standalone: true })).toBe('supported');
  });
});

describe('the presence note the server reads', () => {
  test('names the session, whether it is in front, and the browser that has it', () => {
    expect(presenceBody('s1', true, 'https://push.example/phone')).toEqual({
      session_id: 's1',
      visible: true,
      endpoint: 'https://push.example/phone',
    });
  });

  test('a browser with no push subscription claims nothing', () => {
    expect(presenceBody('s1', false, null)).toEqual({ session_id: 's1', visible: false });
    expect(presenceBody('s1', true, '  ')).toEqual({ session_id: 's1', visible: true });
  });

  test('the ids travel without the spaces around them', () => {
    expect(presenceBody('  s1 ', true, ' https://push.example/phone ')).toEqual({
      session_id: 's1',
      visible: true,
      endpoint: 'https://push.example/phone',
    });
  });
});
