// Piko website: nav, the live demos, scroll motion (GSAP + ScrollTrigger + SplitText), the dock,
// the carousel and the latest release's details. Without GSAP, or with reduced motion, the
// pages stay static and complete.

// Where releases are published. Must be a public repository for visitors to download.
const REPO = 'raphael0002/Piko';

const root = document.documentElement;
const reduce = matchMedia('(prefers-reduced-motion: reduce)').matches;
const G = !reduce && window.gsap ? window.gsap : null;
const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => [...r.querySelectorAll(s)];
if (G) G.registerPlugin(...[window.ScrollTrigger, window.SplitText].filter(Boolean));
const ST = G && window.ScrollTrigger;

/* ---------- nav ---------- */
const nav = $('.nav');
const onScroll = () => nav.classList.toggle('scrolled', scrollY > 4);
addEventListener('scroll', onScroll, { passive: true });
onScroll();
const menuBtn = $('.menu-btn');
const setMenu = (open) => { nav.classList.toggle('open', open); menuBtn.setAttribute('aria-expanded', open); };
menuBtn?.addEventListener('click', () => setMenu(!nav.classList.contains('open')));
$$('.sheet a').forEach((a) => a.addEventListener('click', () => setMenu(false)));
addEventListener('keydown', (e) => { if (e.key === 'Escape' && nav.classList.contains('open')) { setMenu(false); menuBtn.focus(); } });

/* ---------- demos: play while on screen, unless the visitor paused them ---------- */
// Each [data-demo] keeps a list of timelines; the pause button and visibility drive them all.
function demo(el, ...tls) {
  el._tls = (el._tls || []).concat(tls);
  const sync = () => {
    const run = el._seen && !el._paused;
    el._tls.forEach((t) => (run ? t.play() : t.pause()));
    $('svg.wires', el)?.[run ? 'unpauseAnimations' : 'pauseAnimations']?.();
  };
  el._sync = sync;
  if (!el._watch) {
    el._watch = ST.create({ trigger: el, start: 'top bottom', end: 'bottom top', onToggle: (s) => { el._seen = s.isActive; sync(); } });
  }
  sync();
}
$$('[data-demo] .pause:not([data-video])').forEach((b) => b.addEventListener('click', () => {
  const el = b.closest('[data-demo]');
  el._paused = !el._paused;
  b.setAttribute('aria-pressed', el._paused);
  b.setAttribute('aria-label', el._paused ? 'Play animation' : 'Pause animation');
  el._sync?.();
}));
if (!G) $$('.pause:not([data-video])').forEach((b) => { b.hidden = true; });

/* ---------- scroll motion ---------- */
if (G) {
  const out = 'power3.out';

  // Headings rise line by line out of a mask.
  $$('[data-split]').forEach((el) => {
    const hero = !!el.closest('.hero, .page-hero');
    SplitText.create(el, {
      type: 'lines', mask: 'lines', linesClass: 'split-line', autoSplit: true,
      onSplit: (self) => G.from(self.lines, {
        yPercent: 110, duration: hero ? 1.1 : 0.9, ease: 'expo.out', stagger: 0.09, delay: hero ? 0.1 : 0,
        scrollTrigger: hero ? undefined : { trigger: el, start: 'top 88%', once: true },
      }),
    });
  });

  // Hero copy, buttons and the frame follow the headline in.
  G.from('[data-anim="hero"]', { y: 18, autoAlpha: 0, duration: 0.9, ease: out, stagger: 0.08, delay: 0.35 });
  $$('[data-anim="frame"]').forEach((el) => {
    const top = !!el.closest('.hero, .page-hero');
    G.from(el, { y: top ? 70 : 60, scale: 0.96, autoAlpha: 0, duration: 1.4, ease: 'expo.out', delay: top ? 0.55 : 0, scrollTrigger: top ? undefined : { trigger: el, start: 'top 88%', once: true } });
  });

  $$('[data-anim="up"]').forEach((el) => G.from(el, { y: 40, autoAlpha: 0, duration: 0.9, ease: out, scrollTrigger: { trigger: el, start: 'top 90%', once: true } }));
  $$('[data-anim="stagger"]').forEach((el) => G.from(el.children, { y: 30, autoAlpha: 0, duration: 0.8, ease: out, stagger: 0.07, scrollTrigger: { trigger: el, start: 'top 90%', once: true } }));
  G.from('.story', { x: 80, autoAlpha: 0, duration: 1, ease: 'expo.out', stagger: 0.07, scrollTrigger: { trigger: '.rail', start: 'top 85%', once: true } });

  // Painted backgrounds drift against the scroll.
  $$('[data-speed]').forEach((p) => G.fromTo(p, { yPercent: -4 }, { yPercent: 6, ease: 'none', scrollTrigger: { trigger: p.parentElement, start: 'top bottom', end: 'bottom top', scrub: true } }));

  // Numbers count up once.
  $$('[data-count]').forEach((b) => {
    const to = +b.dataset.count; const dec = +(b.dataset.dec || 0); const suf = b.dataset.suffix || ''; const o = { v: 0 };
    G.to(o, { v: to, duration: 1.6, ease: 'power2.out', scrollTrigger: { trigger: b, start: 'top 92%', once: true }, onUpdate: () => { b.textContent = o.v.toFixed(dec) + suf; } });
  });

  root.classList.add('ready');
}

