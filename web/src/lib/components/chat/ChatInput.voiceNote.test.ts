// El botón de micro del compositor (lote 233, punto 2): graba una nota de voz
// y la manda como adjunto de audio, sin dictado. El navegador no da micro en
// las pruebas, así que se instala un MediaRecorder falso que entrega un WAV
// listo y cuentas las veces que se suelta la pista: soltar el micro es la
// mitad de la prueba.
//
// Happy-dom no trae MediaRecorder ni AudioContext: se sustituyen con dobles
// mínimos. Lo que se afirma es lo del componente (visibilidad, envío, cancelación,
// suelto del micro), no la acústica — eso vive en `voiceNote.test.ts`.

import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { flushSync, mount, stubFetch, target, unmount } from '$lib/testing/svelte-client';
import ChatInput from './ChatInput.svelte';
import { app } from '$lib/stores/app.svelte';
import { conn } from '$lib/stores/connection.svelte';
import { composerDrafts } from '$lib/composerDrafts';
import type { Attachment, BackendState } from '$lib/types';

let mounted: unknown = null;
let sent: { text: string; attachments: Attachment[] }[] = [];
let tracksStopped = 0;
let getUserMediaCalls = 0;
/** Retardo de la decodificación falsa, para cambiar de chat «al terminar». */
let decodeDelayMs = 0;
/** Retardo de la respuesta de subida falsa, para el mismo hueco tras subir. */
let uploadDelayMs = 0;
/** Si el grabador falso falla a mitad (`onerror`), como un micro desenchufado. */
let recorderFails = false;
/** Si la pista falsa termina sola (`ended`) a mitad de la grabación. */
let trackEnds = false;
/** Contextos de audio abiertos: el medidor de la onda no puede quedarse vivo. */
let contextsOpen = 0;

/** Un WAV corto y real: cabecera + un segundo de tono a 16 kHz. */
function fakeWavBlob(): Blob {
  const rate = 16000;
  const samples = new Float32Array(rate);
  for (let i = 0; i < samples.length; i++) samples[i] = Math.sin((2 * Math.PI * 220 * i) / rate) * 0.4;
  const buffer = new ArrayBuffer(44 + samples.length * 2);
  const view = new DataView(buffer);
  const tag = (off: number, text: string) => text.split('').forEach((c, i) => view.setUint8(off + i, c.charCodeAt(0)));
  tag(0, 'RIFF'); view.setUint32(4, 36 + samples.length * 2, true);
  tag(8, 'WAVE'); tag(12, 'fmt ');
  view.setUint32(16, 16, true); view.setUint16(20, 1, true); view.setUint16(22, 1, true);
  view.setUint32(24, rate, true); view.setUint32(28, rate * 2, true);
  view.setUint16(32, 2, true); view.setUint16(34, 16, true);
  tag(36, 'data'); view.setUint32(40, samples.length * 2, true);
  samples.forEach((s, i) => view.setInt16(44 + i * 2, Math.round(s * 32767), true));
  return new Blob([buffer], { type: 'audio/wav' });
}

/** Un `AudioBuffer` con la misma señal que `fakeWavBlob`. */
function fakeAudioBuffer(): any {
  const samples = new Float32Array(16000);
  for (let i = 0; i < samples.length; i++) samples[i] = Math.sin((2 * Math.PI * 220 * i) / 16000) * 0.4;
  return {
    sampleRate: 16000,
    length: samples.length,
    numberOfChannels: 1,
    getChannelData: () => samples,
  };
}

/** Instala los dobles de micro: los contadores viven fuera para afirmar después.
 *  `permissionDelayMs` deja la ventana de permiso abierta el tiempo suficiente
 *  para cambiar de chat o desmontar mientras se espera (revisión, punto 3). */
