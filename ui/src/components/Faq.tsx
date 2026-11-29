import { useId, useMemo, useState } from 'react';
import { AnimatePresence, motion, useReducedMotion } from 'motion/react';
import { AppIcon as Icon } from './AppIcon';
import { motionTokens } from '../motion';
import type { Language } from '../types';
import './Faq.css';

type Translate = (fr: string, en: string) => string;
type Page = 'dashboard' | 'routes' | 'overlay' | 'streamdeck' | 'setup' | 'help' | 'settings';
type Theme = 'delay' | 'obs' | 'urgent' | 'multi' | 'deck' | 'install';
type Text = [fr: string, en: string];
type Entry = { id: string; theme: Theme; q: Text; a: Text[]; link?: { page: Page; tab?: string; label: Text } };

const themes: { id: Theme; label: Text }[] = [
  { id: 'delay', label: ['Délai', 'Delay'] },
  { id: 'urgent', label: ['Direct, Couper, Panique', 'Live, Cut, Panic'] },
  { id: 'obs', label: ['OBS et sorties', 'OBS and outputs'] },
  { id: 'multi', label: ['Multi-stream et dock', 'Multi-stream and dock'] },
  { id: 'deck', label: ['Stream Deck', 'Stream Deck'] },
  { id: 'install', label: ['Installation et confidentialité', 'Install and privacy'] },
];

