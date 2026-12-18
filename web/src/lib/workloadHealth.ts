/**
 * Reading the server's per-workload health for the Capacidades panel.
 *
 * `/api/diagnostics` exists because a broken specialised route used to degrade
 * in silence: the handles were fetched with `.ok()`, so a route that was down,
 * misconfigured or unauthenticated came back indistinguishable from one nobody
 * had set up. That is how BLAZER_RUNNER_TOKEN sat empty on the deployment for a
 * month without anyone noticing — nothing looked, and nothing said anything.
 *
 * So the one rule this module exists to keep: **"not configured" and "configured
 * but broken" must never render the same.** Everything else here is decoration.
 *
 * Server side: crates/blazer-server/src/backend_handlers.rs (diagnostics_handler).
 */

export type WorkloadStatus = 'ok' | 'failing' | 'notConfigured';

export interface WorkloadHealth {
  status: WorkloadStatus;
  providerId?: string;
  model?: string;
  error?: string;
}

export interface WorkloadRow {
  key: string;
  label: string;
  status: WorkloadStatus;
  /** What to show under the name: the provider, or why it is failing. */
  detail: string;
  /** True when this needs someone to act. Drives the visual weight. */
  needsAttention: boolean;
}

const LABELS: Record<string, string> = {
  title: 'Títulos',
  ocr: 'OCR',
  vision: 'Visión',
  embeddings: 'Embeddings',
};

/** Unknown shapes are reported as unknown, never optimistically as healthy. */
function readStatus(value: unknown): WorkloadStatus {
  return value === 'ok' || value === 'failing' || value === 'notConfigured'
    ? value
    : 'failing';
}

export function buildWorkloadRows(payload: unknown): WorkloadRow[] {
  const workloads =
    typeof payload === 'object' && payload !== null
      ? ((payload as Record<string, unknown>).workloads as Record<string, WorkloadHealth>)
      : undefined;
  if (!workloads || typeof workloads !== 'object') return [];

  return Object.entries(workloads).map(([key, raw]) => {
    // A workload that is not even an object is reported as unreadable: not
    // optimistically healthy, and not as "configured but silent" either.
    if (!raw || typeof raw !== 'object') {
      return {
        key,
        label: LABELS[key] ?? key,
        status: 'failing' as WorkloadStatus,
        detail: 'Dato ilegible',
        needsAttention: true,
      };
    }
    const health = raw as WorkloadHealth;
    const status = readStatus(health.status);
    return {
      key,
      label: LABELS[key] ?? key,
      status,
      detail: describeWorkload(status, health),
      // A route nobody configured is a choice; a configured one that cannot
      // serve is a fault. Only the second asks for attention.
      needsAttention: status === 'failing',
    };
  });
}

function describeWorkload(status: WorkloadStatus, health: WorkloadHealth): string {
  if (status === 'notConfigured') return 'Sin ruta dedicada';
  if (status === 'failing') {
    // The error is the whole value of the screen: without it you know something
    // is wrong but not what, which is barely better than silence. Read it
    // defensively — a number here must not take the list down with it.
    const error = typeof health.error === 'string' ? health.error.trim() : '';
    return error || 'Configurada, pero no responde';
  }
  const parts = [health.providerId, health.model].filter(
    (part): part is string => typeof part === 'string' && part.length > 0,
  );
  return parts.length ? parts.join(' · ') : 'Responde';
}

/** One line for the section header, so a problem is visible without reading rows. */
export function summariseWorkloads(rows: WorkloadRow[]): string {
  const failing = rows.filter((r) => r.status === 'failing').length;
  if (failing > 0) {
    return failing === 1
      ? '1 ruta configurada no responde'
      : `${failing} rutas configuradas no responden`;
  }
  const configured = rows.filter((r) => r.status === 'ok').length;
  return configured === rows.length && rows.length > 0
    ? 'Todas las rutas responden'
    : `${configured} de ${rows.length} con ruta dedicada`;
}