function installFakeMicro(denied = false, permissionDelayMs = 0): void {
  tracksStopped = 0;
  getUserMediaCalls = 0;
  const g = globalThis as any;
  g.navigator.mediaDevices = {
    getUserMedia: async () => {
      getUserMediaCalls += 1;
      if (permissionDelayMs > 0) {
        await new Promise((resolve) => setTimeout(resolve, permissionDelayMs));
      }
      if (denied) {
        const err = new Error('denied');
        err.name = 'NotAllowedError';
        throw err;
      }
      return {
        getTracks: () => [
          {
            stop: () => {
              tracksStopped += 1;
            },
            // La pista puede terminar sola (micro desenchufado): el componente
            // escucha `ended` y termina con lo que haya.
            addEventListener: (type: string, fn: () => void) => {
              if (type !== 'ended') return;
              if (trackEnds) setTimeout(fn, 40);
            },
          },
        ],
      };
    },
  };
  g.MediaRecorder = class {
    static isTypeSupported(type: string) {
      return type === 'audio/webm' || type === '';
    }
    mimeType = 'audio/webm';
    state: string = 'inactive';
    ondataavailable: ((e: any) => void) | null = null;
    onstop: (() => void) | null = null;
    onerror: ((e: any) => void) | null = null;
    start() {
      this.state = 'recording';
      if (recorderFails) {
        setTimeout(() => {
          this.state = 'inactive';
          this.onerror?.({ error: new Error('device gone') });
        }, 20);
      }
    }
    stop() {
      if (this.state === 'inactive') return;
      this.state = 'inactive';
      // Entrega un blob WAV: el componente lo decodifica con su AudioContext
      // falso y lo vuelve a codificar con `voiceNote`.
      this.ondataavailable?.({ data: fakeWavBlob() });
      this.onstop?.();
    }
  };
  g.AudioContext = class {
    sampleRate = 16000;
    constructor() {
      contextsOpen += 1;
    }
    createMediaStreamSource() {
      return { connect: () => {} };
    }
    createAnalyser() {
      return {
        fftSize: 1024,
        getFloatTimeDomainData: (out: Float32Array) => {
          for (let i = 0; i < out.length; i++) out[i] = Math.sin(i / 4) * 0.3;
        },
      };
    }
    async decodeAudioData(_data: ArrayBuffer) {
      if (decodeDelayMs > 0) {
        await new Promise((resolve) => setTimeout(resolve, decodeDelayMs));
      }
      return fakeAudioBuffer();
    }
    async close() {
      contextsOpen -= 1;
    }
  };
}

/** La respuesta de subida que el servidor daría para un WAV: id, kind audio. */
function okUploadFetch(delayMs = 0): void {
  globalThis.fetch = (async (input: any, init?: any) => {
    const url = String(input?.url ?? input ?? '');
    if (url.includes('/api/files/upload/')) {
      if (delayMs > 0) {
        await new Promise((resolve) => setTimeout(resolve, delayMs));
      }
      return new Response(
        JSON.stringify({
          files: [
            {
              id: 'voice-1',
              kind: 'audio',
              mimeType: 'audio/wav',
              originalName: 'nota-voz.wav',
              sizeBytes: 32044,
            },
          ],
        }),
        { status: 200, headers: { 'content-type': 'application/json' } },
      );
    }
    return new Response('{}', { status: 503 });
  }) as unknown as typeof fetch;
}

function backendWith(modelCaps: Record<string, string[]>, model: string): BackendState {
  return {
    activeProviderId: 'local',
    activeProviderLabel: 'Local',
    activeModel: model,
    allowOutboundApi: false,
    providers: [
      {
        id: 'local',
        label: 'Local',
        provider: 'llamacpp',
        source: 'local',
        baseUrl: 'http://localhost:8081',
        activeModel: model,
        models: [model, 'plain-model'],
        visionSupported: false,
        apiKeyConfigured: false,
        modelCapabilities: modelCaps,
      },
    ],
  } as BackendState;
}

function render(): void {
  mounted = mount(ChatInput, {
    target: target(),
    props: {
      showAttachments: true,
      onsend: (text: string, attachments: Attachment[]) => {
        sent.push({ text, attachments });
      },
    },
  });
  flushSync();
}

function micButton(): HTMLButtonElement | null {
  return document.querySelector<HTMLButtonElement>('[data-testid="voice-note"], .voice-btn');
}

function chipNames(): string {
  return [...document.querySelectorAll<HTMLElement>('.pending-atts .att-name')]
    .map((el) => el.textContent ?? '')
    .join(' ');
}

