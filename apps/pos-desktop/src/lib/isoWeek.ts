export interface IsoWeek { year: number; week: number }
export type IsoWeekValidation = ({ ok: true } & IsoWeek) | { ok: false; error: string };

export function dateToIsoWeek(date: Date): IsoWeek {
  // Do calendar arithmetic on the local date, independent of DST day length.
  const thursday = new Date(Date.UTC(date.getFullYear(), date.getMonth(), date.getDate()));
  thursday.setUTCDate(thursday.getUTCDate() + 4 - (thursday.getUTCDay() || 7));
  const year = thursday.getUTCFullYear();
  return { year, week: 1 + Math.floor((thursday.getTime() - Date.UTC(year, 0, 1)) / 604800000) };
}

export function isoWeeksInYear(year: number): 52 | 53 {
  return dateToIsoWeek(new Date(year, 11, 28)).week === 53 ? 53 : 52;
}

export function validateIsoWeek(yearText: string, weekText: string): IsoWeekValidation {
  const year = Number(yearText);
  if (!/^\d{4}$/.test(yearText) || year < 1970 || year > 2100)
    return { ok: false, error: 'Escribe un año de cuatro cifras entre 1970 y 2100.' };
  const week = Number(weekText);
  const last = isoWeeksInYear(year);
  if (!/^\d{1,2}$/.test(weekText) || week < 1 || week > last)
    return { ok: false, error: `El año ${year} tiene ${last} semanas ISO. Escribe una semana del 1 al ${last}.` };
  return { ok: true, year, week };
}

function monday(year: number, week: number) {
  const jan4 = new Date(year, 0, 4);
  return new Date(year, 0, 5 - (jan4.getDay() || 7) + 7 * (week - 1));
}

export function stepIsoWeek(year: number, week: number, delta: -1 | 1): IsoWeek {
  return dateToIsoWeek(monday(year, week + delta));
}

const shortDate = new Intl.DateTimeFormat('es-MX', { day: 'numeric', month: 'short', year: 'numeric' });
export function isoWeekToLocalRange(year: number, week: number) {
  const valid = validateIsoWeek(String(year), String(week));
  if (!valid.ok) throw new RangeError(valid.error);
  const startLocal = monday(year, week);
  const endLocal = monday(year, week + 1);
  const sunday = new Date(endLocal.getFullYear(), endLocal.getMonth(), endLocal.getDate() - 1);
  return {
    startLocal, endLocal, startUtc: startLocal.toISOString(), endUtc: endLocal.toISOString(),
    labelEs: `Lun ${shortDate.format(startLocal)} – Dom ${shortDate.format(sunday)}`,
  };
}
