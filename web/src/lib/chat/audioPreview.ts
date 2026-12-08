/**
 * What the audio preview may say about one attachment.
 *
 * Until 08-12 the modal painted a prototype: «Recorded · 12 seconds · 22kHz
 * mono · Transcribed», a made-up waveform and a transcript about Redis — the
 * same for every file, whatever it was, and no file had been transcribed. None
 * of that was a fact about the attachment; all of it looked like one.
 *
 * The rule here: a row is written only for something that is actually known.
 * Size and type come with the attachment; duration is measured by the player
 * once it has read the metadata; sample rate and channels are written only when
 * the file carried them. A transcription appears only when there is a real one
 * — the server does not transcribe attachments yet, so today that is never.
 */

export interface AudioFacts {
  /** Weight of the file, when the attachment carries it. */
  sizeBytes?: number;
  /** `audio/wav`, as it arrived. */
  mimeType?: string;
  /** The player's `duration`, once `loadedmetadata` has fired. */
  durationSeconds?: number;
  /** Hertz, when the file says so. */
  sampleRate?: number;
  /** 1 = mono, 2 = stereo. */
  channels?: number;
  /** A real transcript of this file, when one exists. */
  transcript?: string;
}

/** The words around the values, in the reader's language. */
export interface AudioLabels {
  size: string;
  type: string;
  duration: string;
  sampleRate: string;
  channels: string;
}

export interface AudioLine {
  label: string;
  value: string;
}

/** Bytes the way the attachment chips already read them: `512 B`, `2 KB`, `3.6 MB`. */
export function humanSize(bytes: number): string {
  if (bytes <= 0) return '0 B';
  const k = 1024;
  const sizes = ['B', 'KB', 'MB', 'GB'];
  const i = Math.min(Math.floor(Math.log(bytes) / Math.log(k)), sizes.length - 1);
  return `${parseFloat((bytes / Math.pow(k, i)).toFixed(1))} ${sizes[i]}`;
}

/**
 * A length as a player shows it — `0:12`, `1:03`, `1:02:05` — or `undefined`
 * when there is no measurement yet. `undefined` is the point: a `0:00` would be
 * a claim about the file, and one nobody has made.
 */
export function formatDuration(seconds?: number): string | undefined {
  if (seconds === undefined || !Number.isFinite(seconds) || seconds < 0) return undefined;
  const total = Math.floor(seconds);
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const rest = total % 60;
  const pad = (n: number) => String(n).padStart(2, '0');
  return hours > 0 ? `${hours}:${pad(minutes)}:${pad(rest)}` : `${minutes}:${pad(rest)}`;
}

/** `44.1 kHz` — the sample rate, when the file gave one. */
function sampleRateLabel(hz?: number): string | undefined {
  if (hz === undefined || !Number.isFinite(hz) || hz <= 0) return undefined;
  const khz = hz / 1000;
  return `${Number.isInteger(khz) ? khz : khz.toFixed(1)} kHz`;
}

/**
 * `mono` / `stereo` / `3 ch`. Units, not prose: a channel count reads the same
 * in both languages, so they are not translated.
 */
function channelsLabel(channels?: number): string | undefined {
  if (channels === undefined || !Number.isInteger(channels) || channels <= 0) return undefined;
  if (channels === 1) return 'mono';
  if (channels === 2) return 'stereo';
  return `${channels} ch`;
}

/** The rows for the modal: one per fact there is, and none for a fact there is not. */
export function audioMetaLines(facts: AudioFacts, labels: AudioLabels): AudioLine[] {
  const lines: AudioLine[] = [];

  if (facts.sizeBytes !== undefined && facts.sizeBytes > 0) {
    lines.push({ label: labels.size, value: humanSize(facts.sizeBytes) });
  }
  const type = facts.mimeType?.trim();
  if (type) lines.push({ label: labels.type, value: type });
  const duration = formatDuration(facts.durationSeconds);
  if (duration) lines.push({ label: labels.duration, value: duration });
  const rate = sampleRateLabel(facts.sampleRate);
  if (rate) lines.push({ label: labels.sampleRate, value: rate });
  const channels = channelsLabel(facts.channels);
  if (channels) lines.push({ label: labels.channels, value: channels });

  return lines;
}

/**
 * The transcript to paint, or `undefined` so the section is not painted at all.
 * A blank string is not a transcript.
 */
export function transcriptText(transcript?: string): string | undefined {
  const text = transcript?.trim();
  return text ? text : undefined;
}
