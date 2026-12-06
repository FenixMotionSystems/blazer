import type { Attachment } from './types';

// Local models are trained to present a produced file as a "download here"
// markdown link. They build that link from the artifact's internal path
// (`artifacts/<id>-<name>.md`), which is NOT a real HTTP route — clicking it
// 404s. And the real download route (`/api/artifacts/download/...`) needs the
// auth token appended, which the model can't (and shouldn't) know. So instead
// of trusting the model's URL, we detect that a link points at a published
// artifact and hand the click to the SAME authenticated download the chip
// uses. Reported live 2026-07-13.

/** Does `href` (a link the model wrote in chat prose) point at one of these
 *  attachments' published artifacts? The stored filename embeds the artifact
 *  id verbatim (`<id>-<name>`), and the API download path also carries the id,
 *  so we match on the id appearing anywhere in the href. Returns the matched
 *  artifact, or null for a normal link we should leave alone. */
export function matchArtifactLink(
  href: string | null | undefined,
  attachments: Attachment[] | undefined,
): Attachment | null {
  if (!href || !href.includes('/artifacts/')) return null;
  for (const att of attachments ?? []) {
    const isArtifact = !!att.relativePath && att.relativePath.includes('/artifacts/');
    if (isArtifact && att.id && href.includes(att.id)) return att;
  }
  return null;
}

/// The record's `originalName` is the STORED name: the server writes
/// `<artifact id>-<label>` (blazer-server files.rs, build_artifact_filename), so a
/// card that shows it shows the UUID first. The name is the label the agent chose,
/// the same rule the session reload applies (SessionEntry::Artifact). Without a
/// label, drop the id prefix from the stored name.
const ARTIFACT_STORED_PREFIX = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}-/i;
export function artifactDisplayName(originalName: string, label?: string): string {
  return label?.trim() || originalName.replace(ARTIFACT_STORED_PREFIX, '') || originalName;
}

/// The filename the browser must save a download under.
///
/// The server already decided it — `artifact_download_name` in
/// `blazer-common/src/file_names.rs`: the human label with exactly one
/// extension at the end, and the same name in `Content-Disposition`. The web
/// must NOT rebuild that rule here: a second one is how a notebook was saved as
/// `…simulación).ipynb__Opci_n_B__validado_en_simulaci_n_` (06-12). It only
/// trims, and keeps the browser from falling back to a name of its own when the
/// wire name is empty.
export function downloadFileName(name: string | null | undefined, fallback = 'artefacto'): string {
  return (name ?? '').trim() || fallback;
}