/* ---------- hero: a real recording; plays while on screen, never with reduced motion ---------- */
const vid = $('.hero-video');
if (vid) {
  const btn = $('.pause', vid.parentElement);
  let paused = reduce; let seen = true;
  if (reduce) vid.removeAttribute('autoplay');
  const sync = () => {
    if (seen && !paused) vid.play().catch(() => {}); else vid.pause();
    btn.setAttribute('aria-pressed', paused);
    btn.setAttribute('aria-label', paused ? 'Play video' : 'Pause video');
  };
  btn.addEventListener('click', () => { paused = !paused; sync(); });
  new IntersectionObserver(([e]) => { seen = e.isIntersecting; sync(); }).observe(vid);
  sync();
}

/* ---------- surfaces: click a part of the real desktop to zoom into it ---------- */
const surf = $('.surfaces');
if (surf) {
  const shot = $('.desk-shot', surf);
  const zoom = $('[data-desk]', surf);
  // The desktop leans toward the part you picked while its close-up rises over it.
  const O = { bar: '90% 0', notch: '50% 0', dock: '50% 100%' };
  const details = $$('[data-detail]', surf);
  const tabs = $$('[role="tab"]', surf);
  const items = $$('.lg-item', surf);
  const go = (k) => {
    if (O[k]) zoom.style.transformOrigin = O[k];
    zoom.style.transform = k === 'all' ? '' : 'scale(1.08)';
    details.forEach((d) => d.classList.toggle('on', d.dataset.detail === k));
    shot.classList.toggle('zoomed', k !== 'all');
    tabs.forEach((t) => t.setAttribute('aria-selected', t.dataset.zoom === k));
    items.forEach((t) => t.classList.toggle('on', t.dataset.zoom === k));
  };
  $$('[data-zoom], [data-pin]', surf).forEach((b) => b.addEventListener('click', (e) => { e.stopPropagation(); go(b.dataset.zoom || b.dataset.pin); }));
  shot.addEventListener('click', () => shot.classList.contains('zoomed') && go('all'));
  addEventListener('keydown', (e) => { if (e.key === 'Escape' && shot.classList.contains('zoomed')) go('all'); });
  const zones = $$('.zone', surf);
  items.forEach((t) => {
    const z = zones.find((x) => x.dataset.pin === t.dataset.zoom);
    t.addEventListener('pointerenter', () => z.classList.add('hot'));
    t.addEventListener('pointerleave', () => z.classList.remove('hot'));
  });
}

