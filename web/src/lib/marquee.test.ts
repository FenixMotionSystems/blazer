import { describe, expect, it } from 'bun:test';
import {
  MARQUEE_HOLD,
  MARQUEE_MIN_SECONDS,
  MARQUEE_PX_PER_SECOND,
  marqueeDurationSeconds,
} from './marquee';

describe('marqueeDurationSeconds', () => {
  it('does not animate text that already fits', () => {
    expect(marqueeDurationSeconds(0)).toBe(0);
  });

  it('ignores nonsense measurements instead of animating on them', () => {
    expect(marqueeDurationSeconds(-12)).toBe(0);
    expect(marqueeDurationSeconds(Number.NaN)).toBe(0);
  });

  // A fixed duration makes a long title race past and a short one crawl. The
  // pace is what stays fixed, so the time grows with what is hidden.
  it('moves at reading pace and still holds at both ends', () => {
    const hidden = 350;
    const moving = hidden / MARQUEE_PX_PER_SECOND;
    expect(marqueeDurationSeconds(hidden)).toBeCloseTo(moving / (1 - 2 * MARQUEE_HOLD), 5);
  });

  it('never makes a pass too short to read', () => {
    expect(marqueeDurationSeconds(4)).toBe(MARQUEE_MIN_SECONDS);
  });

  it('takes longer the more text is hidden', () => {
    expect(marqueeDurationSeconds(600)).toBeGreaterThan(marqueeDurationSeconds(300));
  });
});
