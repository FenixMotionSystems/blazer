import { describe, test, expect } from 'bun:test';
import { remoteRowsFromSessions, remoteStateLabelKey, remoteStateDotClass, asRemoteState } from './sessions';

// The server's /api/sessions keeps every session in one array and marks the
// ones that live on somebody's computer with `origin: "remote"` (D4). The list
// has to tell them apart, name the computer and say what each one is doing.
describe('remote sessions list', () => {
  const remote = {
    id: 'tui-abc',
    title: 'Arreglar el build',
    preview: '/home/user/proyectos/blazer',
    project_dir: '/home/user/proyectos/blazer',
    agent_slug: null,
    parent_session_id: null,
    model: 'deepseek-v4.1',
    provider_id: null,
    origin: 'remote',
    machine: 'workstation',
    connected: true,
    state: 'working',
    created_at: '2026-11-18T10:00:00+00:00',
    last_updated: '2026-11-18T10:04:00+00:00',
  };
  const local = {
    id: 's1',
    title: 'USB para comercializar',
    preview: 'Sí, ese programa existe',
    mode: 'chat',
    created_at: '2026-11-18T09:00:00+00:00',
    last_updated: '2026-11-18T09:30:00+00:00',
  };

  test('keeps only the rows the server marks remote, and names the computer', () => {
    expect(remoteRowsFromSessions({ sessions: [local, remote] })).toEqual([
      {
        id: 'tui-abc',
        title: 'Arreglar el build',
        machine: 'workstation',
        state: 'working',
        connected: true,
        workspace: '/home/user/proyectos/blazer',
        lastAt: '2026-11-18T10:04:00+00:00',
      },
    ]);
  });

  test('a payload with no sessions, or garbage in them, yields nothing to show', () => {
    expect(remoteRowsFromSessions(undefined)).toEqual([]);
    expect(remoteRowsFromSessions({})).toEqual([]);
    expect(remoteRowsFromSessions({ sessions: 'nope' })).toEqual([]);
    expect(remoteRowsFromSessions({ sessions: [null, 3, { origin: 'remote' }] })).toEqual([]);
  });

  test('an unknown state falls back to idle instead of an empty row', () => {
    expect(asRemoteState('working')).toBe('working');
    expect(asRemoteState('waiting_permission')).toBe('waiting_permission');
    expect(asRemoteState('waiting_answer')).toBe('waiting_answer');
    expect(asRemoteState('idle')).toBe('idle');
    expect(asRemoteState('something-new')).toBe('idle');
    expect(asRemoteState(undefined)).toBe('idle');
  });

  test('the row says what it is doing, and says disconnected first', () => {
    expect(remoteStateLabelKey({ connected: true, state: 'working' })).toBe('remoteWorking');
    expect(remoteStateLabelKey({ connected: true, state: 'waiting_permission' })).toBe('remoteWaitingPermission');
    expect(remoteStateLabelKey({ connected: true, state: 'waiting_answer' })).toBe('remoteWaitingAnswer');
    expect(remoteStateLabelKey({ connected: true, state: 'idle' })).toBe('remoteIdle');
    // Whatever it was doing last, an owner that is gone is just gone.
    expect(remoteStateLabelKey({ connected: false, state: 'working' })).toBe('remoteDisconnected');
  });

  test('the dot is green when it is there, and never green when it is not', () => {
    expect(remoteStateDotClass({ connected: true, state: 'idle' })).toBe('dot-green');
    expect(remoteStateDotClass({ connected: true, state: 'working' })).toBe('dot-accent');
    expect(remoteStateDotClass({ connected: true, state: 'waiting_permission' })).toBe('dot-yellow');
    expect(remoteStateDotClass({ connected: true, state: 'waiting_answer' })).toBe('dot-yellow');
    expect(remoteStateDotClass({ connected: false, state: 'idle' })).toBe('dot-dim');
  });
});
