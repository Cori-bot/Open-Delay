'use client';

import { Fragment, useEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { AnimatePresence, motion, useReducedMotion } from 'motion/react';
import { ArrowRight, ArrowLeft, Keyboard, LayoutGrid, Monitor, PanelRight, Radio, Scissors, Zap } from 'lucide-react';
import { Modal } from './Modal';
import { BrandMark } from './Brand';
import { OverlayVisual } from '../OverlayRenderer';
import { defaultOverlay } from '../overlay';
import { motionTokens, reveal, shouldAnimate } from '../motion';
import './WelcomeIntro.css';

type Translate = (fr: string, en: string) => string;
type Visual = { animate: boolean; t: Translate; lang: 'fr' | 'en' };

// Entrance shared by the parts of each visual (film: nodes arriving): a short rise through a light blur, staggered by `order`.
function Enter({ animate, order = 0, className, children }: { animate: boolean; order?: number; className?: string; children: ReactNode }) {
  const motionProps = reveal(order, { stagger: .07, duration: motionTokens.duration.normal });
  return <motion.div className={className} initial={animate ? motionProps.initial : false} animate={motionProps.animate} transition={motionProps.transition}>{children}</motion.div>;
}

// Film title reveal, word by word: each word rises 8 px out of a 6 px blur, 40 ms after the previous one.
function Words({ text, animate }: { text: string; animate: boolean }) {
  const words = text.split(' ');
  return <>{words.map((word, index) => {
    const motionProps = reveal(index, { blur: motionTokens.blur.lg, stagger: .04 });
    return <Fragment key={`${index}-${word}`}>{index > 0 && ' '}<motion.span className="welcome-word" initial={animate ? motionProps.initial : false} animate={motionProps.animate} transition={motionProps.transition}>{word}</motion.span></Fragment>;
  })}</>;
}

/** 1. OBS → Open-Delay (30 s) → platform; a dot travels along each link twice, then stops (under 5 s). */
function FlowVisual({ animate, t }: Visual) {
  const link = (order: number) => <div className="welcome-link">{animate && <motion.i initial={{ left: '0%', opacity: 0 }} animate={{ left: ['0%', '100%'], opacity: [0, 1, 1, 0] }} transition={{ duration: 1.6, ease: 'linear', repeat: 1, delay: order * .8, times: [0, .15, .85, 1] }}/>}</div>;
  return <div className="welcome-flow">
    <Enter animate={animate} className="welcome-node"><Monitor size={18}/><span>OBS</span></Enter>
    {link(0)}
    <Enter animate={animate} order={1} className="welcome-node welcome-node-main"><BrandMark size={22}/><span>Open-Delay</span><strong>30 s</strong></Enter>
    {link(1)}
    <Enter animate={animate} order={2} className="welcome-node"><Radio size={18}/><span>{t('Plateforme', 'Platform')}</span></Enter>
  </div>;
}

/** 2. Timeline of the delayed output: Cut removes a stretch before it airs. */
function CutVisual({ animate, t }: Visual) {
  const blocks = Array.from({ length: 12 }, (_, index) => index);
  return <div className="welcome-cut">
    <Enter animate={animate} className="welcome-timeline">
      <div className="welcome-timeline-labels"><span>{t('Différé', 'Delayed')}</span><span>{t('Direct', 'Live')}</span></div>
      <div className="welcome-blocks">{blocks.map(index => {
        const cut = index >= 6 && index <= 8;
        return <motion.i key={index} className={cut ? 'cut' : ''} initial={false} animate={cut && animate ? { opacity: [1, 1, .25], y: [0, 0, -6] } : undefined} transition={{ duration: 1.4, delay: .5, times: [0, .4, 1] }}/>;
      })}</div>
    </Enter>
    <Enter animate={animate} order={2} className="welcome-cut-actions"><span><Scissors size={14}/>{t('Couper 5 s', 'Cut 5 s')}</span><span><Zap size={14}/>{t('Panique', 'Panic')}</span></Enter>
  </div>;
}

/** 3. The OBS browser source: badge and transition popup, drawn by the real renderer. Shows the
 *  central 1440 × 810 of the 1920 × 1080 screen so both stay readable. */
function OverlayFrame({ animate, lang }: Visual) {
  return <Enter animate={animate} className="welcome-frame">
    <div className="welcome-frame-scene"/>
    <div className="welcome-frame-overlay"><OverlayVisual config={{ ...defaultOverlay, lang, motion: false, position: 'top-center', badgeSize: 'l', popupSize: 'xl' }} state="delayed" delay={30000} popup/></div>
  </Enter>;
}

/** 4. Three ways to control the delay without leaving OBS. */
function ControlVisual({ animate, t }: Visual) {
  const tiles = [{ Icon: PanelRight, label: t('Dock OBS', 'OBS dock') }, { Icon: Keyboard, label: t('Raccourcis', 'Shortcuts') }, { Icon: LayoutGrid, label: 'Stream Deck' }];
  return <div className="welcome-tiles">{tiles.map(({ Icon, label }, index) => <Enter key={label} animate={animate} order={index} className="welcome-tile"><Icon size={22}/><strong>{label}</strong><span>{t('Délai · Couper · Panique', 'Delay · Cut · Panic')}</span></Enter>)}</div>;
}

export function WelcomeIntro({ t, onComplete, onSetup }: { t: Translate; onComplete: () => void; onSetup?: () => void }) {
  const [step, setStep] = useState(0);
  const reduced = useReducedMotion();
  const animate = !reduced && shouldAnimate();
  const heading = useRef<HTMLHeadingElement>(null);
  const previousStep = useRef(step);
  useEffect(() => {
    if (previousStep.current !== step) { heading.current?.focus(); previousStep.current = step; }
  }, [step]);
  const lang = t('fr', 'en') as 'fr' | 'en';
  const slides = [
    { title: t('Retardez votre stream, gardez vos réglages OBS', 'Delay your stream, keep your OBS setup'), detail: t('Open-Delay se place entre OBS et votre plateforme. Pas besoin de ressaisir votre clé : elle reste dans OBS et transite par Open-Delay, sur votre PC, jusqu’à la plateforme. Le délai effectif reste visible.', 'Open-Delay sits between OBS and your platform. No need to re-enter your key: it stays in OBS and passes through Open-Delay, on your PC, to the platform. The effective delay stays visible.'), Visual: FlowVisual },
    { title: t('Coupez une erreur ou revenez au direct', 'Cut a mistake or jump to live'), detail: t('Couper retire les prochaines secondes différées avant leur diffusion. Panique arrête aussitôt le différé et reprend le direct dès que le flux le permet, en quelques secondes au plus.', 'Cut removes the next delayed seconds before they air. Panic stops the delayed stream at once and returns to live as soon as the stream allows, within a few seconds.'), Visual: CutVisual },
    { title: t('Informez vos spectateurs automatiquement', 'Keep viewers informed automatically'), detail: t('Une source Navigateur dans OBS affiche le délai actif et, en mode Overlay, les transitions.', 'A Browser source in OBS shows the active delay and, in Overlay mode, the transitions.'), Visual: OverlayFrame },
    { title: t('Pilotez sans quitter OBS', 'Control it without leaving OBS'), detail: t('Délai, Couper et Panique depuis le dock OBS, vos raccourcis ou le plugin Stream Deck.', 'Delay, Cut and Panic from the OBS dock, your shortcuts or the Stream Deck plugin.'), Visual: ControlVisual },
  ];
  const last = slides.length - 1;
  const slide = slides[step];
  // Film push-in, reversed: the new visual settles from 3 % larger out of a blur; the old one leaves faster.
  const visual = {
    initial: animate ? { opacity: 0, scale: 1.03, filter: `blur(${motionTokens.blur.lg}px)` } : false as const,
    animate: { opacity: 1, scale: 1, filter: 'blur(0px)', transition: { duration: motionTokens.duration.normal, ease: motionTokens.easing.smooth } },
    exit: animate ? { opacity: 0, scale: .985, filter: `blur(${motionTokens.blur.md}px)`, transition: { duration: motionTokens.duration.fast, ease: motionTokens.easing.exit } } : { opacity: 0, transition: { duration: 0 } },
  };
  const detail = reveal(Math.min(slide.title.split(' ').length, 6), { rise: motionTokens.distance.xs, blur: motionTokens.blur.sm, stagger: .04 });

  return <Modal brand closeLabel={t('Fermer', 'Close')} title={t('Bienvenue dans Open-Delay', 'Welcome to Open-Delay')} close={onComplete} footer={<>
        <div className="welcome-navigation">
          <ol aria-label={t('Présentation en quatre écrans', 'Four-screen introduction')}>{slides.map((item, index) => <li key={item.title}><button type="button" aria-label={`${index + 1} / ${slides.length} · ${item.title}`} aria-current={index === step ? 'step' : undefined} onClick={() => setStep(index)}><span/></button></li>)}</ol>
          <div className="welcome-actions">{step > 0 && <button className="button quiet" type="button" aria-label={t('Précédent', 'Back')} onClick={() => setStep(value => value - 1)}><ArrowLeft size={17}/></button>}<button type="button" className="button primary" onClick={() => step === last ? (onSetup ?? onComplete)() : setStep(value => value + 1)}>{step === last ? t('Configurer mon stream', 'Set up my stream') : t('Découvrir la suite', 'Keep exploring')}<ArrowRight size={17}/></button></div>
        </div>
        <button type="button" className="welcome-skip" onClick={onComplete}>{t('Passer la présentation', 'Skip introduction')}</button>
    </>}>
    <div className="welcome-intro">
      <div className="welcome-art" aria-hidden="true">
        <AnimatePresence initial={false} mode="popLayout">
          <motion.div key={step} className="welcome-visual" {...visual}><slide.Visual animate={animate} t={t} lang={lang}/></motion.div>
        </AnimatePresence>
      </div>
      <div className="welcome-story">
        <div key={step}>
          <h2 ref={heading} tabIndex={-1}><Words text={slide.title} animate={animate}/></h2>
          <motion.p className="welcome-description" initial={animate ? detail.initial : false} animate={detail.animate} transition={detail.transition}>{slide.detail}</motion.p>
        </div>
      </div>
    </div>
  </Modal>;
}
