import { describe, test, expect } from 'bun:test';
import {
  isGenerationTool,
  parseCallArgs,
  withField,
  priceSentence,
  droppedSentence,
  canGenerate,
  type CardView,
} from './generationCard';

// The last-word card for a paid generation (2026-11-29): the model proposes,
// the person touches everything and only then is anything paid for. The web had
// no card, so the tools were not offered there at all; these are the rules the
// card needs to be honest, and they live here so they can be driven without a
// browser.

describe('isGenerationTool', () => {
  test('the two paid generations are the only ones', () => {
    expect(isGenerationTool('generate_image')).toBe(true);
    expect(isGenerationTool('generate_video')).toBe(true);
    expect(isGenerationTool('workspace_exec')).toBe(false);
    expect(isGenerationTool(undefined)).toBe(false);
  });
});

describe('parseCallArgs', () => {
  test('the call as it arrived, which is what the card edits', () => {
    expect(parseCallArgs('{"prompt":"p","model":"ember"}')).toEqual({ prompt: 'p', model: 'ember' });
  });

  test('nothing usable as a call is an empty call, not a crash', () => {
    expect(parseCallArgs(undefined)).toEqual({});
    expect(parseCallArgs('')).toEqual({});
    expect(parseCallArgs('[1,2]')).toEqual({});
    expect(parseCallArgs('not json')).toEqual({});
  });
});

describe('withField', () => {
  const call = {
    prompt: 'an aurora',
    output_path: 'scratch/aurora.png',
    model: 'ember',
    aspect_ratio: '16:9',
    negative_prompt: 'text, watermark',
    seed: 7,
  };

  test('the prompt, the model and the file are what the person typed', () => {
    const edited = withField(call, 'prompt', 'a calmer aurora', 'quality');
    expect(edited.prompt).toBe('a calmer aurora');
    expect(edited.negative_prompt).toBe('text, watermark');
    expect(call.prompt).toBe('an aurora');
  });

  test('the effort is quality for an image and resolution for a video', () => {
    expect(withField(call, 'effort', 'high', 'quality').quality).toBe('high');
    expect(withField(call, 'effort', 'high', 'quality').resolution).toBeUndefined();
    expect(withField(call, 'effort', '720p', 'resolution').resolution).toBe('720p');
  });

  test('back to the model default means the argument goes, not an empty string', () => {
    const withQuality = withField(call, 'effort', 'high', 'quality');
    expect('quality' in withField(withQuality, 'effort', null, 'quality')).toBe(false);
    expect('aspect_ratio' in withField(call, 'aspect_ratio', null, 'quality')).toBe(false);
    expect('duration' in withField({ duration: 5 }, 'duration', null, 'resolution')).toBe(false);
  });

  test('a duration is a number and one image is the absence of a count', () => {
    expect(withField({}, 'duration', '8', 'resolution').duration).toBe(8);
    expect('count' in withField({}, 'count', 1, 'quality')).toBe(false);
    expect(withField({}, 'count', 3, 'quality').count).toBe(3);
    expect(withField({}, 'count', 9, 'quality').count).toBe(4);
    expect(withField({}, 'count', 0, 'quality').count).toBeUndefined();
  });
});

describe('canGenerate', () => {
  const view = { prompt: 'an aurora', output_path: 'a.png' } as CardView;

  test('a prompt and a file name are the two things the card cannot invent', () => {
    expect(canGenerate(view)).toEqual({ ok: true });
    expect(canGenerate({ ...view, prompt: '  ' })).toEqual({ ok: false, reason: 'no_prompt' });
    expect(canGenerate({ ...view, output_path: '' })).toEqual({ ok: false, reason: 'no_output_path' });
  });
});

describe('priceSentence', () => {
  const price = {
    state: 'estimated' as const,
    cost: {
      usd: 0.011,
      basis: 'estimated' as const,
      how: '1 image × $0.011',
      detail: {
        quality: 'high',
        width: 1024,
        height: 1024,
        count: 1,
        usd_per_image: 0.011,
      },
    },
  };

  test('the price is the figure and where it comes from, in both languages', () => {
    expect(priceSentence(price, 'es')).toContain('$0.0110');
    expect(priceSentence(price, 'es')).toContain('1 imagen');
    expect(priceSentence(price, 'es')).toContain('1024×1024');
    expect(priceSentence(price, 'en')).toContain('1 image');
    expect(priceSentence(price, 'en')).not.toContain('imagen');
  });

  test('more than one image is said in the plural', () => {
    const two = { ...price, cost: { ...price.cost, detail: { ...price.cost.detail, count: 2, usd_per_image: 0.05 } } };
    expect(priceSentence(two, 'es')).toContain('2 imágenes');
    expect(priceSentence(two, 'en')).toContain('2 images');
  });

  test('an unknown price says what exactly is unknown instead of a zero', () => {
    expect(priceSentence({ state: 'fetching' }, 'es')).toBe('consultando el precio…');
    expect(priceSentence({ state: 'no_rate' }, 'en')).toContain('no');
    expect(priceSentence({ state: 'no_key' }, 'es')).toContain('fal');
    expect(priceSentence({ state: 'failed', why: '502' }, 'en')).toContain('502');
    expect(priceSentence({ state: 'not_published' }, 'es')).toContain('ejecut');
    expect(
      priceSentence(
        { state: 'unknown_quality', detail: { quality: 'low', width: 1024, height: 1024 } },
        'es',
      ),
    ).toContain('low');
    // Never a made-up figure.
    for (const state of ['no_rate', 'fetching', 'no_key'] as const) {
      expect(priceSentence({ state }, 'en')).not.toContain('$');
    }
  });

  test('a figure that does not cover what was asked is said as «from»', () => {
    // Encargo 274: the card said ≈$0.053 (high, 1024×1024) for a call that ran
    // at 16:9 and max quality and cost $0.114.
    const floor = { ...price, cost: { ...price.cost, floor: true } };
    expect(priceSentence(floor, 'es')).toContain('desde');
    expect(priceSentence(floor, 'en')).toContain('from');
    expect(priceSentence(price, 'es')).not.toContain('desde');
    // A quality with no published figure shows the closest known one below it
    // as the floor, next to what exactly is unknown.
    const unknown = priceSentence(
      {
        state: 'unknown_quality',
        detail: { quality: 'max', width: 1024, height: 1024 },
        floor_usd: 0.053,
      },
      'es',
    );
    expect(unknown).toContain('desde');
    expect(unknown).toContain('max');
    expect(priceSentence({ state: 'unknown_quality', detail: { quality: 'max', width: 1024, height: 1024 } }, 'es')).not.toContain(
      'desde',
    );
  });
});

describe('droppedSentence', () => {
  test('an input the endpoint cannot take is warned about in both languages', () => {
    const dropped = { slot: 'references', count: 2 };
    const es = droppedSentence(dropped, 'Muse Image 2', 'es');
    expect(es).toContain('Muse Image 2');
    expect(es).toContain('references');
    expect(es).toContain('no llegará');
    const en = droppedSentence(dropped, 'Muse Image 2', 'en');
    expect(en).toContain('will not reach the model');
    expect(en).toContain('charged either way');
  });
});