/* ---------- tour: scroll through five real screenshots ---------- */
const tour = $('[data-demo="tour"]');
if (tour) {
  const steps = $$('.step', tour);
  const states = $$('.state', tour);
  const cap = $('[data-cap]', tour);
  const dots = $$('[data-idx] i', tour);
  let cur = 0;
  const set = (i) => {
    if (i === cur) return;
    cur = i;
    steps.forEach((s, k) => { s.classList.toggle('on', k === i); s.setAttribute('aria-pressed', k === i); });
    dots.forEach((d, k) => d.classList.toggle('on', k === i));
    cap.textContent = $('h3', steps[i]).firstChild.nextSibling.textContent;
    if (!G) { states.forEach((s, k) => { s.style.opacity = k === i ? 1 : 0; }); return; }
    // Fast scrolling can switch twice inside one fade: settle every other state, not just the last.
    G.killTweensOf(states);
    G.to(states.filter((x) => x !== states[i]), { autoAlpha: 0, duration: 0.3, ease: 'power2.in' });
    G.fromTo(states[i], { autoAlpha: 0, scale: 1.03, y: 10 }, { autoAlpha: 1, scale: 1, y: 0, duration: 0.6, ease: 'expo.out' });
  };
  steps.forEach((s, k) => s.setAttribute('aria-pressed', k === 0));

  if (G) {
    const mm = G.matchMedia();
    // Wide screens: pin the stage and let the scroll pick the screenshot.
    mm.add('(min-width: 861px)', () => {
      const n = steps.length;
      const bars = $$('.bar-in', tour);
      const st = ST.create({
        trigger: $('.tour-grid', tour), start: 'center center', end: `+=${n * 520}`, pin: true, anticipatePin: 1,
        onUpdate: (self) => {
          const p = self.progress * n; const i = Math.min(n - 1, Math.floor(p));
          set(i);
          bars.forEach((b, k) => G.set(b, { scaleX: k === i ? p - i : 0 }));
        },
      });
      const go = (i) => scrollTo({ top: st.start + ((i + 0.5) / n) * (st.end - st.start), behavior: 'smooth' });
      steps.forEach((s, k) => { s.onclick = () => go(k); });
      return () => { steps.forEach((s) => { s.onclick = null; }); bars.forEach((b) => G.set(b, { scaleX: 0 })); };
    });
    // Phones and tablets: the stage sticks (CSS) and each step takes over as it scrolls under it.
    mm.add('(max-width: 860px)', () => {
      const sts = steps.map((s, k) => ST.create({ trigger: s, start: 'top 62%', end: 'bottom 62%', onToggle: (self) => self.isActive && set(k) }));
      steps.forEach((s, k) => { s.onclick = () => set(k); });
      return () => { sts.forEach((t) => t.kill()); steps.forEach((s) => { s.onclick = null; }); };
    });
  } else {
    steps.forEach((s, k) => { s.onclick = () => set(k); });
  }
}

