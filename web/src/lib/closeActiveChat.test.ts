import { describe, expect, it } from 'bun:test';
import { closeActiveChat } from './closeActiveChat';
import { createEmptyCanvas, type CanvasState, type ChatMessage } from './types';

function openChat(): { activeChatId: string | null; messages: ChatMessage[]; canvas: CanvasState } {
  const canvas = createEmptyCanvas();
  canvas.active = true;
  return {
    activeChatId: 'c1',
    messages: [{ role: 'assistant', content: 'here is your demo' } as ChatMessage],
    canvas,
  };
}

describe('closeActiveChat', () => {
  // Deleting the open conversation (removeChatSession) or losing it from the
  // session list (replaceChatSessions) left the canvas panel open over the
  // «Nueva conversación» screen: messages were cleared, the canvas was not.
  it('closes the canvas along with the conversation', () => {
    const state = openChat();
    closeActiveChat(state);
    expect(state.activeChatId).toBeNull();
    expect(state.messages).toEqual([]);
    expect(state.canvas).toEqual(createEmptyCanvas());
  });
});