/** Questions a streamer actually asks, answered from what the engine does. */
const entries: Entry[] = [
  { id: 'not-applied', theme: 'delay', q: ['J’ai choisi un délai, mais le délai effectif reste plus bas', 'I picked a delay but the effective delay stays lower'], a: [
    ['La consigne n’est pas le délai. Fiez-vous au DÉLAI EFFECTIF : c’est ce que voient vos spectateurs.', 'The target is not the delay. Trust the EFFECTIVE DELAY: it is what your viewers see.'],
    ['En Instant, s’il manque de l’historique, le délai se prépare d’abord : suivez la barre de préparation. En Overlay, il se construit en direct, autant de secondes que le délai.', 'In Instant, when history is missing the delay is prepared first: watch the preparation bar. In Overlay, it builds up live, as many seconds as the delay.'],
    ['Rien ne bouge ? Vérifiez qu’une sortie est connectée et incluse dans les commandes du groupe.', 'Nothing happens? Check that an output is connected and included in group commands.'],
  ], link: { page: 'dashboard', label: ['Voir le tableau de bord', 'Open the dashboard'] } },
  { id: 'modes', theme: 'delay', q: ['Instant ou Overlay : lequel choisir ?', 'Instant or Overlay: which one?'], a: [
    ['Instant : le délai s’active d’un coup, depuis l’historique déjà enregistré. Vos spectateurs revoient les dernières secondes.', 'Instant: the delay switches on at once, from the history already recorded. Viewers see the last seconds again.'],
    ['Overlay : le direct continue pendant que le délai se construit, et l’overlay prévient votre public. Ensuite, le différé commence.', 'Overlay: live continues while the delay builds up, and the overlay tells your audience. Then the delayed output starts.'],
    ['Changer de mode pendant le stream remet toutes les sorties connectées au direct, d’où les deux clics pour confirmer.', 'Changing mode while streaming returns every connected output to live, hence two clicks to confirm.'],
  ], link: { page: 'overlay', label: ['Régler l’overlay', 'Set up the overlay'] } },
  { id: 'reconnect', theme: 'delay', q: ['OBS a coupé avec un délai actif : pourquoi la plateforme ne reçoit plus rien ?', 'OBS dropped with an active delay: why does the platform receive nothing?'], a: [
    ['Open-Delay ne repart jamais en direct en silence : il reconstruit le délai. Tant que l’historique ne couvre pas le délai, rien n’est envoyé. Avec 30 s, comptez au moins 30 s de coupure.', 'Open-Delay never silently goes back live: it rebuilds the delay. Nothing is sent until the history covers the delay. With 30 s, expect at least a 30 s gap.'],
    ['Pour reprendre tout de suite : Revenir au direct ou Panique.', 'To resume now: Go live or Panic.'],
  ] },
  { id: 'difference', theme: 'urgent', q: ['Revenir au direct, Couper ou Panique : quelle différence ?', 'Go live, Cut or Panic: what is the difference?'], a: [
    ['Revenir au direct : retour en douceur. Le différé continue jusqu’à la prochaine image clé du direct, les secondes en attente sont sautées.', 'Go live: a smooth return. The delayed output runs until the next live keyframe; seconds still waiting are skipped.'],
    ['Couper N s : supprime les N prochaines secondes du différé, arrondies à l’image clé suivante. Vous restez en différé ; en Instant, le délai baisse d’autant.', 'Cut N s: removes the next N seconds of the delayed output, rounded up to the next keyframe. You stay delayed; in Instant, the delay drops by that much.'],
    ['Panique : direct immédiat, rien de ce qui attend n’est diffusé. La sortie attend l’image clé suivante du direct ; si elle n’arrive pas à temps, la sortie peut s’arrêter.', 'Panic: live right now, nothing waiting is broadcast. The output waits for the next live keyframe; if it does not arrive in time, the output can stop.'],
  ], link: { page: 'dashboard', label: ['Voir les commandes', 'See the controls'] } },
  { id: 'two-clicks', theme: 'urgent', q: ['Pourquoi Couper et Panique demandent deux clics ?', 'Why do Cut and Panic take two clicks?'], a: [
    ['Ce sont des actions irréversibles. Le premier clic arme le bouton pendant 4 s, le second confirme ; un double-clic ne compte pas. Échap désarme.', 'They cannot be undone. The first click arms the button for 4 s, the second confirms; a double click does not count. Escape disarms.'],
    ['Raccourcis : dans le dock OBS et l’interface ouverte dans un navigateur, un appui arme et un second confirme. Les raccourcis globaux de l’app de bureau, eux, déclenchent Couper et Panique dès le premier appui : choisissez des touches que vous ne pressez pas par erreur.', 'Shortcuts: in the OBS dock and the interface opened in a browser, one press arms and a second confirms. The desktop app’s global shortcuts run Cut and Panic on the first press: pick keys you will not hit by mistake.'],
  ], link: { page: 'settings', tab: 'shortcuts', label: ['Régler les raccourcis', 'Set up shortcuts'] } },
  { id: 'obs-settings', theme: 'obs', q: ['Quels réglages OBS pour un délai fiable ?', 'Which OBS settings for a reliable delay?'], a: [
    ['Intervalle d’images clés : 2 s (Paramètres → Sortie). Commencez en H.264 / AAC, et sans B-frames si une bascule pose problème.', 'Keyframe interval: 2 s (Settings → Output). Start with H.264 / AAC, and without B-frames if a switch causes trouble.'],
    ['Direct, Couper et Panique se calent sur les images clés : un intervalle long les ralentit, jusqu’à les faire échouer. Le badge « Réglages OBS » d’une sortie signale ce qui dépasse les limites de la plateforme.', 'Live, Cut and Panic wait for keyframes: a long interval slows them down, up to failing. An output’s “OBS settings” badge flags what exceeds the platform limits.'],
  ] },
  { id: 'disconnected', theme: 'obs', q: ['Ma sortie reste « En attente »', 'My output stays “Waiting”'], a: [
    ['Dans OBS, le serveur doit être l’adresse locale d’Open-Delay (rtmp://127.0.0.1:…) et la clé de la plateforme doit rester la vôtre. Puis démarrez le stream.', 'In OBS, the server must be Open-Delay’s local address (rtmp://127.0.0.1:…) and the platform key stays yours. Then start streaming.'],
    ['Une sortie arrêtée ne bloque jamais les autres.', 'A stopped output never blocks the others.'],
  ], link: { page: 'setup', tab: 'assistant', label: ['Copier l’adresse OBS', 'Copy the OBS address'] } },
  { id: 'ports', theme: 'obs', q: ['Le moteur est injoignable ou un port est pris', 'The engine is unreachable or a port is taken'], a: [
    ['Open-Delay choisit des ports libres et ne prend jamais celui d’une autre application. Dans l’app de bureau, « Relancer avec des ports libres » redémarre le moteur.', 'Open-Delay picks free ports and never takes another app’s port. In the desktop app, “Retry with free ports” restarts the engine.'],
    ['Si l’adresse change, recopiez-la dans OBS : la clé de stream ne change pas.', 'If the address changes, paste it into OBS again: the stream key does not change.'],
  ], link: { page: 'settings', tab: 'network', label: ['Réseau et stockage', 'Network & storage'] } },
  { id: 'multistream', theme: 'multi', q: ['Streamer sur plusieurs plateformes à la fois', 'Streaming to several platforms at once'], a: [
    ['Une sortie OBS par destination (Aitum Multistream, par exemple) : Open-Delay ne duplique pas une entrée. Chaque destination a sa propre adresse locale.', 'One OBS output per destination (Aitum Multistream, for example): Open-Delay does not duplicate an input. Each destination has its own local address.'],
    ['Les commandes s’appliquent aux sorties incluses dans le groupe ; une sortie peut en être exclue.', 'Controls apply to the outputs in the group; an output can be left out.'],
  ], link: { page: 'routes', label: ['Gérer les destinations', 'Manage destinations'] } },
  { id: 'dock', theme: 'multi', q: ['Piloter le délai depuis OBS', 'Controlling the delay from OBS'], a: [
    ['Ajoutez le dock : dans OBS, Docks → Docks de navigateur personnalisés, avec l’adresse /dock d’Open-Delay. Il montre le délai effectif, les préréglages, Direct, Couper et Panique.', 'Add the dock: in OBS, Docks → Custom Browser Docks, with Open-Delay’s /dock address. It shows the effective delay, presets, Live, Cut and Panic.'],
    ['Ses raccourcis clavier ne marchent que lorsque le dock a le focus ; les raccourcis globaux viennent de l’app de bureau.', 'Its keyboard shortcuts work only while the dock has focus; global shortcuts come from the desktop app.'],
  ], link: { page: 'setup', tab: 'dock', label: ['Copier l’adresse du dock', 'Copy the dock address'] } },
  { id: 'deck', theme: 'deck', q: ['Installer le plugin Stream Deck', 'Installing the Stream Deck plugin'], a: [
    ['Téléchargez le plugin, ouvrez le fichier .streamDeckPlugin et acceptez. Démarrez Open-Delay avant : le plugin le trouve seul, sans port ni clé à saisir.', 'Download the plugin, open the .streamDeckPlugin file and accept. Start Open-Delay first: the plugin finds it on its own, no port or key to type.'],
    ['Sur une touche, « ... » veut dire session en cours d’ouverture, ERR moteur injoignable, OFF aucune sortie connectée.', 'On a key, “...” means the session is opening, ERR engine unreachable, OFF no connected output.'],
  ], link: { page: 'streamdeck', label: ['Page Stream Deck', 'Stream Deck page'] } },
  { id: 'key', theme: 'install', q: ['Ma clé de stream est-elle en sécurité ?', 'Is my stream key safe?'], a: [
    ['La clé de stream de la plateforme reste dans OBS ou Streamlabs : Open-Delay ne demande que le serveur et ne l’enregistre jamais.', 'The platform’s stream key stays in OBS or Streamlabs: Open-Delay only asks for the server and never stores it.'],
    ['La configuration contient en revanche le secret réseau local (LAN), qui protège les adresses d’envoi depuis un autre PC. Ne partagez pas config.json tel quel : pour demander de l’aide, envoyez les journaux, ou retirez ce secret avant.', 'The settings file does hold the local network (LAN) secret, which protects the publish addresses used from another PC. Do not share config.json as is: to ask for help, send the logs, or remove that secret first.'],
    ['Le contrôle n’écoute que sur ce PC, et chaque commande exige un jeton de session.', 'Control only listens on this PC, and every command needs a session token.'],
  ] },
  { id: 'smartscreen', theme: 'install', q: ['Windows SmartScreen bloque l’installation', 'Windows SmartScreen blocks the installer'], a: [
    ['L’installateur n’a pas encore de certificat d’éditeur. Comparez son empreinte SHA-256 avec SHA256SUMS.txt de la release GitHub, puis Informations complémentaires → Exécuter quand même.', 'The installer has no publisher certificate yet. Compare its SHA-256 hash with SHA256SUMS.txt from the GitHub release, then More info → Run anyway.'],
    ['Un installateur venu d’ailleurs que les releases officielles : ne l’exécutez pas.', 'An installer from anywhere but the official releases: do not run it.'],
  ] },
  { id: 'updates', theme: 'install', q: ['Comment mettre à jour Open-Delay ?', 'How do I update Open-Delay?'], a: [
    ['L’app cherche une mise à jour à son démarrage ; installez-la depuis Paramètres › Mises à jour. Chaque paquet est vérifié avec une clé publique intégrée.', 'The app looks for an update when it starts; install it from Settings › Updates. Every package is checked against a built-in public key.'],
    ['L’installation est refusée tant qu’une sortie diffuse : jamais en plein stream.', 'Installing is refused while an output is streaming: never mid-stream.'],
  ], link: { page: 'settings', tab: 'updates', label: ['Mises à jour', 'Updates'] } },
];

