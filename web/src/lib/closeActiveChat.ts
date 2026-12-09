import { createEmptyCanvas, type CanvasState, type ChatMessage } from './types';

/** What leaving the open conversation without opening another clears: the
 *  conversation, its messages, its canvas and its turn. The canvas is part of
 *  it — left behind, its panel stayed open over the «Nueva conversación»
 *  screen. So is the turn: a pane with no conversation cannot be generating,
 *  and the flag that said otherwise is what took «Incógnito» away from the
 *  empty screen after deleting the chat that was answering (08-12). */
export function closeActiveChat(state: {
  activeChatId: string | null;
  messages: ChatMessage[];
  canvas: CanvasState;
  isGenerating: boolean;
}): void {
  state.activeChatId = null;
  state.messages = [];
  state.canvas = createEmptyCanvas();
  state.isGenerating = false;
}
