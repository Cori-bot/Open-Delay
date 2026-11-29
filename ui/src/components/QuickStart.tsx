import { AppIcon } from './AppIcon';
import { BrandMark } from './Brand';

type Props = {
  available: boolean;
  t: (fr: string, en: string) => string;
  configure: () => void;
};

/** First run only: shown while no output is configured. */
export function QuickStart({ available, t, configure }: Props) {
  return <section className="quick-start" aria-labelledby="quick-start-title">
    <span className="quick-start-mark"><BrandMark size={22}/></span>
    <div className="quick-start-body">
      <h2 id="quick-start-title">{available ? t('Votre régie commence ici', 'Your studio starts here') : t('Connexion au moteur…', 'Connecting to the engine…')}</h2>
      <p>{t('L’assistant ajoute votre destination et relie OBS ou Streamlabs. Vous pilotez ensuite le délai ici.', 'The assistant adds your output and connects OBS or Streamlabs. Then you control the delay here.')}</p>
    </div>
    <button className="button primary" disabled={!available} onClick={configure}>{t('Ouvrir l’assistant', 'Open the setup assistant')}<AppIcon name="arrow" size={16}/></button>
  </section>;
}