/* ---------- hub: sources light up, particles run to the core, the notch card fills ---------- */
const hub = $('[data-demo="hub"]');
if (hub) {
  const box = $('.hub', hub);
  const srcs = $$('.src', hub);
  const groups = $$('.cells', hub);
  const svg = $('svg.wires', box);
  const core = $('.core', box);
  const card = $('.pc', box);
  const at = (el) => { let x = 0, y = 0; for (let e = el; e && e !== box; e = e.offsetParent) { x += e.offsetLeft; y += e.offsetTop; } return { x, y, w: el.offsetWidth, h: el.offsetHeight }; };
  const colour = (s) => $('.lg svg', s).style.color || '#111';
  // Wires from each source to the core and on to the card, with a particle riding each one.
  const wire = () => {
    if (!core.offsetWidth) { svg.innerHTML = ''; return; }
    const c = at(core); const cy = c.y + c.h / 2;
    const ds = srcs.map((s) => { const r = at(s); const x = r.x + r.w; const y = r.y + r.h / 2; const m = (x + c.x) / 2; return `M${x} ${y} C${m} ${y} ${m} ${cy} ${c.x} ${cy}`; });
    const p = at(card);
    ds.push(`M${c.x + c.w} ${cy} L${p.x} ${cy}`);
    svg.setAttribute('viewBox', `0 0 ${box.offsetWidth} ${box.offsetHeight}`);
    svg.innerHTML = ds.map((d, i) => `<path id="w${i}" d="${d}"/>`).join('') + (reduce ? '' : ds.map((d, i) => {
      const fill = i < srcs.length ? colour(srcs[i]) : '#4f6bff';
      return [0, 1].map((k) => `<circle r="3.2" fill="${fill}" opacity="0"><animateMotion dur="2.6s" begin="${(i * 0.37 + k * 1.3).toFixed(2)}s" repeatCount="indefinite" keyPoints="0;1" keyTimes="0;1" calcMode="linear"><mpath href="#w${i}"/></animateMotion><animate attributeName="opacity" values="0;1;1;0" keyTimes="0;.1;.85;1" dur="2.6s" begin="${(i * 0.37 + k * 1.3).toFixed(2)}s" repeatCount="indefinite"/></circle>`).join('');
    }).join(''));
  };
  wire();
  addEventListener('resize', wire);
  document.fonts?.ready.then(wire);

  if (G) {
    const counts = srcs.map((s) => { const el = $('[data-n]', s); return { el, n: +el.dataset.n, rest: el.textContent.replace(/^[\d,]+/, '') }; });
    const fmt = (c, v) => { c.el.textContent = Math.round(v).toLocaleString('en-US') + c.rest; };
    const cells = $$('.cells i', hub);
    const tl = G.timeline({ repeat: -1, repeatDelay: 2.5, paused: true })
      .call(() => { cells.forEach((i) => i.classList.remove('on')); counts.forEach((c) => fmt(c, c.n * 0.9)); });
    srcs.forEach((s, i) => {
      const c = counts[i]; const o = { v: c.n * 0.9 };
      tl.fromTo(s, { boxShadow: '0 0 0 1px rgba(0,0,0,.08)' }, { boxShadow: `0 0 0 2px ${colour(s)}`, duration: 0.3, yoyo: true, repeat: 1, repeatDelay: 0.6 }, 0.4 + i * 0.8)
        .to(o, { v: c.n, duration: 1.2, ease: 'power2.out', onUpdate: () => fmt(c, o.v) }, 0.4 + i * 0.8)
        .call(() => $$('i', groups[+s.dataset.g]).forEach((x, k) => setTimeout(() => x.classList.add('on'), k * 140)), null, 1 + i * 0.8);
    });
    tl.to({}, { duration: 1.5 });
    const blink = G.to($$('[data-eye]', core), { scaleY: 0.1, transformOrigin: '50% 50%', duration: 0.09, yoyo: true, repeat: 1, repeatDelay: 0.05, paused: true });
    const blinks = G.timeline({ repeat: -1, repeatDelay: 2.8, paused: true }).add(blink.play());
    demo(hub, tl, blinks);
  } else {
    $$('.cells i', hub).forEach((i) => i.classList.add('on'));
  }
}

/* ---------- privacy: the rings fill to the real numbers ---------- */
$$('[data-ring]').forEach((c) => {
  const end = 327 * (1 - +c.dataset.ring);
  if (G) G.to(c, { strokeDashoffset: end, duration: 1.8, ease: 'expo.out', scrollTrigger: { trigger: c, start: 'top 90%', once: true } });
  else c.style.strokeDashoffset = end;
});
if (G) {
  G.from('[data-checks] li', { x: -16, autoAlpha: 0, duration: 0.7, ease: 'power3.out', stagger: 0.1, scrollTrigger: { trigger: '[data-checks]', start: 'top 85%', once: true } });
  G.from('[data-checks] .ck', { scale: 0, rotate: -30, duration: 0.6, ease: 'back.out(2.2)', stagger: 0.1, delay: 0.15, scrollTrigger: { trigger: '[data-checks]', start: 'top 85%', once: true } });
}

/* ---------- closing: the three steps join up ---------- */
const how = $('[data-how]');
if (how && G) {
  how.style.setProperty('--p', 0);
  ST.create({ trigger: how, start: 'top 80%', once: true, onEnter: () => how.style.setProperty('--p', 1) });
  G.from($$('li', how), { y: 30, autoAlpha: 0, duration: 0.8, ease: 'power3.out', stagger: 0.15, scrollTrigger: { trigger: how, start: 'top 80%', once: true } });
  G.from($$('.ic', how), { scale: 0.4, duration: 0.7, ease: 'back.out(2)', stagger: 0.15, scrollTrigger: { trigger: how, start: 'top 80%', once: true } });
}
const card = $('.cta-card');
if (card && G) {
  G.from('.cta-icon', { y: 30, rotate: -12, scale: 0.7, autoAlpha: 0, duration: 1, ease: 'back.out(1.8)', scrollTrigger: { trigger: card, start: 'top 75%', once: true } });
}

