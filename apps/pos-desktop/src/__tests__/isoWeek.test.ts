import { describe, expect, it } from 'vitest';
import { dateToIsoWeek, isoWeeksInYear, isoWeekToLocalRange, stepIsoWeek, validateIsoWeek } from '../lib/isoWeek';

describe('ISO calendar in the register time zone', () => {
  it('rejects incomplete dates and impossible weeks', () => {
    expect(isoWeeksInYear(2020)).toBe(53);
    expect(isoWeeksInYear(2021)).toBe(52);
    expect(isoWeeksInYear(2026)).toBe(53);
    expect(validateIsoWeek('2020', '53').ok).toBe(true);
    for (const [y, w] of [['2021','53'],['202','5'],['2025','0'],['2025',''],['2025','1e1'],['1969','52'],['2101','1']])
      expect(validateIsoWeek(y,w).ok).toBe(false);
    expect(() => isoWeekToLocalRange(2021,53)).toThrow();
  });

  it('includes local Monday through Sunday night and excludes next Monday', () => {
    const range = isoWeekToLocalRange(2025,1);
    expect(range.startUtc).toBe(new Date(2024,11,30).toISOString());
    expect(range.endUtc).toBe(new Date(2025,0,6).toISOString());
    for (const date of [range.startLocal, new Date(2025,0,5,22), new Date(+range.endLocal-1)])
      expect(dateToIsoWeek(date)).toEqual({year:2025,week:1});
    expect(dateToIsoWeek(range.endLocal)).toEqual({year:2025,week:2});
    expect(stepIsoWeek(2020,53,1)).toEqual({year:2021,week:1});
    expect(stepIsoWeek(2021,1,-1)).toEqual({year:2020,week:53});
  });
});
