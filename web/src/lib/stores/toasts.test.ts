import { describe, expect, test as it } from 'bun:test';
import { mcpStatusToast } from './toastMessages';

const copy = { mcpLost: 'lost', mcpRecovered: 'back', mcpDown: 'down' };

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

  it('ignores a state it does not know', () => {
    expect(mcpStatusToast({ server: 'kicad', state: 'weird', detail: '' }, copy)).toBeNull();
  });
});
