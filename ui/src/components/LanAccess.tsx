import { useCallback, useEffect, useRef, useState } from 'react';
import { api } from '../api';
import { describeError } from '../engineLogic';
import type { LanInfo } from '../types';
import { AppIcon as Icon } from './AppIcon';
import { Modal as Dialog } from './Modal';
import { SelectField } from './SelectField';
import { notify } from './Notifications';
import './LanAccess.css';

type Translate = (fr: string, en: string) => string;

/**
 * LAN ingest addresses (C-6). Read only while `lan_ingest` is saved as on;
 * `key` changes (routes, port, instance) trigger a new read.
 */
export function useLan(wanted: boolean, key: string) {
  const [info, setInfo] = useState<LanInfo | null>(null);
  const [failed, setFailed] = useState(false);
  const request = useRef(0);
  const load = useCallback(async () => {
    const id = ++request.current;
    try {
      const next = await api.lan();
      if (id === request.current) { setInfo(next); setFailed(false); }
    } catch {
      if (id === request.current) setFailed(true);
    }
  }, []);
  useEffect(() => {
    // UR5: addresses read before LAN input was turned off are never shown again.
    if (!wanted) { request.current++; setInfo(null); setFailed(false); return; }
    void load();
  }, [wanted, key, load]);
  /**
   * UR3: a regeneration supersedes every read in flight (they could carry the old
   * secret). If its outcome is unknown, the addresses are read again before rethrowing.
   */
  const regenerate = useCallback(async () => {
    const id = ++request.current;
    try {
      const next = await api.regenerateLan();
      if (id === request.current) { setInfo(next); setFailed(false); }
    } catch (cause) {
      void load();
      throw cause;
    }
  }, [load]);
  return { info: wanted ? info : null, failed: wanted && failed, reload: load, regenerate };
}

/** IP choice, firewall reminder and secret regeneration; per-route URLs are on the cards. */
export function LanPanel({ t, lan, selected, select }: { t: Translate; lan: ReturnType<typeof useLan>; selected: number; select: (index: number) => void }) {
  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const { info } = lan;
  const regenerate = async () => {
    setBusy(true); setError('');
    try {
      await lan.regenerate();
      setConfirm(false);
      notify.success(t('Nouveau secret LAN créé. Copiez les nouvelles adresses dans OBS.', 'New LAN secret created. Copy the new addresses into OBS.'));
    } catch (cause) {
      const problem = describeError(cause);
      setError(`${t(problem.fr, problem.en)} ${t('Résultat incertain : adresses rechargées. Vérifiez l’adresse LAN avant de la copier dans OBS.', 'Uncertain outcome: addresses reloaded. Check the LAN address before copying it into OBS.')}`);
    } finally { setBusy(false); }
  };
  let body;
  if (lan.failed && !info) body = <p className="lan-status" role="status">{t('Adresses réseau local indisponibles.', 'Local network addresses unavailable.')} <button type="button" className="text-button" onClick={() => void lan.reload()}>{t('Réessayer', 'Retry')}</button></p>;
  else if (!info) body = <p className="lan-status" role="status">{t('Lecture des adresses réseau local…', 'Reading local network addresses…')}</p>;
  else if (!info.enabled) body = <p className="lan-status" role="status">{t('Redémarrez le moteur pour ouvrir l’entrée RTMP au réseau local. Les adresses LAN apparaîtront ici.', 'Restart the engine to open RTMP input to the local network. LAN addresses will appear here.')}</p>;
  else if (!info.addresses.length) body = <p className="lan-status warning" role="status">{t('Aucune adresse réseau local trouvée. Reliez cet ordinateur à votre réseau (Ethernet ou Wi-Fi), puis actualisez.', 'No local network address found. Connect this computer to your network (Ethernet or Wi-Fi), then refresh.')} <button type="button" className="text-button" onClick={() => void lan.reload()}>{t('Actualiser', 'Refresh')}</button></p>;
  else body = <>
    {info.addresses.length > 1
      ? <label className="lan-address">{t('Adresse de cet ordinateur', 'This computer’s address')}<SelectField label={t('Adresse de cet ordinateur', 'This computer’s address')} value={String(Math.min(selected, info.addresses.length - 1))} onChange={value => select(Number(value))} options={info.addresses.map((address, index) => ({ value: String(index), label: address.interface ? `${address.ip} · ${address.interface}` : address.ip }))}/><small>{t('Plusieurs réseaux détectés : choisissez celui du PC qui fait tourner OBS.', 'Several networks found: choose the one shared with the PC running OBS.')}</small></label>
      : <p className="lan-status">{t('Adresse de cet ordinateur', 'This computer’s address')} : <strong>{info.addresses[0].ip}</strong>{info.addresses[0].interface ? ` · ${info.addresses[0].interface}` : ''}</p>}
    <p className="lan-status">{t('Dans l’OBS de l’autre PC, utilisez l’adresse LAN de la destination comme serveur. La clé de stream reste inchangée.', 'In OBS on the other PC, use the destination’s LAN address as the server. The stream key stays the same.')}</p>
  </>;
  return <section className="panel lan-panel" aria-labelledby="lan-title">
    <div className="lan-head"><Icon name="lan"/><h2 id="lan-title">{t('OBS sur un autre PC (réseau local)', 'OBS on another PC (local network)')}</h2></div>
    {body}
    {info?.enabled && <p className="lan-status lan-firewall"><Icon name="warn" size={16}/><span>{t('Si Windows le demande, autorisez Open-Delay sur les réseaux privés uniquement. Le réseau doit être de type « Privé » dans Windows.', 'If Windows asks, allow Open-Delay on private networks only. The network must be set to “Private” in Windows.')}</span></p>}
    {info?.enabled && <p className="lan-status lan-firewall lan-cleartext"><Icon name="warn" size={16}/><span>{t('Le flux LAN et son secret circulent en clair : à utiliser uniquement sur un réseau privé de confiance.', 'The LAN stream and its secret travel unencrypted: use them only on a trusted private network.')}</span></p>}
    {info?.enabled && <button type="button" className="button secondary lan-regenerate" onClick={() => { setError(''); setConfirm(true); }}><Icon name="refresh" size={15}/>{t('Régénérer le secret LAN', 'Regenerate the LAN secret')}</button>}
    {confirm && <Dialog title={t('Régénérer le secret LAN ?', 'Regenerate the LAN secret?')} close={() => !busy && setConfirm(false)}>
      <p>{t('Toutes les adresses LAN changent. Les OBS connectés depuis un autre PC seront déconnectés immédiatement et devront utiliser la nouvelle adresse. OBS sur ce PC n’est pas affecté.', 'Every LAN address changes. OBS connected from another PC will be disconnected immediately and must use the new address. OBS on this PC is not affected.')}</p>
      {error && <p role="alert" className="field-error">{error}</p>}
      <div className="dialog-actions"><button type="button" className="button quiet" disabled={busy} onClick={() => setConfirm(false)}>{t('Annuler', 'Cancel')}</button><button type="button" className="button primary" disabled={busy} onClick={() => void regenerate()}>{busy ? t('Régénération…', 'Regenerating…') : t('Régénérer', 'Regenerate')}</button></div>
    </Dialog>}
  </section>;
}
