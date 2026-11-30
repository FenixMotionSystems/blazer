import { createEmptyCanvas, type CanvasState, type ChatMessage } from './types';

/** What leaving the open conversation without opening another clears: the
 *  conversation, its messages, and its canvas. The canvas is part of it — left
 *  behind, its panel stayed open over the «Nueva conversación» screen. */
export function closeActiveChat(state: {
  activeChatId: string | null;
  messages: ChatMessage[];
  canvas: CanvasState;
}): void {
  state.activeChatId = null;
  state.messages = [];
  state.canvas = createEmptyCanvas();
}
