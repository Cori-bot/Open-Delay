// Motion language of Open-Delay, mirrored in the CSS tokens of studio.css (`--dur-*`,
// `--ease-*`, `--stagger`, `--blur-*`, `--rise`, `--settle`). Keep both in step.
//
// Adapted from the launch film's motion language and scaled down for a tool used all day:
// - entrances use the film's expo-out (1 − 2^(−10x)): they start at full speed and land
//   softly, so nothing waits on them; exits use quart-out and are shorter than entrances;
// - elements arrive through a light blur and a small rise or settle (film: 46 px rise,
//   16 px blur at 1080p; here: a few pixels), staggered by a few tens of milliseconds;
// - no overshoot or bounce: the "landing" of the expo curve is the film's only rebound;
// - live actions (Cut, Panic, Go live, presets) never wait on an animation.
export const motionTokens = {
  // Seconds, as motion/react expects. --dur-instant … --dur-slow in CSS.
  duration: { instant: .1, fast: .15, base: .2, enter: .24, slow: .28, normal: .3, crawl: 1 },
  easing: {
    // Film's eExpo: entrances, sliding highlights. Matches --ease-out-expo.
    smooth: [.16, 1, .3, 1] as const,
    // Film's eOut (quart): exits. Matches --ease-out-quart.
    exit: [.25, 1, .5, 1] as const,
    // Film's eInOut (quart): an element moving from one place to another. Matches --ease-in-out-quart.
    move: [.76, 0, .24, 1] as const,
  },
  // Delay between two items entering together (film: 50–160 ms per word). Matches --stagger.
  stagger: .035,
  distance: { xs: 4, sm: 8, md: 16, lg: 24, xl: 48 },
  // Film: 8–16 px at 1080p. Matches --blur-sm / --blur-md.
  blur: { sm: 2, md: 4, lg: 6 },
  scale: { subtle: .98, settle: .985, press: .97, pop: 1.04, entrance: .96, waveStart: .1 },
};

// Sliding highlight of a segmented control or tab list (SegmentIndicator).
export const indicatorTransition = { type: 'tween' as const, duration: motionTokens.duration.enter, ease: motionTokens.easing.smooth };

// Film word reveal ("texts reveal"), scaled down: rise, unblur and fade in, staggered by `order`.
export function reveal(order = 0, { rise = motionTokens.distance.sm, blur = motionTokens.blur.md, duration = motionTokens.duration.slow, stagger = motionTokens.stagger } = {}) {
  return {
    initial: { opacity: 0, filter: `blur(${blur}px)`, transform: `translateY(${rise}px)` },
    animate: { opacity: 1, filter: 'blur(0px)', transform: 'translateY(0px)' },
    transition: { duration, ease: motionTokens.easing.smooth, delay: order * stagger },
  };
}

export const springs = {
  snappy: { type: 'spring' as const, stiffness: 300, damping: 30 },
  gentle: { type: 'spring' as const, stiffness: 120, damping: 14 },
  bouncy: { type: 'spring' as const, stiffness: 400, damping: 10 },
  instant: { type: 'spring' as const, stiffness: 600, damping: 35 },
  release: { type: 'spring' as const, stiffness: 200, damping: 20, restDelta: .001 },
};
export function shouldAnimate() {
  if (typeof window === 'undefined' || window.matchMedia('(prefers-reduced-motion: reduce)').matches) return false;
  return typeof navigator === 'undefined' || navigator.hardwareConcurrency > 4;
}