async function tick(ms = 30): Promise<void> {
  await new Promise((resolve) => setTimeout(resolve, ms));
  flushSync();
}

beforeEach(() => {
  stubFetch();
  localStorage.clear();
  composerDrafts.clear();
  sent = [];
  decodeDelayMs = 0;
  uploadDelayMs = 0;
  recorderFails = false;
  trackEnds = false;
  contextsOpen = 0;
  app.locale = 'es';
  app.activeChatId = 'chat-1';
  app.activeRemoteId = null;
  app.isGenerating = false;
  conn.backend = null;
  conn.config.mode = 'server';
  conn.config.model = undefined;
});

afterEach(() => {
  if (mounted) unmount(mounted as never);
  mounted = null;
  const g = globalThis as any;
  delete g.navigator.mediaDevices;
  delete g.MediaRecorder;
  delete g.AudioContext;
});

describe('el botón de micro', () => {
  test('sale cuando el modelo elegido admite audio y los adjuntos están permitidos', () => {
    const model = 'hearing-model+ear';
    conn.backend = backendWith({ [model]: ['text', 'audio'] }, model);
    render();
    expect(micButton()).not.toBeNull();
  });

  test('no sale con un modelo que no admite audio', () => {
    const model = 'plain-model';
    conn.backend = backendWith({ [model]: ['text'] }, model);
    render();
    expect(micButton()).toBeNull();
  });

  test('no sale si los adjuntos están cerrados', () => {
    const model = 'hearing-model+ear';
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    mounted = mount(ChatInput, {
      target: target(),
      props: { showAttachments: false, onsend: () => {} },
    });
    flushSync();
    expect(micButton()).toBeNull();
  });

  test('sin API de micro sale desactivado y lo explica', () => {
    const model = 'hearing-model+ear';
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    const g = globalThis as any;
    delete g.navigator.mediaDevices;
    render();
    const btn = micButton();
    expect(btn).not.toBeNull();
    expect(btn!.disabled).toBe(true);
    expect(btn!.title).toContain('micrófono');
  });
});

