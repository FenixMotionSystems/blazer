import { describe, test, expect } from 'bun:test';
import { buildWorkloadRows, summariseWorkloads } from './workloadHealth';

describe('buildWorkloadRows', () => {
  test('a broken route never renders like an absent one', () => {
    // The entire reason this screen exists. `.ok()` used to collapse these two
    // into "not configured", which is how an empty runner token went unnoticed
    // for a month.
    const rows = buildWorkloadRows({
      workloads: {
        ocr: { status: 'failing', error: 'http_401' },
        vision: { status: 'notConfigured' },
      },
    });
    const ocr = rows.find((r) => r.key === 'ocr')!;
    const vision = rows.find((r) => r.key === 'vision')!;

    expect(ocr.status).not.toBe(vision.status);
    expect(ocr.detail).not.toBe(vision.detail);
    expect(ocr.needsAttention).toBe(true);
    expect(vision.needsAttention).toBe(false);
  });

  test('the failure reason reaches the screen', () => {
    // Knowing something is wrong without knowing what is barely better than
    // silence.
    const rows = buildWorkloadRows({
      workloads: { ocr: { status: 'failing', error: 'connection refused' } },
    });
    expect(rows[0].detail).toBe('connection refused');
  });

  test('a failing route with no reason still says it is failing', () => {
    const rows = buildWorkloadRows({ workloads: { ocr: { status: 'failing' } } });
    expect(rows[0].detail).toContain('no responde');
    expect(rows[0].needsAttention).toBe(true);
  });

  test('a healthy route names who serves it', () => {
    const rows = buildWorkloadRows({
      workloads: { title: { status: 'ok', providerId: 'gemma-title', model: 'gemma-3' } },
    });
    expect(rows[0].detail).toBe('gemma-title · gemma-3');
    expect(rows[0].needsAttention).toBe(false);
  });

  test('an unrecognised status is treated as failing, never as healthy', () => {
    // Guessing "ok" from a shape we do not understand is how a screen starts
    // lying reassuringly.
    const rows = buildWorkloadRows({ workloads: { ocr: { status: 'weird' } } });
    expect(rows[0].status).toBe('failing');
  });

  test('a malformed payload yields no rows rather than throwing', () => {
    expect(buildWorkloadRows(null)).toEqual([]);
    expect(buildWorkloadRows({})).toEqual([]);
    expect(buildWorkloadRows({ workloads: 'nope' })).toEqual([]);
  });
});

describe('summariseWorkloads', () => {
  test('a failure leads the header, not a count of healthy ones', () => {
    const rows = buildWorkloadRows({
      workloads: {
        title: { status: 'ok' },
        ocr: { status: 'failing', error: 'x' },
        vision: { status: 'ok' },
      },
    });
    expect(summariseWorkloads(rows)).toContain('no responde');
  });

  test('says everything is fine only when it is', () => {
    const rows = buildWorkloadRows({
      workloads: { title: { status: 'ok' }, ocr: { status: 'ok' } },
    });
    expect(summariseWorkloads(rows)).toBe('Todas las rutas responden');
  });

  test('unconfigured routes are counted, not called healthy', () => {
    const rows = buildWorkloadRows({
      workloads: { title: { status: 'ok' }, ocr: { status: 'notConfigured' } },
    });
    expect(summariseWorkloads(rows)).toBe('1 de 2 con ruta dedicada');
  });
});
