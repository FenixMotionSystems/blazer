import type { ChatMessage } from '../types';

/** A reloaded history shown the way the live stream left it: the cards the
 *  assistant produced during a turn (artifacts, generated files) sit on the
 *  turn's final answer, not on the tool-call message that made them. A turn
 *  runs from one user message to the next; a cut turn, whose last assistant
 *  message is the one holding the card, keeps it there. What the user attached
 *  is never moved. */
export function placeTurnArtifactsAtEnd(messages: ChatMessage[]): ChatMessage[] {
  const placed = messages.map((message) => ({ ...message }));
  let turnStart = 0;
  for (let i = 0; i <= placed.length; i++) {
    if (i === placed.length || placed[i].role === 'user') {
      gatherTurn(placed, turnStart, i);
      turnStart = i + 1;
    }
  }
  return placed;
}

function gatherTurn(messages: ChatMessage[], start: number, end: number): void {
  let last = -1;
  for (let i = end - 1; i >= start; i--) {
    if (messages[i].role === 'assistant' && messages[i].kind !== 'compaction') {
      last = i;
      break;
    }
  }
  if (last < 0) return;
  const final = messages[last];
  const onFinal = new Set((final.attachments ?? []).map((a) => a.id));
  const moved = [...(final.attachments ?? [])];
  for (let i = start; i < last; i++) {
    const message = messages[i];
    if (message.role !== 'assistant' || !message.attachments?.length) continue;
    for (const attachment of message.attachments) {
      if (!onFinal.has(attachment.id)) {
        onFinal.add(attachment.id);
        moved.push(attachment);
      }
    }
    message.attachments = [];
  }
  final.attachments = moved;
}

/** A reload of the conversation already on screen keeps the ids the screen
 *  has. The list is keyed by id, and the server's ids are not the ones the
 *  live stream made up, so a plain swap destroyed and repainted every message
 *  (the flicker when the title arrives). Only when the two lists line up one
 *  to one — same length, same roles — are the ids carried over; anything else
 *  (messages added from another device) takes the server's snapshot as is. */
export function keepLocalIds(local: ChatMessage[], reloaded: ChatMessage[]): ChatMessage[] {
  const sameShape =
    local.length === reloaded.length &&
    local.every((message, i) => message.role === reloaded[i].role);
  if (!sameShape) return reloaded;
  return reloaded.map((message, i) => ({ ...message, id: local[i].id }));
}
