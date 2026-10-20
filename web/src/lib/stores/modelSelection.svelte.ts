import { conn, isServerMode, persistConfig, probeServer, selectBackend, updateModelReasoningEffort } from '$lib/stores/connection.svelte';
import { noteModelUsed } from '$lib/stores/modelFavorites.svelte';
import { modelRefFor } from '$lib/modelSelection';
import { pickSessionModelToApply } from '$lib/sessionModel';
import { app } from '$lib/stores/app.svelte';
import { rememberSessionModelFor, rememberedSessionModel } from '$lib/stores/sessionModel.svelte';

/** Estado compartido: el chip del cuadro abre desde fuera el modal de ModelSelector. */
export const modelUi = $state({ modalOpen: false });

export function openModelModal(): void {
  modelUi.modalOpen = true;
}

/**
 * Aplica proveedor+modelo (server: selectBackend; directo: guarda config y sondea).
 * Devuelve el proveedor usado (null en directo). Lanza si falla. No toca recientes
 * ni la memoria por sesión: eso lo deciden quien elige y quien restaura.
 */
async function applyModelOnly(model: string, providerId?: string | null): Promise<string | null> {
  const server = isServerMode(conn.config);
  let usedProvider: string | null | undefined = null;

  if (server) {
    if (!providerId && !conn.backend?.activeProviderId) await probeServer();
    usedProvider = providerId || conn.backend?.activeProviderId;
    if (!usedProvider) throw new Error('No active backend provider');
    await selectBackend(usedProvider, model);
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
  rememberSessionModelFor(app.activeChatId);

  const ref = modelRefFor(server, usedProvider, trimmed);
  if (ref) noteModelUsed(ref);
}

/**
 * Al abrir una sesión, pone el modelo con el que se habló en ella, si difiere del
 * seleccionado. Sin recuerdo, o si el proveedor ya no existe, deja la selección
 * como estaba. Nunca lanza: un fallo aquí no debe romper la apertura del chat.
 */
export async function restoreSessionModel(sessionId: string): Promise<void> {
  const server = isServerMode(conn.config);
  const current = server
    ? { providerId: conn.backend?.activeProviderId, model: conn.backend?.activeModel }
    : { model: conn.config.model };
  const availableProviderIds = server && conn.backend ? conn.backend.providers.map((provider) => provider.id) : null;
  const target = pickSessionModelToApply(rememberedSessionModel(sessionId), current, server, availableProviderIds);
  if (!target) return;
  try {
    await applyModelOnly(target.model, target.providerId);
  } catch (error) {
    console.warn('No se pudo restaurar el modelo de la sesión', sessionId, error);
  }
}

/** Guarda el esfuerzo de razonamiento de un modelo ('' = auto). */
export async function applyEffortSelection(providerId: string, model: string, value: string): Promise<void> {
  await updateModelReasoningEffort(providerId, model, value || undefined);
}
