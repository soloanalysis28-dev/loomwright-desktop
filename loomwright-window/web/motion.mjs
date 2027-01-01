// Loomwright motion system: one console-style language for view switches,
// panels, lists and micro-interactions. Pure helpers are unit-tested in
// motion.test.mjs; DOM helpers use the Web Animations API so finished
// animations clear themselves and rapid clicks cannot leave ghosts.

export const VIEW_ORDER = ['home', 'projects', 'write', 'metrics', 'characters', 'web', 'finalise', 'settings'];
export const MOTION = {
  micro: 150,
  panel: 250,
  viewExit: 100,
  viewEnter: 260,
  staggerStep: 28,
  staggerCap: 12,
  easeSpring: 'cubic-bezier(.22,1.25,.36,1)',
  easeConsole: 'cubic-bezier(.16,1,.3,1)',
  easeExit: 'cubic-bezier(.5,0,.75,0)',
};

// +1 when moving forward through the nav order, -1 when moving back.
export function directionFor(from, to, order = VIEW_ORDER) {
  const a = order.indexOf(from);
  const b = order.indexOf(to);
  if (a === -1 || b === -1 || a === b) return 1;
  return b > a ? 1 : -1;
}

// Stagger delay for the i-th list item, capped so a 200-chapter book
// does not crawl in one row at a time.
export function staggerDelay(index, step = MOTION.staggerStep, cap = MOTION.staggerCap) {
  if (!Number.isFinite(index) || index <= 0) return 0;
  return Math.min(Math.floor(index), cap) * step;
}

export function prefersReducedMotion(win = globalThis) {
  try {
    return !!win.matchMedia?.('(prefers-reduced-motion: reduce)').matches;
  } catch {
    return false;
  }
}

// Quality scaling for modest hardware (T440-class): if frames during view
// transitions consistently miss, the app drops expensive paint (backdrop
// blur, cloud blur, glows) via body.motion-lite instead of feeling laggy.
// Pure decision helper is unit-tested; the monitor samples real frames.
export function shouldUseLiteMotion(frameTimes) {
  const samples = (frameTimes || []).filter((t) => Number.isFinite(t) && t > 0);
  if (samples.length < 12) return false;
  const sorted = [...samples].sort((a, b) => a - b);
  const median = sorted[Math.floor(sorted.length / 2)];
  const slowShare = samples.filter((t) => t > 34).length / samples.length;
  return median > 24 || slowShare > 0.35;
}

let liteMotionDecided = false;
export function monitorTransitionFrames() {
  if (liteMotionDecided || typeof document === 'undefined' || prefersReducedMotion()) return;
  if (document.body.classList.contains('motion-lite')) { liteMotionDecided = true; return; }
  const times = [];
  let last = performance.now();
  let frames = 0;
  const tick = (now) => {
    times.push(now - last);
    last = now;
    frames += 1;
    if (frames < 40) { requestAnimationFrame(tick); return; }
    // Ignore the first frame (click handling) and any tab-switch gaps.
    const usable = times.slice(1).filter((t) => t < 250);
    if (shouldUseLiteMotion(usable)) {
      document.body.classList.add('motion-lite');
      try { localStorage.setItem('loomwright_motion_lite', '1'); } catch { /* private mode */ }
    }
    liteMotionDecided = true;
  };
  requestAnimationFrame(tick);
}

export function restoreLiteMotionPreference() {
  try {
    if (localStorage.getItem('loomwright_motion_lite') === '1') {
      document.body.classList.add('motion-lite');
      liteMotionDecided = true;
    }
  } catch { /* ignore */ }
}

// One consistent inline SVG icon set: 24 grid, 1.8 stroke, round caps/joins.
const ICON_PATHS = {
  sparkle: '<path d="M12 3l1.9 5.6L19.5 10l-5.6 1.9L12 17.5l-1.9-5.6L4.5 10l5.6-1.4z"/><path d="m18.5 15.5.8 2.2 2.2.8-2.2.8-.8 2.2-.8-2.2-2.2-.8 2.2-.8z"/>',
  close: '<path d="M6 6l12 12M18 6L6 18"/>',
  'arrow-right': '<path d="M4 12h15m-6-6 6 6-6 6"/>',
  'arrow-left': '<path d="M20 12H5m6 6-6-6 6-6"/>',
  'arrow-up-right': '<path d="M6 18 18 6M9 6h9v9"/>',
  upload: '<path d="M12 16V4m0 0 4 4m-4-4L8 8"/><path d="M4 16v3a1 1 0 0 0 1 1h14a1 1 0 0 0 1-1v-3"/>',
  sort: '<path d="M8 4v13m0 0-3.5-3.5M8 17l3.5-3.5M16 20V7m0 0 3.5 3.5M16 7l-3.5 3.5"/>',
  rotate: '<path d="M20 11a8 8 0 1 0 1 4"/><path d="M20 4v7h-7"/>',
  indent: '<path d="M10 6h10M10 12h10M10 18h10"/><path d="m4 9 3 3-3 3"/>',
  outdent: '<path d="M10 6h10M10 12h10M10 18h10"/><path d="m7 9-3 3 3 3"/>',
  alert: '<path d="M12 4 2.8 20h18.4z"/><path d="M12 10v4.5M12 17.4h.01"/>',
  minus: '<path d="M5 12h14"/>',
  plus: '<path d="M12 5v14M5 12h14"/>',
};

export function icon(name, className = 'lw-icon') {
  const paths = ICON_PATHS[name];
  if (!paths) return '';
  return `<svg class="${className}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false">${paths}</svg>`;
}

export function iconNames() {
  return Object.keys(ICON_PATHS);
}