/** Lower case without accents, so "cle" finds "clé". */
const fold = (value: string) => value.normalize('NFD').replace(/[̀-ͯ]/g, '').toLowerCase();

/**
 * Help › Questions: themes on the left, one open answer at a time on the right. The
 * list scrolls inside its own area, so the page never does. Answers open with a short
 * height and fade (opacity only with reduced motion).
 */
export function Faq({ t, lang, navigate }: { t: Translate; lang: Language; navigate: (page: Page, tab?: string) => void }) {
  const [theme, setTheme] = useState<Theme | 'all'>('all');
  const [query, setQuery] = useState('');
  const [open, setOpen] = useState<string | null>(null);
  const reduce = useReducedMotion();
  const base = useId();
  const index = lang === 'fr' ? 0 : 1;
  const words = useMemo(() => fold(query).split(/\s+/).filter(Boolean), [query]);
  const shown = useMemo(() => entries.filter(entry => {
    if (theme !== 'all' && entry.theme !== theme) return false;
    if (!words.length) return true;
    const text = fold([entry.q, ...entry.a].map(text => text[index]).join(' '));
    return words.every(word => text.includes(word));
  }), [theme, words, index]);
  const groups = themes.map(item => ({ ...item, items: shown.filter(entry => entry.theme === item.id) })).filter(group => group.items.length);
  const count = (id: Theme) => entries.filter(entry => entry.theme === id).length;
  // Reduced motion: the height snaps, only the fade stays.
  const reveal = (duration: number) => ({ height: { duration: reduce ? 0 : duration, ease: motionTokens.easing.smooth }, opacity: { duration, ease: motionTokens.easing.smooth } });
  return <div className="faq">
    <div className="faq-rail">
      <label className="faq-search"><Icon name="search" size={15}/><span className="sr-only">{t('Rechercher dans les questions', 'Search the questions')}</span><input type="search" value={query} placeholder={t('Rechercher…', 'Search…')} onChange={event => setQuery(event.target.value)}/></label>
      <div className="faq-themes" role="group" aria-label={t('Thèmes', 'Topics')}>
        <button type="button" aria-pressed={theme === 'all'} onClick={() => setTheme('all')}><span>{t('Toutes les questions', 'All questions')}</span><small>{entries.length}</small></button>
        {themes.map(item => <button key={item.id} type="button" aria-pressed={theme === item.id} onClick={() => setTheme(item.id)}><span>{item.label[index]}</span><small>{count(item.id)}</small></button>)}
      </div>
    </div>
    <div className="faq-list">
      <p className="sr-only" role="status">{words.length ? t(`${shown.length} question(s) trouvée(s)`, `${shown.length} question(s) found`) : ''}</p>
      {!groups.length && <p className="faq-empty">{t('Aucune question ne correspond. Essayez « image clé » ou « clé de stream ».', 'No question matches. Try “keyframe” or “stream key”.')}</p>}
      {groups.map(group => <section key={group.id} className="faq-group" aria-labelledby={`${base}-${group.id}`}>
        <h2 id={`${base}-${group.id}`}>{group.label[index]}</h2>
        {group.items.map(entry => {
          const expanded = open === entry.id;
          const ids = { button: `${base}-${entry.id}-q`, panel: `${base}-${entry.id}-a` };
          return <div key={entry.id} className={`faq-item ${expanded ? 'open' : ''}`}>
            <h3><button type="button" id={ids.button} aria-expanded={expanded} aria-controls={expanded ? ids.panel : undefined} onClick={() => setOpen(expanded ? null : entry.id)}><span>{entry.q[index]}</span><Icon name="chevron" size={16}/></button></h3>
            <AnimatePresence initial={false}>
              {expanded && <motion.div key="answer" id={ids.panel} role="region" aria-labelledby={ids.button} className="faq-answer" initial={{ height: 0, opacity: 0 }} animate={{ height: 'auto', opacity: 1, transition: reveal(motionTokens.duration.base) }} exit={{ height: 0, opacity: 0, transition: reveal(motionTokens.duration.fast) }}>
                <div className="faq-answer-inner">
                  {entry.a.map((paragraph, at) => <p key={at}>{paragraph[index]}</p>)}
                  {entry.link && <button type="button" className="text-button faq-link" onClick={() => navigate(entry.link!.page, entry.link!.tab)}>{entry.link.label[index]}<Icon name="arrow" size={14}/></button>}
                </div>
              </motion.div>}
            </AnimatePresence>
          </div>;
        })}
      </section>)}
    </div>
  </div>;
}