describe('grabar una nota', () => {
  test('la flecha sube el audio y envía el mensaje con lo escrito en la caja', async () => {
    installFakeMicro();
    okUploadFetch();
    const model = 'hearing-model+ear';
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    render();

    const box = document.querySelector<HTMLTextAreaElement>('textarea')!;
    box.value = 'escucha esto';
    box.dispatchEvent(new Event('input', { bubbles: true }));
    flushSync();

    micButton()!.click();
    await tick();
    expect(document.querySelector('.voice-bar')).not.toBeNull();

    // Tres salidas: enviar, parar (queda adjunta) y cancelar (no deja nada).
    const sendNow = document.querySelector<HTMLButtonElement>('[data-testid="voice-send"]');
    expect(sendNow).not.toBeNull();
    sendNow!.click();
    await tick(120);

    // La subida fue por el camino de siempre y el mensaje salió con el texto
    // de la caja y el audio adjunto.
    expect(sent.length).toBeGreaterThan(0);
    expect(sent[0].text).toBe('escucha esto');
    expect(sent[0].attachments.some((a) => a.kind === 'audio' || a.mimeType === 'audio/wav')).toBe(true);
    // El micro se soltó.
    expect(tracksStopped).toBeGreaterThan(0);
  });

  test('parar deja la nota adjunta, sin enviar, y se puede seguir escribiendo', async () => {
    installFakeMicro();
    okUploadFetch();
    const model = 'hearing-model+ear';
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    render();

    const box = document.querySelector<HTMLTextAreaElement>('textarea')!;
    box.value = 'lo de antes';
    box.dispatchEvent(new Event('input', { bubbles: true }));
    flushSync();

    micButton()!.click();
    await tick();
    document.querySelector<HTMLButtonElement>('[data-testid="voice-finish"]')!.click();
    await tick(150);

    expect(sent).toEqual([]);
    expect(chipNames()).toContain('nota-voz');
    expect(tracksStopped).toBeGreaterThan(0);
    const after = document.querySelector<HTMLTextAreaElement>('textarea')!;
    expect(after.value).toBe('lo de antes');
    expect(document.activeElement).toBe(after);

    // Y sale con el mensaje, cuando la persona lo manda.
    after.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    await tick();
    expect(sent.length).toBe(1);
    expect(sent[0].text).toBe('lo de antes');
    expect(sent[0].attachments.some((a) => a.kind === 'audio')).toBe(true);
  });

  test('mientras graba, la onda ocupa el sitio del texto y las herramientas se apartan', async () => {
    installFakeMicro();
    const model = 'hearing-model+ear';
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    render();

    micButton()!.click();
    await tick();
    const row = document.querySelector<HTMLElement>('.input-row')!;
    expect(row.querySelector('.voice-bar .voice-wave')).not.toBeNull();
    expect(row.classList.contains('recording')).toBe(true);
    expect(document.querySelector('.composer-row')!.classList.contains('recording')).toBe(true);

    document.querySelector<HTMLButtonElement>('[data-testid="voice-cancel"]')!.click();
    await tick();
    expect(document.querySelector('.voice-wave')).toBeNull();
    expect(row.classList.contains('recording')).toBe(false);
    expect(document.querySelector('.composer-row')!.classList.contains('recording')).toBe(false);
  });

  test('la onda se mueve con la voz y su medidor se cierra al acabar', async () => {
    installFakeMicro();
    const model = 'hearing-model+ear';
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    render();

    micButton()!.click();
    await tick(350);
    const heights = [...document.querySelectorAll<HTMLElement>('.voice-wave i')]
      .map((el) => Number(el.style.getPropertyValue('--level')));
    expect(heights.length).toBeGreaterThan(0);
    expect(Math.max(...heights)).toBeGreaterThan(0.5);
    expect(contextsOpen).toBe(1);

    document.querySelector<HTMLButtonElement>('[data-testid="voice-cancel"]')!.click();
    await tick();
    expect(contextsOpen).toBe(0);
  });

  test('cancelar no deja nada y suelta el micro', async () => {
    installFakeMicro();
    const model = 'hearing-model+ear';
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    render();

    micButton()!.click();
    await tick();
    document.querySelector<HTMLButtonElement>('[data-testid="voice-cancel"]')!.click();
    await tick();

    expect(sent).toEqual([]);
    expect(chipNames()).toBe('');
    expect(tracksStopped).toBeGreaterThan(0);
    expect(micButton()).not.toBeNull();
  });

  test('Escape mientras graba cancela', async () => {
    installFakeMicro();
    const model = 'hearing-model+ear';
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    render();

    micButton()!.click();
    await tick();
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    await tick();

    expect(sent).toEqual([]);
    expect(document.querySelector('.voice-bar')).toBeNull();
    expect(tracksStopped).toBeGreaterThan(0);
  });

  test('cambiar de chat mientras graba cancela y suelta el micro', async () => {
    installFakeMicro();
    const model = 'hearing-model+ear';
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    render();

    micButton()!.click();
    await tick();
    expect(document.querySelector('.voice-bar')).not.toBeNull();

    app.activeChatId = 'chat-2';
    await tick();

    expect(sent).toEqual([]);
    expect(tracksStopped).toBeGreaterThan(0);
  });

  test('un permiso negado se dice y no se envía nada', async () => {
    installFakeMicro(true);
    const model = 'hearing-model+ear';
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    render();

    micButton()!.click();
    await tick();

    expect(sent).toEqual([]);
    expect(document.body.textContent).toContain('permiso');
  });

  test('con un audio ya adjunto el botón queda desactivado y dice por qué', async () => {
    installFakeMicro();
    okUploadFetch();
    const model = 'hearing-model+ear';
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    render();

    // Un audio ya está en la caja (lo que deja una subida previa).
    const card = document.querySelector<HTMLElement>('.input-card')!;
    const event = new Event('drop', { bubbles: true, cancelable: true });
    const file = new File([fakeWavBlob()], 'nota.wav', { type: 'audio/wav' });
    Object.defineProperty(event, 'dataTransfer', { value: { files: [file] } });
    card.dispatchEvent(event);
    await tick(120);

    const btn = micButton();
    expect(btn?.disabled).toBe(true);
    expect(btn?.title).toContain('audio');
  });

  test('grabar en un chat nuevo (sin id todavía) sí sube y envía: recibir el id no es cambiar de chat', async () => {
    installFakeMicro();
    okUploadFetch();
    const model = 'hearing-model+ear';
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    app.activeChatId = null;
    render();

    micButton()!.click();
    await tick();
    document.querySelector<HTMLButtonElement>('[data-testid="voice-send"]')!.click();
    await tick(300);

    expect(sent.length).toBeGreaterThan(0);
    expect(sent[0].attachments.some((a) => a.kind === 'audio')).toBe(true);
  });

  test('si la subida falla no se envía y lo escrito no se pierde', async () => {
    installFakeMicro();
    const model = 'hearing-model+ear';
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    render();

    const box = document.querySelector<HTMLTextAreaElement>('textarea')!;
    box.value = 'no lo pierdas';
    box.dispatchEvent(new Event('input', { bubbles: true }));
    flushSync();

    // La subida responde error: stubFetch ya da 503 para todo.
    micButton()!.click();
    await tick();
    document.querySelector<HTMLButtonElement>('[data-testid="voice-send"]')!.click();
    await tick(200);

    expect(sent).toEqual([]);
    const after = document.querySelector<HTMLTextAreaElement>('textarea')!;
    expect(after.value).toBe('no lo pierdas');
  });
});

