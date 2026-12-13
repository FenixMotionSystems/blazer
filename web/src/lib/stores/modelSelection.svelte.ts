import { conn, isServerMode, persistConfig, probeServer, updateModelReasoningEffort } from '$lib/stores/connection.svelte';
import { noteModelUsed } from '$lib/stores/modelFavorites.svelte';
import { modelRefFor } from '$lib/modelSelection';
import { pickSessionModelToApply, type SessionModelRef } from '$lib/sessionModel';
import { DEFAULT_CHAT_MODE } from '$lib/chat/chatModes';
import { agentProfileChatMode } from '$lib/chat/chatModes';
import { modeFromPrefs, pairFromPrefs } from '$lib/sessionPrefs';
import { agentModelToApply } from '$lib/agentModel';
import { isProviderEnabled, selectableProviders } from '$lib/providerEnabled';
import { app, setAgentChatMode, setChatMode } from '$lib/stores/app.svelte';
import { fetchSessionPrefs, saveSessionPrefs } from '$lib/stores/sessionPrefs.svelte';
import {
  clearSelectedPair,
  rememberSessionPairFor,
  rememberedSessionModel,
  selectPairForTurn,
  selectedPair,
} from '$lib/stores/sessionModel.svelte';

/** Estado compartido: el chip del cuadro abre desde fuera el modal de ModelSelector.
 *
 * `focus` dice por qué se abre: el chip del modelo quiere la lista, `/provider`
 * la columna de proveedores y `/effort` el menú de esfuerzo (decidido el 02-12: una
 * orden que configura abre el control que configura, no contesta en el chat). */
export const modelUi = $state<{ modalOpen: boolean; focus: 'model' | 'provider' | 'effort' }>({
  modalOpen: false,
  focus: 'model',
});

export function openModelModal(focus: 'model' | 'provider' | 'effort' = 'model'): void {
  modelUi.focus = focus;
  modelUi.modalOpen = true;
}

/**
 * Makes provider+model the pair of the chat being looked at (server mode) or of
 * this tab's connection (direct mode), and returns the provider used. Throws if
 * there is no provider to apply it to. Does not touch recents or the per-session
 * memory: the callers decide that.
 */
async function applyModelOnly(model: string, providerId?: string | null): Promise<string | null> {
  const server = isServerMode(conn.config);
  let usedProvider: string | null | undefined = null;

  if (server) {
    if (!providerId && !conn.backend?.activeProviderId) await probeServer();
    usedProvider = providerId || conn.backend?.activeProviderId;
    if (!usedProvider) throw new Error('No active backend provider');
    // The picker chooses the pair of THIS chat, and the pair travels in every
    // message. The server's default (`routes.json`) belongs to Settings: moving
    // it here is what made one chat's model everyone's (design 2026-11-14,
    // step 7).
    selectPairForTurn({ providerId: usedProvider, model }, app.activeChatId);
  } else {
    conn.config.model = model;
    persistConfig();
    await probeServer();
  }
  return usedProvider ?? null;
}

/**
 * Aplica proveedor+modelo, lo apunta como usado y, con una sesión abierta, lo
 * recuerda para esa sesión. Lanza si falla.
 */
export async function applyModelSelection(model: string, providerId?: string | null): Promise<void> {
  const trimmed = model.trim();
  if (!trimmed) return;
  const server = isServerMode(conn.config);
  const usedProvider = await applyModelOnly(trimmed, providerId);
  // The pair just applied, not the one read back: the session may have had
  // another model remembered, and reading it back would put the old one over
  // the pick the person just made.
  rememberSessionPairFor(
    app.activeChatId,
    usedProvider ? { providerId: usedProvider, model: trimmed } : { model: trimmed },
  );

  const ref = modelRefFor(server, usedProvider, trimmed);
  if (ref) noteModelUsed(ref);
  // …and the conversation itself keeps it, on the server, so the same chat on
  // another device shows this model (lote 192).
  if (app.activeChatId) {
    await saveSessionPrefs(app.activeChatId, { providerId: usedProvider ?? undefined, model: trimmed });
  }
}

