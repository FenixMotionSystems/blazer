import { describe, test, expect } from 'bun:test';
import { matchArtifactLink } from './artifactLinks';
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