// Revisión del lote 233: el permiso puede tardar, y mientras tanto la persona
// puede cambiar de chat, cerrar la vista o pulsar otra vez. Ninguno de los
// tres puede dejar un micro grabando sin dueño.
describe('esperando el permiso del micro', () => {
  const model = 'hearing-model+ear';

  function setup(delay = 120): void {
    installFakeMicro(false, delay);
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    render();
  }

  test('cambiar de chat mientras espera el permiso suelta el micro y no graba en el otro chat', async () => {
    setup();
    micButton()!.click();
    // Todavía esperando: no hay barra todavía.
    expect(document.querySelector('.voice-bar')).toBeNull();

    app.activeChatId = 'chat-2';
    await tick(300);

    expect(tracksStopped).toBe(1);
    expect(document.querySelector('.voice-bar')).toBeNull();
    expect(sent).toEqual([]);
  });

  test('un permiso que se niega tras cambiar de chat no deja el botón bloqueado', async () => {
    installFakeMicro(true, 120);
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    render();
    micButton()!.click();

    // Un id propio: otros ficheros de la suite dejan un modelo puesto en «chat-2».
    app.activeChatId = 'chat-permiso-negado';
    await tick(300);

    expect(micButton()?.disabled).toBe(false);
  });

  test('desmontar mientras espera el permiso suelta el micro en cuanto llega', async () => {
    setup();
    micButton()!.click();
    unmount(mounted as never);
    mounted = null;
    await tick(300);

    expect(tracksStopped).toBe(1);
    expect(sent).toEqual([]);
  });

  test('un segundo clic mientras espera no abre otro micro', async () => {
    setup();
    micButton()!.click();
    micButton()!.click();
    await tick(300);

    expect(getUserMediaCalls).toBe(1);
    // Y la grabación que sí arrancó se puede cancelar soltando una sola vez.
    document.querySelector<HTMLButtonElement>('[data-testid="voice-cancel"]')?.click();
    await tick();
    expect(tracksStopped).toBe(1);
  });
});

