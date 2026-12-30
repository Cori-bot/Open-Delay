import { useState } from 'react';
import { api } from '../api';
import type { RouteMirror, RouteStatus } from '../types';
import { platforms } from '../types';
import { isServerUrl } from '../resources';
import { SelectField } from './SelectField';
import './MirrorsEditor.css';

type Translate = (fr: string, en: string) => string;
export function invalidMirrorIds(mirrors: RouteMirror[]) {
  // Match Route::validate_mirrors: an empty URL is allowed for disabled
  // mirrors, while any supplied URL must still be valid.
  return mirrors.filter(mirror => (mirror.enabled || mirror.upstream_url !== '') && !isServerUrl(mirror.upstream_url)).map(mirror => mirror.id);
}

export function MirrorsEditor({ routeId, mirrors, storedMirrors, status, saved, disabled, invalidIds, t, change, clearInvalid, refresh }: {
  routeId: string;
  mirrors: RouteMirror[];
  storedMirrors: RouteMirror[];
  status?: RouteStatus;
  saved: boolean;
  disabled: boolean;
  invalidIds: string[];
  t: Translate;
  change: (mirrors: RouteMirror[]) => void;
  clearInvalid: (id: string) => void;
  refresh: () => Promise<unknown>;
}) {
  const [keys, setKeys] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState<Record<string, boolean>>({});
  const [keyError, setKeyError] = useState('');
  const [bitrate, setBitrate] = useState(6);
  const replace = (id: string, patch: Partial<RouteMirror>) => change(mirrors.map(mirror => mirror.id === id ? { ...mirror, ...patch } : mirror));
  const replaceKeyScope = (mirror: RouteMirror, patch: Partial<RouteMirror>) => {
    setKeys(current => { const next = { ...current }; delete next[mirror.id]; return next; });
    replace(mirror.id, patch);
  };
  const add = () => {
    if (mirrors.length >= 7) return;
    const id = crypto.randomUUID();
    change([...mirrors, { id, name: `${t('Miroir', 'Mirror')} ${mirrors.length + 1}`, platform: 'custom', upstream_url: '', enabled: true, key_storage: 'credential_manager' }]);
  };
  const remove = (id: string) => {
    const mirror = mirrors.find(item => item.id === id);
    if (mirror) setKeys(current => { const next = { ...current }; delete next[mirror.id]; return next; });
    change(mirrors.filter(mirror => mirror.id !== id));
  };
  const saveKey = async (mirror: RouteMirror) => {
    const key = keys[mirror.id] ?? '';
    if (!key || !saved || busy[mirror.id]) return;
    setBusy(current => ({ ...current, [mirror.id]: true })); setKeyError('');
    try { await api.setMirrorKey(routeId, mirror.id, key); setKeys(current => ({ ...current, [mirror.id]: '' })); await refresh(); }
    catch { setKeyError(t('La clé n’a pas pu être enregistrée.', 'The key could not be saved.')); }
    finally { setBusy(current => { const next = { ...current }; delete next[mirror.id]; return next; }); }
  };
  const deleteKey = async (mirror: RouteMirror) => {
    if (busy[mirror.id]) return;
    setBusy(current => ({ ...current, [mirror.id]: true })); setKeyError('');
    try { await api.deleteMirrorKey(routeId, mirror.id); setKeys(current => ({ ...current, [mirror.id]: '' })); await refresh(); }
    catch { setKeyError(t('La clé n’a pas pu être supprimée.', 'The key could not be removed.')); }
    finally { setBusy(current => { const next = { ...current }; delete next[mirror.id]; return next; }); }
  };
  const stateLabel = (state: string) => ({ disabled: t('Désactivé', 'Disabled'), missing_key: t('Clé requise', 'Key required'), connecting: t('Connexion…', 'Connecting…'), connected: t('Connecté', 'Connected'), retrying: t('Nouvel essai…', 'Retrying…'), error: t('Erreur', 'Error') }[state] ?? state);
  return <section className="mirrors-editor" aria-label={t('Miroirs de diffusion', 'Streaming mirrors')}>
    <div className="mirrors-heading"><div><h3>{t('Miroirs', 'Mirrors')}</h3><p>{t('Jusqu’à 7 destinations supplémentaires, sans transcodage.', 'Up to 7 additional destinations, without transcoding.')}</p></div><button type="button" className="button secondary" disabled={disabled || mirrors.length >= 7} onClick={add}>{t('Ajouter un miroir', 'Add mirror')}</button></div>
    {mirrors.map(mirror => {
      const runtime = status?.mirrors?.find(item => item.id === mirror.id);
      const platform = platforms.find(item => item.id === mirror.platform)?.name ?? mirror.platform;
      const stored = storedMirrors.find(item => item.id === mirror.id);
      const configMatches = !!stored && stored.platform === mirror.platform && stored.upstream_url === mirror.upstream_url && stored.key_storage === mirror.key_storage;
      const canManageKey = saved && configMatches;
      return <div className="mirror-editor-card" key={mirror.id}>
        <div className="mirror-card-heading"><strong>{mirror.name || t('Nouveau miroir', 'New mirror')}</strong><span className={`mirror-state mirror-state-${runtime?.state ?? (mirror.enabled ? 'unknown' : 'disabled')}`}>{runtime ? stateLabel(runtime.state) : mirror.enabled ? t('À configurer', 'Needs setup') : stateLabel('disabled')}</span></div>
        <label>{t('Nom', 'Name')}<input maxLength={64} value={mirror.name} disabled={disabled} onChange={event => replace(mirror.id, { name: event.target.value })}/></label>
        <label>{t('Plateforme', 'Platform')}<SelectField label={t('Plateforme du miroir', 'Mirror platform')} value={mirror.platform} disabled={disabled} onChange={value => replaceKeyScope(mirror, { platform: value })} options={platforms.map(item => ({ value: item.id, label: item.name }))}/></label>
        <label>{t('Serveur de destination', 'Destination server')}<input placeholder="rtmps://server.example/app" value={mirror.upstream_url} aria-invalid={invalidIds.includes(mirror.id) || undefined} aria-describedby={invalidIds.includes(mirror.id) ? `mirror-url-error-${mirror.id}` : undefined} disabled={disabled} onChange={event => { replaceKeyScope(mirror, { upstream_url: event.target.value }); clearInvalid(mirror.id); }}/>{invalidIds.includes(mirror.id) && <small id={`mirror-url-error-${mirror.id}`} className="field-error">{t('Indiquez un serveur RTMP(S) sans identifiants, paramètres ni clé.', 'Enter an RTMP(S) server without credentials, parameters, or a stream key.')}</small>}</label>
        <label>{t('Stockage de la clé', 'Key storage')}<SelectField label={t('Stockage de la clé', 'Key storage')} value={mirror.key_storage} disabled={disabled} onChange={value => replaceKeyScope(mirror, { key_storage: value as RouteMirror['key_storage'] })} options={[{ value: 'credential_manager', label: t('Coffre Windows (par défaut)', 'Windows Credential Manager (default)') }, { value: 'session_only', label: t('Session uniquement (RAM)', 'Session only (RAM)') }]}/></label>
        <label className="mirror-key-label">{t('Clé de stream', 'Stream key')}<input type="password" autoComplete="new-password" spellCheck={false} value={keys[mirror.id] ?? ''} disabled={!canManageKey || disabled || !!busy[mirror.id]} placeholder={runtime?.key_set ? t('Clé enregistrée · saisir pour remplacer', 'Key stored · enter to replace') : t('Saisie masquée', 'Hidden entry')} onChange={event => setKeys(current => ({ ...current, [mirror.id]: event.target.value }))}/></label>
        {!canManageKey && <small>{t('Enregistrez d’abord les changements du miroir pour gérer sa clé.', 'Save mirror changes first to manage its key.')}</small>}
        {canManageKey && <div className="mirror-key-actions"><button type="button" className="button secondary" disabled={!keys[mirror.id] || !!busy[mirror.id]} onClick={() => void saveKey(mirror)}>{t('Enregistrer la clé', 'Save key')}</button>{runtime?.key_set && <button type="button" className="text-button" disabled={!!busy[mirror.id]} onClick={() => void deleteKey(mirror)}>{t('Supprimer la clé', 'Remove key')}</button>}</div>}
        <label className="mirror-enabled"><input type="checkbox" checked={mirror.enabled} disabled={disabled} onChange={event => replace(mirror.id, { enabled: event.target.checked })}/>{t('Miroir activé', 'Mirror enabled')} <span>· {platform}</span></label>
        <button type="button" className="text-button mirror-remove" disabled={disabled} onClick={() => remove(mirror.id)}>{t('Retirer le miroir', 'Remove mirror')}</button>
      </div>;
    })}
    <label className="mirror-rate">{t('Débit de sortie estimé (Mbit/s)', 'Estimated output bitrate (Mbps)')}<input type="number" min="0.1" max="1000" step="0.1" value={bitrate} onChange={event => setBitrate(Number(event.target.value))}/><output>{Number.isFinite(bitrate) && bitrate > 0 ? `${(bitrate * (1 + mirrors.filter(item => item.enabled).length)).toFixed(1)} Mbit/s` : '—'}</output></label>
    <p className="mirror-caution">{t('Estimation : sortie principale + miroirs activés, au débit saisi. La compatibilité Enhanced RTMP dépend de chaque plateforme ; le flux est relayé sans transcodage.', 'Estimate: primary output + enabled mirrors at the entered bitrate. Enhanced RTMP compatibility depends on each platform; the stream is relayed without transcoding.')}</p>
    {keyError && <p role="alert" className="field-error">{keyError}</p>}
  </section>;
}
