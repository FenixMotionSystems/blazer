import { conn, isServerMode, persistConfig, probeServer, selectBackend, updateModelReasoningEffort } from '$lib/stores/connection.svelte';
import { noteModelUsed } from '$lib/stores/modelFavorites.svelte';
import { modelRefFor } from '$lib/modelSelection';

/** Estado compartido: el chip del cuadro abre desde fuera el modal de ModelSelector. */
export const modelUi = $state({ modalOpen: false });

export function openModelModal(): void {
  modelUi.modalOpen = true;
}

/**
 * Aplica proveedor+modelo (server: selectBackend; directo: guarda config y sondea)
 * y lo apunta como usado. Lanza si falla.
 */
export async function applyModelSelection(model: string, providerId?: string | null): Promise<void> {
  const trimmed = model.trim();
  if (!trimmed) return;
  const server = isServerMode(conn.config);
  let usedProvider: string | null | undefined = null;

  if (server) {
    if (!providerId && !conn.backend?.activeProviderId) await probeServer();
    usedProvider = providerId || conn.backend?.activeProviderId;
    if (!usedProvider) throw new Error('No active backend provider');
    await selectBackend(usedProvider, trimmed);
  } else {
    conn.config.model = trimmed;
    persistConfig();
    await probeServer();
  }

  const ref = modelRefFor(server, usedProvider, trimmed);
  if (ref) noteModelUsed(ref);
}

/** Guarda el esfuerzo de razonamiento de un modelo ('' = auto). */
export async function applyEffortSelection(providerId: string, model: string, value: string): Promise<void> {
  await updateModelReasoningEffort(providerId, model, value || undefined);
}