// Revisión del lote 233, punto 4: entre pulsar «terminar» y que acabe la
// subida cabe cambiar de chat. La nota es del chat donde se grabó.
describe('cambiar de chat al terminar', () => {
  const model = 'hearing-model+ear';

  test('si cambia antes de subir, la nota se descarta y se dice, sin subirla en el otro chat', async () => {
    installFakeMicro();
    decodeDelayMs = 150;
    okUploadFetch();
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    render();

    micButton()!.click();
    await tick();
    document.querySelector<HTMLButtonElement>('[data-testid="voice-send"]')!.click();
    // Mientras decodifica, se cambia de chat.
    await tick(30);
    app.activeChatId = 'chat-2';
    await tick(400);

    expect(sent).toEqual([]);
    expect(chipNames()).toBe('');
    expect(document.body.textContent).toContain('cambiaste de chat');
  });

  test('si cambia durante la subida, la nota queda en el borrador de su chat y no se envía nada en el nuevo', async () => {
    installFakeMicro();
    okUploadFetch(150);
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    render();

    micButton()!.click();
    await tick();
    document.querySelector<HTMLButtonElement>('[data-testid="voice-send"]')!.click();
    // Mientras sube, se cambia de chat.
    await tick(60);
    app.activeChatId = 'chat-2';
    await tick(500);

    // Nada salió en el chat nuevo, y no se dijo que la subida hubiera fallado.
    expect(sent).toEqual([]);
    expect(chipNames()).toBe('');
    expect(document.body.textContent).not.toContain('no se ha podido subir');

    // La nota quedó adjunta en el borrador del chat donde se grabó.
    const saved = composerDrafts.get('chat-1');
    expect(saved?.pending.some((a) => a.kind === 'audio')).toBe(true);
  });
});