/**
 * Al abrir una sesión, pone el modelo con el que se habló en ella, si difiere del
 * seleccionado. Sin recuerdo propio, el agente de esa conversación trae el suyo:
 * abrir un chat con un agente pone la píldora en su modelo, y en cuanto la
 * cambias ese cambio es el que manda para esa conversación (respuesta 1 del §5).
 *
 * Es una elección de la pestaña, no del servidor: abrir un chat no escribe
 * `routes.json` (diseño 2026-11-14, paso 7). Sin nada que restaurar, la sesión
 * se queda con el defecto que publica el servidor.
 */
export async function restoreSessionModel(
  sessionId: string,
  fromServer?: SessionModelRef | null,
): Promise<void> {
  const server = isServerMode(conn.config);
  const current = selectedPair(sessionId) ?? {};
  // A provider that is switched off is not somewhere the pill can go back to
  // (lote 163): the shared rule decides which ids count as available.
  const availableProviderIds =
    server && conn.backend
      ? selectableProviders(conn.backend.providers).map((provider) => provider.id)
      : null;
  // What the server kept with the conversation wins over what this browser
  // remembers (lote 192): the memory is a cache of the last run, not the truth.
  const remembered = fromServer ?? rememberedSessionModel(sessionId);
  const target = pickSessionModelToApply(remembered, current, server, availableProviderIds);
  if (target) {
    selectPairForTurn(target, sessionId);
    return;
  }
  // A pair the server named and that is already in force is the whole answer:
  // this tab invents nothing over it.
  if (fromServer) return;
  const fallback = agentModelFor(sessionId, current);
  if (!fallback) {
    // The chat has no model of its own: the pill goes back to the server's
    // default instead of keeping whatever the last chat had.
    clearSelectedPair();
    return;
  }
  selectPairForTurn(fallback, sessionId);
}

/**
 * Abrir una conversación: se le pone el modelo y el modo con los que se dejó.
 *
 * Los dos los guarda el servidor con la conversación (lote 192), así que el
 * mismo chat abierto en otro aparato sale igual. El navegador solo aporta lo
 * que tenía apuntado, y solo cuando el servidor no dice nada: un servidor que
 * no conoce el chat —o que no contesta— no puede dejar la pestaña en blanco.
 *
 * Una conversación sin modo guardado —de antes de que se guardara— se abre en
 * el de fábrica y no en el que tuviera la pestaña (decidido 11-12).
 */
export async function restoreSessionPrefs(sessionId: string): Promise<void> {
  const prefs = await fetchSessionPrefs(sessionId);
  await restoreSessionModel(sessionId, prefs ? pairFromPrefs(prefs) : undefined);
  const mode = prefs ? (modeFromPrefs(prefs) ?? DEFAULT_CHAT_MODE) : null;
  if (mode) setChatMode(mode);
  // Decided 13-12-2026: the chat's agent, when its file names a mode, is what
  // the turn runs with and what the chip paints. The person's own mode stays
  // underneath — saved with the conversation — waiting for a chat with no
  // agent, or for an agent file that names no mode.
  setAgentChatMode(agentModeFor(sessionId));
}

/**
 * El modo que manda en esta conversación cuando su agente lo trae.
 *
 * El agente de la conversación sale del propio chat (`agentSlug`, que pone el
 * servidor) y, si aún no hay conversación, del que la persona acaba de elegir
 * en la barra. El proyecto es el activo o el del chat. `null` cuando no hay
 * agente, cuando su fichero no nombra modo, o cuando el listado todavía no ha
 * llegado: entonces manda el chip, como siempre.
 */
