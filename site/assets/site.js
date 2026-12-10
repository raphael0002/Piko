// Piko website: scroll reveals, sticky-nav shadow, mobile menu, the animated demos, the
// carousel and the latest release's details. No dependencies.

// Where releases are published. Must be a public repository for visitors to download.
const REPO = 'raphael0002/Piko';

document.documentElement.classList.add('js');
const reduce = matchMedia('(prefers-reduced-motion: reduce)').matches;
const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => [...r.querySelectorAll(s)];

/* nav: hairline once scrolled; the menu sheet on small screens */
const nav = $('.nav');
const onScroll = () => nav.classList.toggle('scrolled', scrollY > 4);
addEventListener('scroll', onScroll, { passive: true });
onScroll();
const menuBtn = $('.menu-btn');
const setMenu = (open) => { nav.classList.toggle('open', open); menuBtn.setAttribute('aria-expanded', open); };
menuBtn?.addEventListener('click', () => setMenu(!nav.classList.contains('open')));
$$('.sheet a').forEach((a) => a.addEventListener('click', () => setMenu(false)));
addEventListener('keydown', (e) => { if (e.key === 'Escape' && nav.classList.contains('open')) { setMenu(false); menuBtn.focus(); } });

/* reveal on scroll, once */
const io = new IntersectionObserver((es) => es.forEach((e) => {
  if (e.isIntersecting) { e.target.classList.add('shown'); io.unobserve(e.target); }
}), { rootMargin: '0px 0px -8% 0px' });
$$('.reveal, .reveal-scale').forEach((el) => io.observe(el));

/* painted backgrounds drift a little against the scroll */
const frames = $$('.frame, .dl-main');
let ticking = false;
function parallax() {
  ticking = false;
  for (const f of frames) {
    const r = f.getBoundingClientRect();
    const p = (r.top + r.height / 2 - innerHeight / 2) / innerHeight;
    f.style.setProperty('--p', Math.max(-1, Math.min(1, p)).toFixed(3));
  }
}
if (!reduce && frames.length) {
  addEventListener('scroll', () => { if (!ticking) { ticking = true; requestAnimationFrame(parallax); } }, { passive: true });
  parallax();
}

/* demos: each [data-demo] replays its steps while on screen and not paused */
function demo(el, steps, period) {
  let timers = [];
  let loop = null;
  const run = () => { timers.forEach(clearTimeout); timers = steps.map(([t, f]) => setTimeout(f, t)); };
  const stop = () => { timers.forEach(clearTimeout); timers = []; clearInterval(loop); loop = null; };
  const start = () => {
    if (loop || reduce || el.classList.contains('paused') || !el.classList.contains('in-view')) return;
    run();
    loop = setInterval(run, period);
  };
  el.demo = { start, stop };
}
const seen = new IntersectionObserver((es) => es.forEach((e) => {
  e.target.classList.toggle('in-view', e.isIntersecting);
  if (e.isIntersecting) e.target.demo?.start(); else e.target.demo?.stop();
}), { threshold: 0.2 });

$$('.pause').forEach((b) => b.addEventListener('click', () => {
  const el = b.closest('[data-demo]');
  const paused = el.classList.toggle('paused');
  b.setAttribute('aria-pressed', paused);
  b.setAttribute('aria-label', paused ? 'Play animation' : 'Pause animation');
  if (paused) el.demo?.stop(); else el.demo?.start();
}));

// Hero: the notch opens on the song, Control Center drops in, a dock app launches.
const hero = $('[data-demo="hero"]');
if (hero) {
  const notch = $('.notch', hero);
  const cc = $('.cc', hero);
  const saver = $('[data-tile="saver"]', cc);
  const vol = $('.track i', cc);
  const app = $('.dock .app[data-launch]', hero);
  demo(hero, [
    [700, () => notch.classList.add('open')],
    [4700, () => notch.classList.remove('open')],
    [5500, () => cc.classList.add('show')],
    [6500, () => saver.classList.toggle('on')],
    [7100, () => { vol.style.transform = `scaleX(${(0.35 + Math.random() * 0.55).toFixed(2)})`; }],
    [9000, () => cc.classList.remove('show')],
    [9400, () => app.classList.add('bounce')],
    [11200, () => app.classList.remove('bounce')],
  ], 12000);
}

// Hub: sources connect one by one and fill their part of the notch.
const hub = $('[data-demo="hub"]');
if (hub) {
  const srcs = $$('.src', hub);
  const groups = $$('.cells', hub);
  const reset = () => { srcs.forEach((s) => s.classList.remove('live')); $$('.cells i', hub).forEach((i) => i.classList.remove('on')); };
  const steps = [[0, reset]];
  srcs.forEach((s, i) => steps.push([500 + i * 700, () => {
    s.classList.add('live');
    $$('i', groups[+s.dataset.g]).forEach((c, k) => setTimeout(() => c.classList.add('on'), k * 120));
  }]));
  demo(hub, steps, 9000);

  // Wires from each source to the core and on to the notch card, from the laid-out positions
  // (offsets ignore the reveal transform, so they're right before the section scales in).
  const box = $('.hub', hub);
  const svg = $('svg.wires', box);
  const core = $('.core', box);
  const card = $('.pc', box);
  const at = (el) => { let x = 0, y = 0; for (let e = el; e && e !== box; e = e.offsetParent) { x += e.offsetLeft; y += e.offsetTop; } return { x, y, w: el.offsetWidth, h: el.offsetHeight }; };
  const wire = () => {
    if (!core.offsetWidth) { svg.innerHTML = ''; return; }
    const c = at(core); const cx = c.x; const cy = c.y + c.h / 2;
    const paths = srcs.map((s) => {
      const r = at(s); const x = r.x + r.w; const y = r.y + r.h / 2; const m = (x + cx) / 2;
      return `M${x} ${y} C${m} ${y} ${m} ${cy} ${cx} ${cy}`;
    });
    const p = at(card);
    svg.setAttribute('viewBox', `0 0 ${box.offsetWidth} ${box.offsetHeight}`);
    svg.innerHTML = [...paths, `M${c.x + c.w} ${cy} L${p.x} ${cy}`].map((d) => `<path d="${d}"/>`).join('')
      + paths.map((d, i) => `<path class="flow" style="animation-delay:${i * 0.5}s" d="${d}"/>`).join('');
  };
  wire();
  addEventListener('resize', wire);
  document.fonts?.ready.then(wire);
}

// Floating features: CSS only; the pause button freezes them.
$$('[data-demo]').forEach((el) => seen.observe(el));

/* carousel arrows */
const rail = $('.rail');
if (rail) {
  const [prev, next] = $$('.arrows button');
  const step = () => ($('.story', rail).offsetWidth + 12) * 2;
  prev.addEventListener('click', () => rail.scrollBy({ left: -step() }));
  next.addEventListener('click', () => rail.scrollBy({ left: step() }));
  const upd = () => {
    prev.disabled = rail.scrollLeft < 4;
    next.disabled = rail.scrollLeft + rail.clientWidth > rail.scrollWidth - 4;
  };
  rail.addEventListener('scroll', upd, { passive: true });
  addEventListener('resize', upd);
  upd();
}

/* latest release: version, date, size and SHA-256 (the page keeps its defaults if offline) */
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
