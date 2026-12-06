import { describe, expect, test as it } from 'bun:test';
import { mcpStatusToast } from './toastMessages';

const copy = {
  mcpLost: 'lost',
  mcpRecovered: 'back',
  mcpDown: 'down',
  mcpSignIn: 'sign in from the web',
  mcpSignedIn: 'signed in',
};

describe('mcpStatusToast', () => {
  it('warns when a server goes down and recovery is under way', () => {
    const toast = mcpStatusToast({ server: 'kicad', state: 'lost', detail: 'it ended\nmore' }, copy);
    expect(toast).toEqual({ kind: 'warning', title: 'MCP · kicad', body: 'lost\nit ended', sticky: false });
  });

  it('says so briefly when it comes back', () => {
    const toast = mcpStatusToast({ server: 'kicad', state: 'recovered', detail: '' }, copy);
    expect(toast).toEqual({ kind: 'success', title: 'MCP · kicad', body: 'back', sticky: false });
  });

  it('keeps a server that gave up on screen until dismissed', () => {
    const toast = mcpStatusToast({ server: 'kicad', state: 'down', detail: 'no key' }, copy);
    expect(toast).toEqual({ kind: 'error', title: 'MCP · kicad', body: 'down\nno key', sticky: true });
  });

  // A connector of the server's that answered 401: the login is finished by a
  // browser on this server's own callback, so the web is where it has to be
  // said — and it stays on screen, because the person is what is missing.
  it('keeps a connector that wants a sign-in on screen until dismissed', () => {
    const toast = mcpStatusToast({ server: 'cloudflare', state: 'signin', detail: '' }, copy);
    expect(toast).toEqual({
      kind: 'warning',
      title: 'MCP · cloudflare',
      body: 'sign in from the web',
      sticky: true,
    });
  });

  it('says so briefly once the login came back', () => {
    const toast = mcpStatusToast({ server: 'cloudflare', state: 'authenticated', detail: '' }, copy);
    expect(toast).toEqual({
      kind: 'success',
      title: 'MCP · cloudflare',
      body: 'signed in',
      sticky: false,
    });
  });

  it('ignores a state it does not know', () => {
    expect(mcpStatusToast({ server: 'kicad', state: 'weird', detail: '' }, copy)).toBeNull();
  });
});
