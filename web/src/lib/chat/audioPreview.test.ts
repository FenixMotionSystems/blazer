import { describe, expect, test } from 'bun:test';
import {
  audioMetaLines,
  formatDuration,
  humanSize,
  transcriptText,
  type AudioLabels,
} from './audioPreview';

const ES: AudioLabels = {
  size: 'Tamaño',
  type: 'Tipo',
  duration: 'Duración',
  sampleRate: 'Frecuencia',
  channels: 'Canales',
};

/** Every row as `label: value`, which is what the modal paints. */
function painted(lines: { label: string; value: string }[]): string {
  return lines.map((line) => `${line.label}: ${line.value}`).join(' | ');
}

describe('the audio preview says what the attachment is, and nothing more', () => {
  /**
   * 08-12: the modal showed «Recorded · 12 seconds · 22kHz mono ·
   * Transcribed» over a made-up waveform and a transcript about Redis — for
   * any audio, whatever it was. Duration, sample rate and channels were
   * invented; nothing had transcribed a thing.
   */
  test('an attachment with only a size and a type shows only those', () => {
    const lines = audioMetaLines(
      { sizeBytes: 3_800_000, mimeType: 'audio/wav' },
      ES,
    );
    const shown = painted(lines);
    expect(shown).toContain('Tamaño: 3.6 MB');
    expect(shown).toContain('Tipo: audio/wav');
    // Nothing that is not known is guessed at.
    expect(shown).not.toContain('Duración');
    expect(shown).not.toContain('Frecuencia');
    expect(shown).not.toContain('Canales');
    expect(shown).not.toContain('22');
    expect(shown).not.toContain('Transcribed');
  });

  test('the duration appears once the player has read the metadata', () => {
    const before = audioMetaLines(
      { sizeBytes: 3_800_000, mimeType: 'audio/wav' },
      ES,
    );
    expect(painted(before)).not.toContain('Duración');

    const after = audioMetaLines(
      { sizeBytes: 3_800_000, mimeType: 'audio/wav', durationSeconds: 12.4 },
      ES,
    );
    expect(painted(after)).toContain('Duración: 0:12');
  });

  test('sample rate and channels are shown only when the file gave them', () => {
    const unknown = audioMetaLines({ mimeType: 'audio/wav' }, ES);
    expect(painted(unknown)).not.toContain('Frecuencia');
    expect(painted(unknown)).not.toContain('Canales');

    const known = audioMetaLines(
      { mimeType: 'audio/wav', sampleRate: 44100, channels: 1 },
      ES,
    );
    expect(painted(known)).toContain('Frecuencia: 44.1 kHz');
    expect(painted(known)).toContain('Canales: mono');
    expect(painted(audioMetaLines({ channels: 2 }, ES))).toContain(
      'Canales: stereo',
    );
  });

  test('an attachment with nothing known paints no rows at all', () => {
    expect(audioMetaLines({}, ES)).toEqual([]);
  });

  test('the size is rounded the way a person reads it', () => {
    expect(humanSize(512)).toBe('512 B');
    expect(humanSize(2048)).toBe('2 KB');
    expect(humanSize(3_800_000)).toBe('3.6 MB');
  });

  test('a length reads like a player shows it', () => {
    expect(formatDuration(12.4)).toBe('0:12');
    expect(formatDuration(63)).toBe('1:03');
    expect(formatDuration(3725)).toBe('1:02:05');
    // Unknown is unknown: no "0:00" standing in for a measurement.
    expect(formatDuration(undefined)).toBeUndefined();
    expect(formatDuration(Number.NaN)).toBeUndefined();
    expect(formatDuration(Number.POSITIVE_INFINITY)).toBeUndefined();
  });
});

describe('the transcript section exists only when there is a transcript', () => {
  /**
   * The server says it plainly (`files.rs`: «Audio uploaded. Native
   * transcription is not enabled yet in the backend»), so an audio attachment
   * arrives with no transcript — and the section must not be painted at all.
   */
  test('no transcript, no section', () => {
    expect(transcriptText(undefined)).toBeUndefined();
    expect(transcriptText('')).toBeUndefined();
    expect(transcriptText('   \n ')).toBeUndefined();
  });

  test('a real transcript comes back trimmed, as it was written', () => {
    expect(transcriptText('  hola, dos minutos  ')).toBe('hola, dos minutos');
  });
});