// Revisión del lote 233, puntos 5 y 6.
describe('envío a destiempo y fallos del grabador', () => {
  const model = 'hearing-model+ear';

  test('un Enter mientras se decodifica no manda el texto sin la nota', async () => {
    installFakeMicro();
    decodeDelayMs = 200;
    okUploadFetch();
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    render();

    const box = document.querySelector<HTMLTextAreaElement>('textarea')!;
    box.value = 'con la nota';
    box.dispatchEvent(new Event('input', { bubbles: true }));
    flushSync();

    micButton()!.click();
    await tick();
    document.querySelector<HTMLButtonElement>('[data-testid="voice-send"]')!.click();
    // Todavía decodificando: Enter no debe mandar nada.
    await tick(40);
    box.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    flushSync();
    expect(sent).toEqual([]);

    await tick(400);
    // Y la nota sí llegó en su envío posterior, con el texto.
    expect(sent.length).toBeGreaterThan(0);
    expect(sent[0].text).toBe('con la nota');
    expect(sent[0].attachments.some((a) => a.kind === 'audio')).toBe(true);
  });

  test('si el MediaRecorder falla a mitad, la barra no se queda grabando', async () => {
    installFakeMicro();
    recorderFails = true;
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    render();

    micButton()!.click();
    await tick(300);

    expect(document.querySelector('.voice-bar')).toBeNull();
    expect(tracksStopped).toBeGreaterThan(0);
    expect(sent).toEqual([]);
  });

  test('si la pista termina sola, lo grabado queda adjunto y no se envía sin pedirlo', async () => {
    installFakeMicro();
    trackEnds = true;
    okUploadFetch();
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    render();

    micButton()!.click();
    await tick(400);

    expect(document.querySelector('.voice-bar')).toBeNull();
    expect(chipNames()).toContain('nota-voz');
    expect(sent).toEqual([]);
  });

  // Lote 240: un solo micro, y al acabar se elige: texto o nota de voz.
  describe('dictado', () => {
    let asked: any[] = [];
    let answer: () => Response | Promise<Response> = () => Response.json({ text: 'el test', ear: 'parakeet', ms: 3 });
    const toText = () => document.querySelector<HTMLButtonElement>('[data-testid="voice-text"]');
    const box = () => document.querySelector<HTMLTextAreaElement>('textarea')!;
    const write = (value: string, cursor = value.length) => {
      box().value = value;
      box().dispatchEvent(new Event('input', { bubbles: true }));
      box().setSelectionRange(cursor, cursor);
      flushSync();
    };

    beforeEach(() => {
      asked = [];
      answer = () => Response.json({ text: 'el test', ear: 'parakeet', ms: 3 });
      globalThis.fetch = (async (input: any, init?: any) => {
        if (!String(input?.url ?? input).includes('/api/audio/transcribe')) {
          return new Response('{}', { status: 503 });
        }
        asked.push(JSON.parse(String(init?.body)));
        return answer();
      }) as unknown as typeof fetch;
      conn.caps = { ...conn.caps, dictationEar: 'parakeet' };
    });
    afterEach(() => {
      conn.caps = { ...conn.caps, dictationEar: undefined };
    });

    test('con un modelo que no oye, el micro sale y solo ofrece texto', async () => {
      installFakeMicro();
      conn.backend = backendWith({ 'plain-model': ['text'] }, 'plain-model');
      render();
      micButton()!.click();
      await tick();
      expect(toText()).not.toBeNull();
      expect(document.querySelector('[data-testid="voice-finish"]')).toBeNull();
      expect(document.querySelector('[data-testid="voice-send"]')).toBeNull();
    });

    test('con uno que oye se puede elegir; sin oído en el servidor, solo la nota', async () => {
      installFakeMicro();
      conn.backend = backendWith({ [model]: ['audio'] }, model);
      render();
      micButton()!.click();
      await tick();
      expect(toText()).not.toBeNull();
      expect(document.querySelector('[data-testid="voice-finish"]')).not.toBeNull();
      conn.caps = { ...conn.caps, dictationEar: undefined };
      flushSync();
      expect(toText()).toBeNull();
    });

    test('el texto cae donde estaba el cursor y nada se envía', async () => {
      installFakeMicro();
      conn.backend = backendWith({ 'plain-model': ['text'] }, 'plain-model');
      render();
      write('arregla de permisos', 7);
      micButton()!.click();
      await tick();
      toText()!.click();
      await tick(150);

      expect(asked).toHaveLength(1);
      expect(asked[0].format).toBe('wav');
      expect(asked[0].session).toBe('chat-1');
      expect(box().value).toBe('arregla el test de permisos');
      expect(box().selectionStart).toBe(15);
      expect(sent).toEqual([]);
      expect(chipNames()).toBe('');
      expect(document.querySelector('.voice-bar')).toBeNull();
      expect(tracksStopped).toBeGreaterThan(0);
    });

    test('si falla se dice, lo grabado espera, y reintentar no obliga a repetirlo', async () => {
      installFakeMicro();
      conn.backend = backendWith({ 'plain-model': ['text'] }, 'plain-model');
      answer = () => Response.json({ error: 'no ear' }, { status: 502 });
      render();
      write('hola');
      micButton()!.click();
      await tick();
      toText()!.click();
      await tick(150);
      const retry = document.querySelector<HTMLButtonElement>('[data-testid="voice-retry"]')!;
      expect(retry).not.toBeNull();

      answer = () => Response.json({ text: 'mundo', ear: 'api', ms: 3 });
      const calls = getUserMediaCalls;
      retry.click();
      await tick(100);
      expect(box().value).toBe('hola mundo');
      expect(getUserMediaCalls).toBe(calls);
      expect(asked).toHaveLength(2);
    });

    test('cambiar de chat mientras se transcribe deja el texto en el suyo', async () => {
      installFakeMicro();
      conn.backend = backendWith({ 'plain-model': ['text'] }, 'plain-model');
      answer = async () => {
        await new Promise((resolve) => setTimeout(resolve, 150));
        return Response.json({ text: 'mundo', ear: 'api', ms: 3 });
      };
      render();
      write('hola');
      micButton()!.click();
      await tick();
      toText()!.click();
      await tick(50);
      app.activeChatId = 'chat-2';
      flushSync();
      expect(document.querySelector('.voice-bar')).toBeNull();
      await tick(250);
      expect(box().value).toBe('');
      expect(composerDrafts.get('chat-1')?.text).toBe('hola mundo');
    });
  });

  test('terminar con el grabador ya parado no se queda esperando un onstop que ya pasó', async () => {
    installFakeMicro();
    recorderFails = true;
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    render();

    micButton()!.click();
    await tick(200);
    // El grabador ya está `inactive` (falló solo). Terminar ahora no puede
    // colgarse: el intento se cierra y el micro se suelta.
    document.querySelector<HTMLButtonElement>('[data-testid="voice-send"]')?.click();
    await tick(200);

    expect(document.querySelector('.voice-bar')).toBeNull();
    expect(tracksStopped).toBeGreaterThan(0);
  });
});