function cancelAnimations(el) {
  try {
    el?.getAnimations?.().forEach((animation) => animation.cancel());
  } catch { /* older WebView: nothing to clear */ }
}

// Sequential view switch: the old view leaves fully before the new one
// enters. A token guards rapid clicking — only the latest switch applies,
// and stale animations are cancelled so no ghost view trails behind.
let viewSwitchToken = 0;
export function switchViewWithMotion({ fromEl, toEl, direction = 1, reduced = false, apply }) {
  const token = ++viewSwitchToken;
  cancelAnimations(fromEl);
  cancelAnimations(toEl);
  if (reduced || !fromEl || fromEl === toEl || typeof fromEl.animate !== 'function') {
    apply();
    return Promise.resolve(false);
  }
  fromEl.classList.add('motion-leaving');
  const exit = fromEl.animate(
    [
      { opacity: 1, transform: 'translateX(0) scale(1)' },
      { opacity: 0, transform: `translateX(${-direction * 14}px) scale(.997)` },
    ],
    { duration: MOTION.viewExit, easing: MOTION.easeExit, fill: 'forwards' },
  );
  return exit.finished.catch(() => {}).then(() => {
    fromEl.classList.remove('motion-leaving');
    exit.cancel();
    if (token !== viewSwitchToken) return false; // a newer click won
    apply();
    if (toEl && typeof toEl.animate === 'function') {
      const enter = toEl.animate(
        [
          { opacity: 0, transform: `translateX(${direction * 22}px) scale(.995)` },
          { opacity: 1, transform: 'translateX(0) scale(1)' },
        ],
        { duration: MOTION.viewEnter, easing: MOTION.easeConsole, fill: 'none' },
      );
      enter.finished.catch(() => {}).then(() => enter.cancel());
    }
    return true;
  });
}

// Stagger a list's children in, but only when the list's identity changed.
// Re-renders with the same items (word-count refreshes while typing) keep
// the signature and do not replay the animation.
export function staggerChildren(container, signature) {
  if (!container || !container.children?.length) return false;
  if (signature !== undefined && container.dataset.motionSig === signature) return false;
  if (signature !== undefined) container.dataset.motionSig = signature;
  if (prefersReducedMotion()) return false;
  [...container.children].forEach((child, index) => {
    child.style.setProperty('--motion-i', String(Math.min(index, MOTION.staggerCap)));
  });
  container.classList.remove('motion-stagger');
  // Restart the CSS animation cleanly on the fresh children.
  void container.offsetWidth;
  container.classList.add('motion-stagger');
  clearTimeout(container._motionStaggerTimer);
  container._motionStaggerTimer = setTimeout(() => {
    container.classList.remove('motion-stagger');
    [...container.children].forEach((child) => child.style.removeProperty('--motion-i'));
  }, MOTION.viewEnter + MOTION.staggerCap * MOTION.staggerStep + 80);
  return true;
}

// Sliding selected indicator for the main nav (console focus feel).
// Position/size move by transform only; the bar itself never reflows layout.
export function initNavIndicator(nav) {
  if (!nav || typeof document === 'undefined') return () => {};
  let indicator = nav.querySelector('.nav-indicator');
  if (!indicator) {
    indicator = document.createElement('span');
    indicator.className = 'nav-indicator';
    indicator.setAttribute('aria-hidden', 'true');
    nav.appendChild(indicator);
  }
  let placed = false;
  const update = () => {
    const tab = nav.querySelector('.tab.active');
    if (!tab) { indicator.style.opacity = '0'; return; }
    const side = document.body.classList.contains('nav-side-mounted');
    indicator.classList.toggle('nav-indicator-side', side);
    if (side) {
      indicator.style.transform = `translateY(${tab.offsetTop}px) scaleY(${Math.max(tab.offsetHeight, 1) / 100})`;
    } else {
      indicator.style.transform = `translateX(${tab.offsetLeft}px) scaleX(${Math.max(tab.offsetWidth, 1) / 100})`;
    }
    indicator.style.opacity = '1';
    if (!placed) {
      placed = true;
      requestAnimationFrame(() => indicator.classList.add('nav-indicator-ready'));
    }
  };
  window.addEventListener('resize', update, { passive: true });
  nav.addEventListener('scroll', update, { passive: true });
  new MutationObserver(update).observe(document.body, { attributes: true, attributeFilter: ['class'] });
  requestAnimationFrame(update);
  return update;
}

// Animate a dialog/backdrop out, then hide it. Base state stays the final
// state, hit-testing stops immediately, and a reopen mid-exit cancels cleanly.
export function closeWithMotion(el, hide) {
  if (!el || el.hidden) { hide?.(); return; }
  if (prefersReducedMotion() || typeof el.animate !== 'function') { hide?.(); return; }
  cancelAnimations(el);
  el.classList.add('motion-closing');
  const dialog = el.querySelector?.('.confirm-dialog,.character-sheet,.veritas-dialog') || el;
  const fade = el.animate([{ opacity: 1 }, { opacity: 0 }], { duration: 160, easing: MOTION.easeExit, fill: 'forwards' });
  const sink = dialog !== el
    ? dialog.animate(
      [{ opacity: 1, transform: 'translateY(0) scale(1)' }, { opacity: 0, transform: 'translateY(10px) scale(.98)' }],
      { duration: 160, easing: MOTION.easeExit, fill: 'forwards' },
    )
    : null;
  Promise.allSettled([fade.finished, sink?.finished].filter(Boolean)).then(() => {
    el.classList.remove('motion-closing');
    fade.cancel();
    sink?.cancel();
    hide?.();
  });
}
