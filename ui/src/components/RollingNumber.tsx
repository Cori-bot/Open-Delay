import { useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import { motionTokens } from '../motion';

const RISE = '.28em';
// Direction of the last change: +1 the digits come from below (value went up), -1 from above.
const variants = {
  enter: (direction: number) => ({ opacity: 0, y: direction > 0 ? RISE : `-${RISE}`, filter: `blur(${motionTokens.blur.sm}px)` }),
  shown: { opacity: 1, y: '0em', filter: 'blur(0px)', transition: { duration: motionTokens.duration.enter, ease: motionTokens.easing.smooth } },
  leave: (direction: number) => ({ opacity: 0, y: direction > 0 ? `-${RISE}` : RISE, filter: `blur(${motionTokens.blur.sm}px)`, transition: { duration: motionTokens.duration.fast, ease: motionTokens.easing.exit } }),
};

// A readout whose changed digits roll in (the film's word reveal, per digit): only the
// digits that differ move, through a light blur, upwards when the value grows and
// downwards when it shrinks. The first render is static. Reduced motion (MotionConfig
// "user") keeps only the short fade. The text content stays the plain value once settled.
export function RollingNumber({ value, className }: { value: string; className?: string }) {
  const [previous, setPrevious] = useState(value);
  const [direction, setDirection] = useState(1);
  if (value !== previous) {
    setPrevious(value);
    const from = Number(previous), to = Number(value);
    setDirection(Number.isFinite(from) && Number.isFinite(to) && to < from ? -1 : 1);
  }
  const chars = [...value];
  return <span className={`rolling-number ${className ?? ''}`}>
    <AnimatePresence initial={false} mode="popLayout" custom={direction}>
      {chars.map((char, index) => <motion.span key={`${chars.length - index}:${char}`} className="rolling-digit" custom={direction} variants={variants} initial="enter" animate="shown" exit="leave">{char}</motion.span>)}
    </AnimatePresence>
  </span>;
}
