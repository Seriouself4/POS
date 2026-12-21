import { NumericInput } from './NumericInput';
import { dateToIsoWeek, isoWeekToLocalRange, stepIsoWeek, validateIsoWeek, type IsoWeek } from '../lib/isoWeek';

interface Props {
  year: string;
  week: string;
  onChange: (year: string, week: string) => void;
}

export function IsoWeekSelector({ year, week, onChange }: Props) {
  const valid = validateIsoWeek(year, week);
  const range = valid.ok ? isoWeekToLocalRange(valid.year, valid.week) : null;
  const start = range?.startLocal;
  const date = start ? [start.getFullYear(), String(start.getMonth()+1).padStart(2,'0'),
    String(start.getDate()).padStart(2,'0')].join('-') : '';
  const select = (value: IsoWeek) => onChange(String(value.year), String(value.week).padStart(2, '0'));
  const step = (delta: -1 | 1) => {
    const dest = valid.ok ? stepIsoWeek(valid.year, valid.week, delta) : null;
    return <button type="button" className="btn" aria-label={delta < 0 ? 'Semana anterior' : 'Semana siguiente'}
      disabled={!dest || dest.year < 1970 || dest.year > 2100} onClick={() => dest && select(dest)}>
      {delta < 0 ? '◀' : '▶'}
    </button>;
  };
  return <div className="iso-week">
    <div className="row">
      {step(-1)}
      <div className="field">
        <label htmlFor="report-week-year">Año ISO</label>
        <NumericInput id="report-week-year" kind="uint" maxLength={4} value={year}
          aria-describedby="week-range" onValueChange={v => onChange(v, week)} />
      </div>
      <div className="field">
        <label htmlFor="report-week-input">Semana</label>
        <NumericInput id="report-week-input" kind="uint" maxLength={2} value={week}
          aria-describedby="week-range" onValueChange={v => onChange(year, v)} />
      </div>
      {step(1)}
      <div className="field">
        <label htmlFor="report-week-date">Elegir fecha en calendario</label>
        <input id="report-week-date" type="date" min="1969-12-29" max="2101-01-02" value={date}
          onChange={e => {
            if (e.target.value) select(dateToIsoWeek(new Date(e.target.value + 'T12:00:00')));
          }}/>
      </div>
    </div>
    {valid.ok ? <div id="week-range">{range?.labelEs}</div>
      : <div id="week-range" className="notice-error" role="alert">{valid.error}</div>}
  </div>;
}
