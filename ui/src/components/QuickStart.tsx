import { AppIcon } from './AppIcon';

type Props = {
  available: boolean;
  t: (fr: string, en: string) => string;
  configure: () => void;
};

/** First run only: shown while no output is configured. */
export function QuickStart({ available, t, configure }: Props) {
  return <section className="quick-start" aria-labelledby="quick-start-title">
    <span className="quick-start-mark"><AppIcon name="setup" size={22}/></span>
    <div className="quick-start-body">
      <h2 id="quick-start-title">{available ? t('Votre régie commence ici', 'Your studio starts here') : t('Connexion au moteur…', 'Connecting to the engine…')}</h2>
      <p>{t('Ajoutez une destination, reliez OBS ou Streamlabs, puis pilotez le délai ici.', 'Add an output, connect OBS or Streamlabs, then control the delay here.')}</p>
    </div>
    <button className="button primary" disabled={!available} onClick={configure}>{t('Configurer ma destination', 'Set up my output')}<AppIcon name="arrow" size={16}/></button>
  </section>;
}
