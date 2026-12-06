import { describe, test, expect } from 'bun:test';
import { artifactDisplayName, downloadFileName, matchArtifactLink } from './artifactLinks';
import type { Attachment } from './types';

const artifact = (id: string, name: string): Attachment => ({
  id,
  name,
  type: 'doc',
  // Real shape from the server: workspaces/<ws>/artifacts/<id>-<name>.
  relativePath: `workspaces/ws-1/artifacts/${id}-${name}`,
});

const ID = 'c8459fc4-1eaa-4a9c-8481-1afa6f5e4f3e';

describe('matchArtifactLink', () => {
  // The exact live case: the model links the internal storage path.
  test('matches the model-written internal /artifacts/<id>-<name> link', () => {
    const atts = [artifact(ID, 'PowerToys_6_Modules_Detail.md')];
    const href = `http://server:8181/artifacts/${ID}-PowerToys_6_Modules_Detail.md`;
    expect(matchArtifactLink(href, atts)?.id).toBe(ID);
  });

  test('matches the real API download path too (same id embedded)', () => {
    const atts = [artifact(ID, 'x.md')];
    const href = `/api/artifacts/download/some-session/${ID}`;
    expect(matchArtifactLink(href, atts)?.id).toBe(ID);
  });

  test('returns null for a normal external link', () => {
    const atts = [artifact(ID, 'x.md')];
    expect(matchArtifactLink('https://github.com/foo/bar', atts)).toBeNull();
  });

  test('returns null when the href mentions /artifacts/ but no known id', () => {
    const atts = [artifact(ID, 'x.md')];
    expect(matchArtifactLink('http://host/artifacts/unknown-file.md', atts)).toBeNull();
  });

  test('ignores non-artifact attachments (plain uploads)', () => {
    const upload: Attachment = {
      id: ID,
      name: 'photo.png',
      type: 'img',
      relativePath: 'attachments/photo.png',
    };
    const href = `http://host/artifacts/${ID}-x.md`;
    expect(matchArtifactLink(href, [upload])).toBeNull();
  });

  test('handles missing href / attachments gracefully', () => {
    expect(matchArtifactLink(undefined, [artifact(ID, 'x.md')])).toBeNull();
    expect(matchArtifactLink('http://host/artifacts/x', undefined)).toBeNull();
  });
});

describe('artifactDisplayName', () => {
  // Real stored name: the server writes `<artifact id>-<label>` as originalName.
  const id = '346ce689-2543-4b1a-9c3d-0f1e2d3c4b5a';

  test('shows the label the agent chose, as the session reload does', () => {
    expect(artifactDisplayName(`${id}-revision-fenix-display-sdk.md`, 'revision-fenix-display-sdk.md'))
      .toBe('revision-fenix-display-sdk.md');
  });

  test('without a label, drops the id prefix from the stored name', () => {
    expect(artifactDisplayName(`${id}-informe.pdf`)).toBe('informe.pdf');
  });

  test('keeps a name that has no id prefix (runner path)', () => {
    expect(artifactDisplayName('informe.pdf', '  ')).toBe('informe.pdf');
  });
});

describe('downloadFileName', () => {
  // The exact name the server sends on the wire for the notebook of the 06-12
  // report: the label with one extension at the end. The web must hand it to
  // `a.download` untouched — a second naming rule here is how the browser ended
  // up saving `…simulación).ipynb__Opci_n_B__validado_en_simulaci_n_`.
  const notebook =
    'M11_EC_ejercicio_LLM_alumno (Opción B, validado en simulación).ipynb';

  test('keeps the clean name the server chose', () => {
    expect(downloadFileName(notebook)).toBe(notebook);
  });

  test('trims what the wire carried around it', () => {
    expect(downloadFileName('  informe.pdf  ')).toBe('informe.pdf');
  });

  test('never hands the browser an empty name', () => {
    expect(downloadFileName('')).toBe('artefacto');
    expect(downloadFileName(undefined)).toBe('artefacto');
    expect(downloadFileName(null, 'download')).toBe('download');
  });
});