function agentModeFor(sessionId: string | null | undefined): string | null {
  const session = sessionId
    ? app.chatSessions.find((entry) => entry.id === sessionId)
    : undefined;
  const agentSlug = session ? session.agentSlug : app.pendingAgentSlug;
  // The chat's own project first: an agent slug is only meaningful inside it,
  // and the tab's active project may be another one by the time this runs.
  const projectSlug = session?.projectSlug ?? app.activeProjectSlug ?? null;
  const project = app.projects.find((entry) => entry.slug === projectSlug);
  return agentProfileChatMode(project?.agents, agentSlug);
}

/**
 * The agent's recommendation, unless it belongs to a provider that is switched
 * off (lote 163): the server no longer routes there, so moving the pill to that
 * pair would only ask for something it refuses.
 */
function agentTarget(options: {
  agentSlug: string | null | undefined;
  project: { agents?: { slug: string; recommendedModel?: string | null }[] } | null | undefined;
  hasOwnModel: boolean;
  current: { providerId?: string | null; model?: string | null };
}): { model: string; providerId?: string } | null {
  const providers = conn.backend?.providers ?? [];
  const target = agentModelToApply({ ...options, providers });
  if (!target?.providerId) return target;
  const owner = providers.find((provider) => provider.id === target.providerId);
  return owner && !isProviderEnabled(owner) ? null : target;
}

/**
 * El modelo que trae el agente de esta conversación, si la persona no ha elegido
 * otro en ella. Devuelve null en un chat sin agente, con un agente que no
 * recomienda modelo, o cuando la píldora ya está donde tiene que estar.
 */
function agentModelFor(
  sessionId: string | null | undefined,
  current: { providerId?: string | null; model?: string | null },
): { model: string; providerId?: string } | null {
  if (sessionId && rememberedSessionModel(sessionId)) return null;
  const agentSlug =
    (sessionId ? app.chatSessions.find((session) => session.id === sessionId)?.agentSlug : null) ??
    app.pendingAgentSlug;
  const project = app.projects.find(
    (entry) =>
      entry.slug ===
      (app.activeProjectSlug ??
        (sessionId ? app.chatSessions.find((session) => session.id === sessionId)?.projectSlug : null)),
  );
  return agentTarget({
    agentSlug,
    project,
    hasOwnModel: Boolean(sessionId && rememberedSessionModel(sessionId)),
    current,
  });
}

/**
 * Abrir un chat nuevo con un agente pone la píldora en su modelo, antes de que
 * exista sesión: es el mismo camino que al abrir una vieja (DA3, tarea 3).
 */
export async function applyAgentModelForNewChat(agentSlug: string | null | undefined): Promise<void> {
  const current = selectedPair(null) ?? {};
  const project = app.projects.find((entry) => entry.slug === app.activeProjectSlug);
  const target = agentTarget({
    agentSlug,
    project,
    hasOwnModel: false,
    current,
  });
  if (!target) return;
  selectPairForTurn(target, null);
}

/**
 * `/provider X`: serves this chat from another provider. The model stays when
 * that provider serves it; otherwise the provider's own model takes over. The
 * server's default pair is not touched (design 2026-11-14, step 7).
 */
export async function applyProviderSelection(providerId: string): Promise<void> {
  if (!isServerMode(conn.config)) throw new Error('Direct mode has no server provider to switch');
  const provider = conn.backend?.providers.find((entry) => entry.id === providerId);
  if (!provider) throw new Error(`provider '${providerId}' is not configured`);
  const current = selectedPair(app.activeChatId)?.model?.trim() ?? '';
  const model =
    (current && provider.models?.includes(current) ? current : '') ||
    provider.activeModel?.trim() ||
    provider.models?.[0]?.trim() ||
    '';
  if (!model) throw new Error(`provider '${providerId}' has no model to chat with`);
  await applyModelSelection(model, providerId);
}

/** Guarda el esfuerzo de razonamiento de un modelo ('' = auto). */
export async function applyEffortSelection(providerId: string, model: string, value: string): Promise<void> {
  await updateModelReasoningEffort(providerId, model, value || undefined);
}
