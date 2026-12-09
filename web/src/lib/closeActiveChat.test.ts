import { describe, expect, it } from 'bun:test';
import { closeActiveChat } from './closeActiveChat';
import { createEmptyCanvas, type CanvasState, type ChatMessage } from './types';

function openChat(): {
  activeChatId: string | null;
  messages: ChatMessage[];
  canvas: CanvasState;
  isGenerating: boolean;
} {
  const canvas = createEmptyCanvas();
  canvas.active = true;
  return {
    activeChatId: 'c1',
    messages: [{ role: 'assistant', content: 'here is your demo' } as ChatMessage],
    canvas,
    isGenerating: true,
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

  // The turn is part of the conversation. Left on, «Nueva conversación» read as
  // a running turn: the stop button stayed and «Incógnito» disappeared (08-12).
  it('a pane with no conversation is not generating', () => {
    const state = openChat();
    closeActiveChat(state);
    expect(state.isGenerating).toBe(false);
  });
});