/* ---------- theme: cross-fade between the real light and dark captures ---------- */
const themer = $('[data-themer]');
if (themer) {
  const looks = Object.fromEntries($$('[data-look]', themer).map((i) => [i.dataset.look, i]));
  const btns = $$('.seg button', themer);
  btns.forEach((b) => b.addEventListener('click', () => {
    if (b.getAttribute('aria-pressed') === 'true') return;
    btns.forEach((x) => x.setAttribute('aria-pressed', x === b));
    const on = looks[b.dataset.theme]; const off = Object.values(looks).find((x) => x !== on);
    on.hidden = false;
    if (!G) { off.hidden = true; return; }
    G.killTweensOf([on, off]);
    G.fromTo(on, { autoAlpha: 0, y: 8 }, { autoAlpha: 1, y: 0, duration: 0.6, ease: 'power3.out' });
    G.to(off, { autoAlpha: 0, duration: 0.5, ease: 'power2.out', onComplete: () => { off.hidden = true; G.set(off, { clearProps: 'all' }); } });
  }));
}

/* ---------- made for: arrows, a progress bar and mouse drag (touch scrolls natively) ---------- */
const rail = $('.rail');
if (rail) {
  const [prev, next] = $$('.made .arrows button');
  const bar = $('.rail-bar i');
  const step = () => $('.story', rail).offsetWidth + 16;
  prev.addEventListener('click', () => rail.scrollBy({ left: -step(), behavior: 'smooth' }));
  next.addEventListener('click', () => rail.scrollBy({ left: step(), behavior: 'smooth' }));
  const upd = () => {
    const max = rail.scrollWidth - rail.clientWidth;
    const seen = rail.clientWidth / rail.scrollWidth;
    prev.disabled = rail.scrollLeft < 4;
    next.disabled = rail.scrollLeft > max - 4;
    bar.style.transform = `scaleX(${seen + (max > 0 ? rail.scrollLeft / max : 1) * (1 - seen)})`;
  };
  rail.addEventListener('scroll', upd, { passive: true });
  addEventListener('resize', upd);
  upd();
  rail.addEventListener('pointerdown', (e) => {
    if (e.pointerType !== 'mouse' || e.button) return;
    const x0 = e.clientX; const s0 = rail.scrollLeft; let moved = false;
    const move = (m) => {
      if (!moved && Math.abs(m.clientX - x0) < 6) return;
      if (!moved) { moved = true; rail.classList.add('drag'); }
      rail.scrollLeft = s0 - (m.clientX - x0);
    };
    const up = () => {
      removeEventListener('pointermove', move); removeEventListener('pointerup', up);
      if (!moved) return;
      rail.classList.remove('drag');
      const w = step(); rail.scrollTo({ left: Math.round(rail.scrollLeft / w) * w, behavior: 'smooth' });
    };
    addEventListener('pointermove', move); addEventListener('pointerup', up);
  });
  rail.addEventListener('keydown', (e) => {
    if (e.key === 'ArrowRight') { e.preventDefault(); next.click(); }
    if (e.key === 'ArrowLeft') { e.preventDefault(); prev.click(); }
  });
}

/* ---------- latest release: version, date, size and SHA-256 (defaults stay if offline) ---------- */
if ($('[data-rel]')) {
  const fill = (k, v) => $$(`[data-rel="${k}"]`).forEach((el) => { el.textContent = v; });
  const mb = (n) => `${(n / 1048576).toFixed(1)} MB`;
  fetch(`https://api.github.com/repos/${REPO}/releases/latest`, { headers: { Accept: 'application/vnd.github+json' } })
    .then((r) => (r.ok ? r.json() : Promise.reject(r.status)))
    .then((rel) => {
      const exe = rel.assets.find((a) => a.name === 'piko.exe');
      const apk = rel.assets.find((a) => a.name === 'piko-companion.apk');
      fill('version', rel.tag_name.replace(/^v/, ''));
      fill('date', new Date(rel.published_at).toLocaleDateString(undefined, { year: 'numeric', month: 'long', day: 'numeric' }));
      if (exe) fill('size', mb(exe.size));
      if (apk) fill('apk-size', mb(apk.size));
      if (exe?.digest?.startsWith('sha256:')) { fill('sha', exe.digest.slice(7)); $('[data-rel-sha]')?.removeAttribute('hidden'); }
    })
    .catch(() => {});
}

// Triggers made before the tour pin sit below it: re-order by position and re-measure.
if (ST) { ST.sort(); ST.refresh(); addEventListener('load', () => ST.refresh()); }
