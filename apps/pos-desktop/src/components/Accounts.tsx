import React, { useEffect, useState } from 'react';
import { listPendingConflicts, resolveConflict } from '../lib/ipc';
import { Account, labels, protectedInvoke, routine } from '../lib/session';
import type { ConflictResolutionAction, PendingConflictDto } from '../types/pos';

const all = Object.keys(labels) as (keyof typeof labels)[];
const empty = { id: '', username: '', enabled: true, grants: routine };

export function Accounts({
  close,
  refresh,
  initialTab = 'accounts',
}: {
  close: () => void;
  refresh: () => void;
  initialTab?: 'accounts' | 'conflicts';
}) {
  const [tab, setTab] = useState<'accounts' | 'conflicts'>(initialTab);
  const [list, setList] = useState<Account[]>([]);
  const [reviews, setReviews] = useState<Account[]>([]);
  const [form, setForm] = useState<Account>(empty);
  const [password, setPassword] = useState('');
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState('');

  const [conflicts, setConflicts] = useState<PendingConflictDto[]>([]);
  const [conflictsLoading, setConflictsLoading] = useState(false);
  const [conflictBusyId, setConflictBusyId] = useState<string | null>(null);
  const [conflictMessage, setConflictMessage] = useState('');
  const [notes, setNotes] = useState<Record<string, string>>({});

  async function load() {
    try {
      setList(await protectedInvoke<Account[]>('cashier_list'));
      setReviews(await protectedInvoke<Account[]>('cashier_review_candidates'));
    }
    catch (err) { setMessage(String(err)); }
  }
  async function loadConflicts() {
    setConflictsLoading(true);
    try {
      setConflicts(await listPendingConflicts());
    } catch (err) {
      setConflictMessage(err instanceof Error ? err.message : String(err));
    } finally {
      setConflictsLoading(false);
    }
  }
  useEffect(() => { void load(); }, []);
  useEffect(() => {
    if (tab === 'conflicts') void loadConflicts();
  }, [tab]);
  async function save(e: React.FormEvent) {
    e.preventDefault();
    if (busy) return;
    setBusy(true);
    try {
      await protectedInvoke('cashier_save', { version: form.version ?? null, input: {
        ...form, username: form.username.trim(), id: form.id || null, password: password || null,
      } });
      setForm(empty);
      setPassword('');
      setMessage('Cuenta guardada.');
      refresh();
      await load();
    } catch (err) { setMessage(String(err)); }
    finally { setBusy(false); }
  }
  async function review(account: Account, standard: boolean) {
    if (busy || !window.confirm(standard
      ? `¿Convertir a ${account.username} en Cajero con los nuevos permisos?`
      : `¿Conservar los permisos personalizados de ${account.username}?`)) return;
    setBusy(true);
    try {
      await protectedInvoke('cashier_review', { input: { id: account.id, version: account.version, standard } });
      setForm(empty);
      setMessage('Revisión guardada.');
      refresh();
      await load();
    } catch (err) { setMessage(String(err)); }
    finally { setBusy(false); }
  }
  async function handleResolve(item: PendingConflictDto, action: ConflictResolutionAction) {
    if (conflictBusyId) return;
    const prompt =
      action === 'approve_apply'
        ? `¿Aprobar y aplicar el evento ${item.eventId}?`
        : `¿Descartar el evento ${item.eventId}?`;
    if (!window.confirm(prompt)) return;
    setConflictBusyId(item.eventId);
    setConflictMessage('');
    try {
      const note = notes[item.eventId]?.trim();
      await resolveConflict({
        eventId: item.eventId,
        action,
        ...(note ? { note } : {}),
      });
      setNotes((prev) => {
        const next = { ...prev };
        delete next[item.eventId];
        return next;
      });
      setConflictMessage(
        action === 'approve_apply'
          ? 'Evento aprobado y aplicado.'
          : 'Evento descartado.',
      );
      refresh();
      await loadConflicts();
    } catch (err) {
      setConflictMessage(err instanceof Error ? err.message : String(err));
    } finally {
      setConflictBusyId(null);
    }
  }
  return <div className="account-page">
    <div className={`account-card ${tab === 'conflicts' ? 'conflicts-card' : ''}`}>
      <div className="subtabs-bar" role="tablist" aria-label="Administración">
        <button
          type="button"
          role="tab"
          aria-selected={tab === 'accounts'}
          className={`subtab-btn ${tab === 'accounts' ? 'active' : ''}`}
          onClick={() => setTab('accounts')}
        >
          Cuentas
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={tab === 'conflicts'}
          className={`subtab-btn ${tab === 'conflicts' ? 'active' : ''}`}
          onClick={() => setTab('conflicts')}
        >
          En revisión
        </button>
      </div>
      {tab === 'accounts' ? (
        <form className="account-form" onSubmit={save}>
          <h2>Cuentas de todas las sucursales</h2>
          {reviews.length > 0 && <section>
            <h3>Revisión de permisos anteriores</h3>
            <p>Confirma las cuentas Cajero o conserva los permisos personalizados. Historial ya no incluye reimpresión. Configuración administrativa y cuentas requieren todos los permisos.</p>
            {reviews.map(account => <div key={account.id}>
              <strong>{account.username}{account.enabled ? '' : ' (desactivada)'}</strong>
              {account.grants.includes('checkout') && account.grants.includes('layaways')
                && account.grants.every(g => g === 'checkout' || g === 'layaways') &&
                <button type="button" disabled={busy} onClick={() => void review(account, true)}>Confirmar Cajero</button>}
              <button type="button" disabled={busy} onClick={() => void review(account, false)}>Conservar personalizada</button>
            </div>)}
          </section>}
          <label>Cuenta
            <select value={form.id} autoFocus onChange={e => {
              setForm(list.find(a => a.id === e.target.value) ?? empty);
              setPassword(''); setMessage('');
            }}>
              <option value="">Crear cuenta</option>
              {list.map(a => <option key={a.id} value={a.id}>{a.username}{a.enabled ? '' : ' (desactivada)'}</option>)}
            </select>
          </label>
          <label>Usuario<input required value={form.username} onChange={e => setForm({...form, username:e.target.value})}/></label>
          <label>{form.id ? 'Contraseña nueva (opcional)' : 'Contraseña'}
            <input type="password" autoComplete="new-password" required={!form.id} value={password} onChange={e => setPassword(e.target.value)}/>
          </label>
          <label><input type="checkbox" checked={form.enabled} onChange={e => setForm({...form, enabled:e.target.checked})}/> Cuenta activa</label>
          <div>
            <button type="button" className="btn" onClick={() => setForm({...form, grants:routine})}>Cajero</button>
            <button type="button" className="btn" onClick={() => setForm({...form, grants:all})}>Administrador</button>
          </div>
          <fieldset className="grant-grid"><legend>Permisos</legend>
            {all.map(g => <label key={g}><input type="checkbox" checked={form.grants.includes(g)}
              onChange={e => setForm({...form, grants:e.target.checked ? [...form.grants,g] : form.grants.filter(v => v !== g)})}/> {labels[g]}</label>)}
          </fieldset>
          {message && <div role="status">{message}</div>}
          <div className="row">
            <button type="submit" className="btn btn-primary" disabled={busy}>Guardar cuenta</button>
            <button type="button" className="btn" disabled={busy} onClick={close}>Volver</button>
          </div>
        </form>
      ) : (
        <div className="conflicts-panel">
          <div className="panel-header">
            <h2>Eventos en revisión</h2>
            <button
              type="button"
              className="btn"
              disabled={conflictsLoading || conflictBusyId !== null}
              onClick={() => void loadConflicts()}
            >
              {conflictsLoading ? 'Cargando...' : 'Actualizar'}
            </button>
          </div>
          {conflictMessage && <div role="status" className="notice-success">{conflictMessage}</div>}
          <div className="pos-table-wrap conflicts-table-wrap">
            <table className="pos-table">
              <thead>
                <tr>
                  <th>Evento</th>
                  <th>Sucursal</th>
                  <th>Usuario</th>
                  <th>Tipo</th>
                  <th>Motivo</th>
                  <th>Fecha</th>
                  <th>Nota</th>
                  <th>Acciones</th>
                </tr>
              </thead>
              <tbody>
                {conflictsLoading && conflicts.length === 0 ? (
                  <tr><td colSpan={8} style={{ textAlign: 'center', padding: 16 }}>Cargando eventos...</td></tr>
                ) : conflicts.length === 0 ? (
                  <tr><td colSpan={8} style={{ textAlign: 'center', padding: 16, color: 'var(--text-muted)' }}>No hay eventos en revisión.</td></tr>
                ) : (
                  conflicts.map((item) => {
                    const rowBusy = conflictBusyId === item.eventId;
                    return (
                      <tr key={item.eventId}>
                        <td style={{ fontFamily: 'monospace', fontSize: 'calc(11px * var(--pos-text-scale, 1))' }}>{item.eventId}</td>
                        <td>{item.storeId ?? '—'}</td>
                        <td>{item.actorId ?? '—'}</td>
                        <td>{item.eventType ?? '—'}</td>
                        <td>{item.reason}</td>
                        <td style={{ whiteSpace: 'nowrap', fontSize: 'calc(11px * var(--pos-text-scale, 1))' }}>{item.occurredAt ?? '—'}</td>
                        <td>
                          <input
                            type="text"
                            aria-label={`Nota para ${item.eventId}`}
                            value={notes[item.eventId] ?? ''}
                            placeholder="Opcional"
                            disabled={rowBusy}
                            onChange={(e) => setNotes((prev) => ({ ...prev, [item.eventId]: e.target.value }))}
                          />
                        </td>
                        <td>
                          <div className="row">
                            <button
                              type="button"
                              className="btn btn-primary"
                              disabled={conflictBusyId !== null}
                              onClick={() => void handleResolve(item, 'approve_apply')}
                            >
                              Aprobar y aplicar
                            </button>
                            <button
                              type="button"
                              className="btn btn-danger"
                              disabled={conflictBusyId !== null}
                              onClick={() => void handleResolve(item, 'dismiss')}
                            >
                              Descartar
                            </button>
                          </div>
                        </td>
                      </tr>
                    );
                  })
                )}
              </tbody>
            </table>
          </div>
          <div className="row">
            <button type="button" className="btn" disabled={conflictBusyId !== null} onClick={close}>Volver</button>
          </div>
        </div>
      )}
    </div>
  </div>;
}
