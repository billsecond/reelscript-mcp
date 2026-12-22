// ReelScript in-page library: overlay (cursor, captions, cards, callouts), element finder, page inspector.
// Injected on every new document (top frame only) and re-injected on demand.
(() => {
  if (window.top !== window || window.__rs) return;

  const CURSOR_SVG = '<svg width="30" height="30" viewBox="0 0 30 30" xmlns="http://www.w3.org/2000/svg"><path d="M3 2 L3 24 L9 18.5 L13 27.5 L17 25.8 L13 17 L21 17 Z" fill="#111" stroke="#fff" stroke-width="2" stroke-linejoin="round"/></svg>';
  const CSS = `
    :host{all:initial}
    *{box-sizing:border-box}
    #cur{position:fixed;left:0;top:0;width:30px;height:30px;transform:translate(-100px,-100px);filter:drop-shadow(0 2px 3px rgba(0,0,0,.35));will-change:transform;z-index:9}
    #cur.off{display:none}
    #cur svg{transform-origin:3px 2px;transition:transform .12s ease-out}
    #cur.down svg{transform:scale(.78)}
    .rip{position:fixed;width:30px;height:30px;margin:-15px 0 0 -15px;border-radius:50%;border:4px solid rgba(59,130,246,.95);background:rgba(59,130,246,.22);box-shadow:0 0 0 2px rgba(255,255,255,.75);animation:rip .9s cubic-bezier(.2,.7,.3,1) forwards;z-index:8}
    .rip.two{background:none;box-shadow:none;border-width:3px;animation-delay:.14s;opacity:0}
    .dot{position:fixed;width:12px;height:12px;margin:-6px 0 0 -6px;border-radius:50%;background:rgba(59,130,246,.95);box-shadow:0 0 0 3px rgba(255,255,255,.8);animation:dot .7s ease-out forwards;z-index:8}
    @keyframes rip{0%{transform:scale(.5);opacity:1}100%{transform:scale(3.2);opacity:0}}
    @keyframes dot{0%,45%{opacity:1}100%{opacity:0}}
    #cap{position:fixed;left:50%;bottom:5.5%;transform:translateX(-50%);max-width:82%;text-align:center;opacity:0;transition:opacity .18s;z-index:7}
    #cap.on{opacity:1}
    #cap span{display:inline-block;background:rgba(10,10,12,.82);color:#fff;font:600 24px/1.38 system-ui,-apple-system,"Segoe UI",Roboto,sans-serif;padding:9px 18px;border-radius:10px;white-space:pre-line}
    #title{position:fixed;inset:0;display:flex;align-items:center;justify-content:center;background:radial-gradient(circle at 30% 20%,#1e293b,#0b1120 70%);opacity:0;transition:opacity .45s;z-index:6;text-align:center;padding:6%}
    #title.on{opacity:1}
    #title.on>div{animation:breathe 9s linear infinite alternate}
    @keyframes breathe{from{transform:scale(1)}to{transform:scale(1.045)}}
    #title.on ~ #cur{opacity:0}
    #title h1{margin:0 0 14px;color:#f8fafc;font:700 54px/1.15 system-ui,-apple-system,"Segoe UI",Roboto,sans-serif;letter-spacing:-.5px}
    #title p{margin:0;color:#94a3b8;font:500 26px/1.4 system-ui,-apple-system,"Segoe UI",Roboto,sans-serif}
    #title .bar{width:72px;height:5px;border-radius:3px;background:#3b82f6;margin:0 auto 26px}
    #chap{position:fixed;left:3%;bottom:14%;display:flex;align-items:stretch;opacity:0;transform:translateX(-24px);transition:all .4s;z-index:5}
    #chap.on{opacity:1;transform:none}
    #chap i{width:6px;background:#3b82f6;border-radius:3px 0 0 3px}
    #chap b{background:rgba(10,10,12,.85);color:#fff;font:700 24px/1 system-ui,-apple-system,"Segoe UI",Roboto,sans-serif;padding:14px 20px;border-radius:0 8px 8px 0}
    #spot{position:fixed;border-radius:12px;box-shadow:0 0 0 200vmax rgba(2,6,23,.58);opacity:0;transition:all .45s ease;z-index:2}
    #spot.on{opacity:1}
    #hl{position:fixed;border-radius:10px;border:3px solid #f59e0b;box-shadow:0 0 0 4px rgba(245,158,11,.25),0 0 22px rgba(245,158,11,.55);opacity:0;transition:opacity .25s;z-index:3}
    #hl.on{opacity:1;animation:pulse 1.1s ease-in-out infinite}
    @keyframes pulse{50%{box-shadow:0 0 0 8px rgba(245,158,11,.18),0 0 28px rgba(245,158,11,.7)}}
    #note{position:fixed;max-width:380px;background:#111827;color:#f9fafb;font:500 19px/1.4 system-ui,-apple-system,"Segoe UI",Roboto,sans-serif;padding:12px 16px;border-radius:12px;box-shadow:0 10px 30px rgba(0,0,0,.35);border:1px solid rgba(255,255,255,.08);opacity:0;transform:translateY(6px);transition:all .3s;z-index:4}
    #note.on{opacity:1;transform:none}
    #toast{position:fixed;top:3%;right:2.5%;font:700 20px/1.3 system-ui,-apple-system,"Segoe UI",Roboto,sans-serif;padding:12px 18px;border-radius:10px;color:#fff;opacity:0;transition:opacity .2s;z-index:7;max-width:46%}
    #toast.on{opacity:1}
    #toast.pass{background:rgba(22,163,74,.94)}
    #toast.fail{background:rgba(220,38,38,.96)}
    #toast.info{background:rgba(30,41,59,.94)}
  `;

  const S = { x: -100, y: -100, cursor: true };
  let host = null, root = null, layered = -1;
  const el = {};
  const timers = {};

  function mount() {
    if (host && host.isConnected) return true;
    const parent = document.documentElement;
    if (!parent) return false;
    host = document.createElement('reelscript-overlay');
    host.setAttribute('style', 'all:initial;position:fixed;inset:0;pointer-events:none;z-index:2147483647;display:block;');
    // A popover sits in the top layer, so dialogs and popovers the page opens can't cover captions or the cursor.
    if ('showPopover' in host) host.setAttribute('popover', 'manual');
    root = host.attachShadow({ mode: 'open' });
    root.innerHTML = `<style>${CSS}</style><div id="spot"></div><div id="hl"></div><div id="note"></div>` +
      `<div id="title"><div><div class="bar"></div><h1></h1><p></p></div></div><div id="chap"><i></i><b></b></div>` +
      `<div id="toast"></div><div id="cap"><span></span></div><div id="cur">${CURSOR_SVG}</div>`;
    parent.appendChild(host);
    for (const id of ['spot', 'hl', 'note', 'title', 'chap', 'toast', 'cap', 'cur']) el[id] = root.getElementById(id);
    layered = -1; raise();
    placeCursor();
    return true;
  }
  // The page's open dialogs and popovers (the top layer), not counting the overlay.
  function topLayer() {
    let open = [];
    try { open = [...document.querySelectorAll('dialog[open], :popover-open')]; } catch (e) { open = [...document.querySelectorAll('dialog[open]')]; }
    return open.filter(n => n !== host && (n.tagName !== 'DIALOG' || n.matches(':modal') || n.matches(':popover-open')));
  }
  // Whatever opened last is drawn on top, so step back in front of it when that changes.
  function raise() {
    if (!host || !host.isConnected || !host.showPopover) return;
    const n = topLayer().length;
    if (n === layered && host.matches(':popover-open')) return;
    layered = n;
    try { if (host.matches(':popover-open')) host.hidePopover(); host.showPopover(); } catch (e) { }
  }
  const reRaise = () => queueMicrotask(() => { raise(); cam.apply(); });
  document.addEventListener('toggle', reRaise, true);
  new MutationObserver(reRaise).observe(document, { subtree: true, attributes: true, attributeFilter: ['open'] });
  function placeCursor() {
    if (!el.cur) return;
    el.cur.style.transform = `translate(${S.x - 3}px,${S.y - 2}px)`;
    el.cur.classList.toggle('off', !S.cursor);
  }
  const ease = t => (t < .5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2);
  const frame = () => new Promise(r => requestAnimationFrame(() => r()));
  const later = (k, ms, fn) => { clearTimeout(timers[k]); timers[k] = setTimeout(fn, ms); };
  const pad = (r, p) => ({ x: r.x - p, y: r.y - p, w: r.w + 2 * p, h: r.h + 2 * p });
  const box = (node, r) => { node.style.left = r.x + 'px'; node.style.top = r.y + 'px'; node.style.width = r.w + 'px'; node.style.height = r.h + 'px'; };

  // ---------- element model ----------
  const INTERACTIVE = 'a[href],button,input:not([type=hidden]),select,textarea,summary,[role],[onclick],[contenteditable=""],[contenteditable="true"],[tabindex]:not([tabindex="-1"]),label';
  const CONTROL_ROLES = new Set(['button', 'link', 'checkbox', 'radio', 'textbox', 'searchbox', 'combobox', 'tab', 'menuitem', 'menuitemcheckbox', 'menuitemradio', 'option', 'switch', 'slider', 'spinbutton', 'treeitem', 'listbox']);
  const norm = s => (s || '').replace(/\s+/g, ' ').trim().toLowerCase();
  const clip = (s, n) => { s = (s || '').replace(/\s+/g, ' ').trim(); return s.length > n ? s.slice(0, n - 1) + '…' : s; };

  function deepAll(sel, rootNode = document, out = []) {
    try { rootNode.querySelectorAll(sel).forEach(n => out.push(n)); } catch (e) { throw new Error('Bad selector: ' + sel); }
    const walker = document.createTreeWalker(rootNode, NodeFilter.SHOW_ELEMENT);
    let n = walker.currentNode;
    while (n) { if (n.shadowRoot) deepAll(sel, n.shadowRoot, out); n = walker.nextNode(); }
    return out;
  }
  function visible(n) {
    if (!n || !n.getBoundingClientRect) return false;
    const r = n.getBoundingClientRect();
    if (r.width < 2 || r.height < 2) return false;
    const s = getComputedStyle(n);
    if (s.visibility === 'hidden' || s.display === 'none' || parseFloat(s.opacity) === 0) return false;
    if (n.closest && n.closest('reelscript-overlay')) return false;
    return true;
  }
  function roleOf(n) {
    const explicit = (n.getAttribute('role') || '').split(/\s+/)[0];
    if (explicit) return explicit;
    const t = n.tagName.toLowerCase();
    if (t === 'a') return n.hasAttribute('href') ? 'link' : 'generic';
    if (t === 'button' || t === 'summary') return 'button';
    if (t === 'select') return n.multiple || n.size > 1 ? 'listbox' : 'combobox';
    if (t === 'textarea') return 'textbox';
    if (/^h[1-6]$/.test(t)) return 'heading';
    if (t === 'img') return 'img';
    if (t === 'label') return 'label';
    if (t === 'input') {
      const ty = (n.getAttribute('type') || 'text').toLowerCase();
      if (['button', 'submit', 'reset', 'image'].includes(ty)) return 'button';
      if (ty === 'checkbox') return 'checkbox';
      if (ty === 'radio') return 'radio';
      if (ty === 'range') return 'slider';
      if (ty === 'number') return 'spinbutton';
      if (ty === 'search') return 'searchbox';
      if (ty === 'file') return 'button';
      return 'textbox';
    }
    if (n.isContentEditable) return 'textbox';
    return 'generic';
  }
  function nameOf(n) {
    const al = n.getAttribute('aria-label');
    if (al && al.trim()) return al;
    const lb = n.getAttribute('aria-labelledby');
    if (lb) {
      const t = lb.split(/\s+/).map(id => document.getElementById(id)).filter(Boolean).map(x => x.innerText || x.textContent).join(' ');
      if (t.trim()) return t;
    }
    const tag = n.tagName.toLowerCase();
    if (['input', 'select', 'textarea'].includes(tag)) {
      const ty = (n.getAttribute('type') || '').toLowerCase();
      if (['button', 'submit', 'reset'].includes(ty) && n.value) return n.value;
      if (n.labels && n.labels.length) { const t = [...n.labels].map(l => l.innerText || l.textContent).join(' '); if (t.trim()) return t; }
      if (n.placeholder) return n.placeholder;
      if (n.title) return n.title;
      if (ty === 'image' && n.alt) return n.alt;
      return n.name || '';
    }
    if (tag === 'img') return n.alt || n.title || '';
    const txt = n.innerText || n.textContent || '';
    if (txt.trim()) return txt;
    const img = n.querySelector && n.querySelector('img[alt],svg[aria-label],[title]');
    if (img) return img.getAttribute('alt') || img.getAttribute('aria-label') || img.getAttribute('title') || '';
    return n.title || '';
  }
  function controls() { return deepAll(INTERACTIVE).filter(visible); }
  function clickableAncestor(n) {
    const c = n.closest && n.closest('a[href],button,[role=button],[role=link],[role=tab],[role=menuitem],[role=option],label,summary,[onclick]');
    return c || n;
  }
  // smallest visible elements whose own text equals / contains the query
  function textMatches(q, exact) {
    const out = [];
    const walker = document.createTreeWalker(document.body || document.documentElement, NodeFilter.SHOW_TEXT);
    const seen = new Set();
    let t;
    while ((t = walker.nextNode())) {
      const p = t.parentElement;
      if (!p || seen.has(p)) continue;
      const own = norm(p.innerText || p.textContent);
      if (!own) continue;
      if (exact ? own === q : own.includes(q)) { seen.add(p); if (visible(p)) out.push(p); }
    }
    return out;
  }
  function byXPath(x) {
    const r = document.evaluate(x, document, null, XPathResult.ORDERED_NODE_SNAPSHOT_TYPE, null);
    const out = []; for (let i = 0; i < r.snapshotLength; i++) out.push(r.snapshotItem(i));
    return out;
  }
  function css(s) { try { return deepAll(s); } catch (e) { return []; } }
  function resolve(t) {
    const q = norm(t.q);
    let tiers;
    if (t.kind === 'sel') {
      const s = t.q.trim();
      const all = (s.startsWith('/') || s.startsWith('(')) ? byXPath(s) : deepAll(s);
      tiers = [all.filter(visible)];
    } else if (t.kind === 'auto') {
      // `tr.dg-row` is CSS; `main menu` could be text
      return resolve({ ...t, kind: 'sel' }) || resolve({ ...t, kind: 'text' });
    } else if (t.kind === 'role') {
      const role = t.role.toLowerCase();
      const cands = deepAll(INTERACTIVE + ',h1,h2,h3,h4,h5,h6,img,[aria-label]').filter(n => roleOf(n) === role && visible(n));
      tiers = [cands.filter(n => norm(nameOf(n)) === q), cands.filter(n => norm(nameOf(n)).includes(q))];
    } else {
      const ctl = controls().filter(n => roleOf(n) !== 'generic' || n.matches('[onclick],[tabindex]'));
      tiers = [
        ctl.filter(n => roleOf(n) !== 'label' && norm(nameOf(n)) === q),
        textMatches(q, true).map(clickableAncestor),
        ctl.filter(n => roleOf(n) !== 'label' && norm(nameOf(n)).includes(q)),
        textMatches(q, false).map(clickableAncestor),
        css(t.q.trim()).filter(visible), // a selector written without css=
      ];
    }
    for (const tier of tiers) {
      const uniq = [...new Set(tier)].filter(visible);
      if (uniq.length > (t.nth || 0)) return uniq[t.nth || 0];
    }
    return null;
  }
  function rectOf(n) {
    const r = n.getBoundingClientRect();
    return { x: r.left, y: r.top, w: r.width, h: r.height };
  }
  function inView(r) { return r.y >= 0 && r.x >= 0 && r.y + r.h <= innerHeight && r.x + r.w <= innerWidth; }
  function describe(n) {
    const role = roleOf(n);
    const nm = clip(nameOf(n), 50);
    return role === 'generic' ? `"${nm}"` : `${role} "${nm}"`;
  }
  function similarity(a, b) {
    a = norm(a); b = norm(b);
    if (!a || !b) return 0;
    if (b.includes(a) || a.includes(b)) return 0.9;
    const grams = s => { const g = new Set(); for (let i = 0; i < s.length - 1; i++) g.add(s.slice(i, i + 2)); return g; };
    const A = grams(a), B = grams(b);
    let inter = 0; A.forEach(g => { if (B.has(g)) inter++; });
    return (2 * inter) / (A.size + B.size || 1);
  }

  // ---------- camera ----------
  // Zooms by scaling the page around a point. Dialogs and popovers live in the top layer, which a
  // transform on the page doesn't reach, so they get the same scale. The CSS `scale` and `translate`
  // properties are used so the page's own `transform`s still apply.
  // On top of what `zoom`/`pan` ask for, idle motion (`@motion`) keeps a very slow push-in and ease-back
  // going around the cursor, so a static page never looks like a frozen picture. It pauses while the
  // cursor travels and clicks, so clicks land where they were aimed.
  const cam = (() => {
    let s = 1, tx = 0, ty = 0; // asked for: viewport point p is drawn at (tx + s·p)
    let ds = 1, dx = 0, dy = 0; // drawn: that plus idle motion
    let from = null, goal = null, t0 = 0, dur = 0, raf = 0, last = 0, drawnKey = '';
    let asked = 1; // the level the last zoom asked for (idle motion adds a little on top)
    let motion = false, y = 0, vel = 0, dir = 1, pauseUntil = 0, fx = -1, fy = -1;
    const AMP = 0.03, V = 1 / 7, TURN = 0.8; // up to 3% closer, 7 s each way, 0.8 s to turn round
    const touched = new Set();
    const pinned = new Map(); // overlay box → its rect on the page, so it stays on its element while the page moves
    const clampT = (sc, t, size) => Math.min(0, Math.max(size * (1 - sc), t)); // never show past the page's edge
    function place(n, sc, x, y) {
      n.style.removeProperty('scale');
      n.style.removeProperty('translate');
      if (sc === 1 && x === 0 && y === 0) { touched.delete(n); return; }
      const cs = getComputedStyle(n);
      const [ox, oy] = cs.transformOrigin.split(' ').map(parseFloat);
      const m = cs.transform && cs.transform !== 'none' ? new DOMMatrix(cs.transform) : new DOMMatrix();
      const b = n.getBoundingClientRect();
      // the origin's place before the element's own transform (which moves the corner to o + M(-o))
      const Ox = b.left - (m.e + ox - m.a * ox) + ox, Oy = b.top - (m.f + oy - m.d * oy) + oy;
      n.style.setProperty('scale', String(sc));
      n.style.setProperty('translate', `${x + (sc - 1) * Ox}px ${y + (sc - 1) * Oy}px`);
      touched.add(n);
    }
    function apply(force) {
      // idle motion scales the asked-for picture about the focus point
      const f = 1 + AMP * y;
      const cx = fx < 0 ? innerWidth / 2 : fx, cy = fy < 0 ? innerHeight / 2 : fy;
      ds = s * f;
      dx = ds === 1 ? 0 : clampT(ds, cx - f * (cx - tx), innerWidth);
      dy = ds === 1 ? 0 : clampT(ds, cy - f * (cy - ty), innerHeight);
      const nodes = [document.documentElement, ...topLayer()];
      const key = `${ds}|${dx}|${dy}|${nodes.length}`;
      if (key === drawnKey && !force) return;
      drawnKey = key;
      for (const n of [...touched]) if (!nodes.includes(n) || (ds === 1 && dx === 0 && dy === 0)) place(n, 1, 0, 0);
      if (!(ds === 1 && dx === 0 && dy === 0)) for (const n of nodes) place(n, ds, dx, dy);
      for (const [node, p] of pinned) {
        const r = { x: dx + ds * p.x, y: dy + ds * p.y, w: ds * p.w, h: ds * p.h };
        if (p.sized) box(node, r); else { node.style.left = r.x + 'px'; node.style.top = r.y + 'px'; }
      }
    }
    const view = () => ({ s, vx: (innerWidth / 2 - tx) / s, vy: (innerHeight / 2 - ty) / s });
    const moving = now => goal && now - t0 < dur;
    function idle(now, dt) {
      if (!motion || moving(now) || now < pauseUntil) { vel = 0; return; }
      const want = dir * V, step = (2 * V / TURN) * dt;
      vel = vel < want ? Math.min(want, vel + step) : Math.max(want, vel - step);
      y = Math.max(0, Math.min(1, y + vel * dt));
      if (dir > 0 && y >= 1 - V * TURN / 2) dir = -1;
      else if (dir < 0 && y <= V * TURN / 2) dir = 1;
      // the focus follows the cursor, slowly
      const k = 1 - Math.exp(-dt / 1.5);
      const gx = S.x < -50 ? innerWidth / 2 : S.x, gy = S.y < -50 ? innerHeight / 2 : S.y;
      if (fx < 0) { fx = gx; fy = gy; }
      fx += (gx - fx) * k; fy += (gy - fy) * k;
    }
    function tick() {
      raf = 0;
      const now = performance.now();
      const dt = Math.min(0.1, Math.max(0, (now - (last || now)) / 1000));
      last = now;
      if (goal) {
        const k = dur > 0 ? Math.min(1, (now - t0) / dur) : 1, e = ease(k);
        s = from.s * Math.pow(goal.s / from.s, e);
        const vx = from.vx + (goal.vx - from.vx) * e, vy = from.vy + (goal.vy - from.vy) * e;
        tx = s === 1 ? 0 : clampT(s, innerWidth / 2 - s * vx, innerWidth);
        ty = s === 1 ? 0 : clampT(s, innerHeight / 2 - s * vy, innerHeight);
        if (k >= 1) { s = goal.s; goal = null; }
      }
      idle(now, dt);
      apply();
      if (goal || motion) raf = requestAnimationFrame(tick);
    }
    const run = () => { if (!raf) { last = 0; raf = requestAnimationFrame(tick); } };
    addEventListener('scroll', () => { if (touched.size || pinned.size) apply(true); }, { capture: true, passive: true });
    return {
      apply: () => apply(true),
      level: () => asked,
      // keep the picture still for a moment (the cursor is travelling or clicking)
      hold(ms = 1200) { pauseUntil = Math.max(pauseUntil, performance.now() + ms); },
      motion(on) { if (on !== motion) { motion = !!on; if (motion) run(); } },
      // an overlay box drawn at r (viewport px, as drawn now) that should stay on the page as it moves
      pin(node, r, sized) {
        if (!r) { pinned.delete(node); return; }
        pinned.set(node, { x: (r.x - dx) / ds, y: (r.y - dy) / ds, w: r.w / ds, h: r.h / ds, sized });
      },
      to(r, level, ms) {
        // start from what is drawn now, idle motion included, so nothing jumps
        s = ds; tx = dx; ty = dy; y = 0; vel = 0; dir = 1;
        from = view();
        if (!r) goal = { s: 1, vx: innerWidth / 2, vy: innerHeight / 2 };
        else {
          // r is where the element is drawn now; undo the current zoom to find it on the page
          const w = r.w / s, h = r.h / s, cx = (r.x + r.w / 2 - tx) / s, cy = (r.y + r.h / 2 - ty) / s;
          let lv = level || (asked > 1 ? asked : 1.6);
          lv = Math.max(1, Math.min(lv, (innerWidth * 0.92) / Math.max(w, 1), (innerHeight * 0.88) / Math.max(h, 1))); // keep it all in the picture
          goal = { s: lv, vx: cx, vy: cy };
        }
        t0 = performance.now(); dur = Math.max(0, ms || 0);
        const lv = asked = goal.s;
        if (raf) cancelAnimationFrame(raf);
        raf = 0; tick();
        if (!raf && !motion && goal) run();
        return { level: lv, ms: dur };
      },
    };
  })();

  // ---------- privacy guard ----------
  // Remembers the first @deny pattern that ever matched text on screen, checked before each frame is drawn.
  const guard = (() => {
    let pats = [], key = '', hit = null, pending = false, obs = null;
    function text() {
      let t = (document.body && document.body.innerText) || '';
      for (const n of document.querySelectorAll('input,textarea,select')) {
        if (n.type === 'hidden' || !visible(n)) continue;
        const v = n.tagName === 'SELECT' ? (n.selectedOptions[0] || {}).text : n.value;
        if (v) t += '\n' + v;
      }
      return t;
    }
    function check() {
      pending = false;
      if (!pats.length || hit) return;
      const t = text();
      for (const p of pats) if (p.re.test(t)) { hit = p.src; return; }
    }
    const soon = () => { if (!pending) { pending = true; requestAnimationFrame(check); } };
    return {
      get hit() { return hit; },
      check,
      set(list) {
        const k = JSON.stringify(list);
        if (k !== key) { key = k; pats = list.map(src => ({ src, re: new RegExp(src, 'i') })); }
        if (!obs && pats.length) {
          obs = new MutationObserver(soon);
          obs.observe(document, { subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: ['class', 'style', 'hidden', 'open', 'aria-hidden', 'value'] });
          document.addEventListener('input', soon, true);
          document.addEventListener('change', soon, true);
        }
        check();
        return hit;
      },
    };
  })();

  // ---------- public API ----------
  const api = {
    mount,
    sync(x, y, cursor, motion) { S.x = x; S.y = y; S.cursor = cursor; mount(); raise(); placeCursor(); cam.motion(motion); return true; },
    // camera: zoom onto a rect (viewport px, as find() gives it) or back out with null
    camera(r, level, ms) { return cam.to(r, level, ms); },
    cameraLevel() { return cam.level(); },
    // privacy guard: remember the first pattern that ever matched visible text
    guard(list) { return guard.set(list); },
    guardHit() { guard.check(); return guard.hit; },
    async moveTo(x, y, ms) {
      mount(); cam.hold(ms + 900);
      const x0 = S.x < -50 ? innerWidth * 0.55 : S.x, y0 = S.y < -50 ? innerHeight * 0.62 : S.y;
      const dx = x - x0, dy = y - y0, dist = Math.hypot(dx, dy) || 1;
      // gentle arc: control point offset perpendicular to the path
      const cx = x0 + dx / 2 - (dy / dist) * dist * 0.08, cy = y0 + dy / 2 + (dx / dist) * dist * 0.08;
      const t0 = performance.now();
      for (;;) {
        const k = Math.min(1, (performance.now() - t0) / Math.max(ms, 1));
        const e = ease(k), u = 1 - e;
        S.x = u * u * x0 + 2 * u * e * cx + e * e * x;
        S.y = u * u * y0 + 2 * u * e * cy + e * e * y;
        placeCursor();
        if (k >= 1) break;
        await frame();
      }
      return true;
    },
    // a press of the cursor, a dot, and two rings, easy to see at 1080p
    ripple(x, y) {
      mount();
      for (const c of ['rip', 'rip two', 'dot']) {
        const d = document.createElement('div');
        d.className = c; d.style.left = x + 'px'; d.style.top = y + 'px';
        root.appendChild(d); setTimeout(() => d.remove(), 1200);
      }
      cam.hold(); el.cur.classList.add('down'); later('down', 170, () => el.cur.classList.remove('down'));
      return true;
    },
    caption(text) {
      mount();
      if (text) { el.cap.firstChild.textContent = text; el.cap.classList.add('on'); }
      else el.cap.classList.remove('on');
      return true;
    },
    title(h, p, ms) {
      mount();
      clearTimeout(timers.title);
      if (h == null) { el.title.classList.remove('on'); return true; }
      el.title.querySelector('h1').textContent = h;
      el.title.querySelector('p').textContent = p || '';
      el.title.classList.add('on');
      if (ms > 0) later('title', ms, () => el.title.classList.remove('on'));
      return true;
    },
    chapter(text, ms) {
      mount();
      el.chap.querySelector('b').textContent = text;
      el.chap.classList.add('on');
      later('chap', ms, () => el.chap.classList.remove('on'));
      return true;
    },
    toast(text, kind, ms) {
      mount();
      el.toast.textContent = text; el.toast.className = 'on ' + kind;
      if (ms > 0) later('toast', ms, () => el.toast.classList.remove('on'));
      return true;
    },
    spot(r) {
      mount();
      if (!r) { el.spot.classList.remove('on'); cam.pin(el.spot, null); return true; }
      const p = pad(r, 10);
      box(el.spot, p); cam.pin(el.spot, p, true); el.spot.classList.add('on');
      return true;
    },
    hl(r, ms) {
      mount();
      const p = pad(r, 6);
      box(el.hl, p); cam.pin(el.hl, p, true); el.hl.classList.add('on');
      later('hl', ms, () => { el.hl.classList.remove('on'); cam.pin(el.hl, null); });
      return true;
    },
    note(r, text) {
      mount();
      if (!r) { el.note.classList.remove('on'); cam.pin(el.note, null); return true; }
      el.note.textContent = text;
      el.note.style.left = '0px'; el.note.style.top = '0px';
      const nw = Math.min(380, el.note.offsetWidth || 380), nh = el.note.offsetHeight || 60;
      let top = r.y + r.h + 14;
      if (top + nh > innerHeight - 10) top = Math.max(10, r.y - nh - 14);
      const left = Math.max(10, Math.min(innerWidth - nw - 10, r.x + r.w / 2 - nw / 2));
      el.note.style.left = left + 'px'; el.note.style.top = top + 'px';
      cam.pin(el.note, { x: left, y: top, w: 0, h: 0 }, false);
      el.note.classList.add('on');
      return true;
    },

    // Find an element; remembers it as `last` for follow-up operations.
    find(t) {
      const n = resolve(t);
      if (!n) return null;
      api.last = n;
      const r = rectOf(n);
      return { ...r, inView: inView(r), tag: n.tagName.toLowerCase(), type: (n.getAttribute('type') || '').toLowerCase(), desc: describe(n) };
    },
    async reveal() {
      const n = api.last; if (!n) return null;
      let r = rectOf(n);
      if (!inView(r)) {
        n.scrollIntoView({ behavior: 'smooth', block: 'center', inline: 'nearest' });
        let prev = '', still = 0; const t0 = performance.now();
        while (performance.now() - t0 < 1500 && still < 4) {
          await frame();
          r = rectOf(n); const k = `${Math.round(r.x)},${Math.round(r.y)}`;
          still = k === prev ? still + 1 : 0; prev = k;
        }
      }
      return rectOf(n);
    },
    lastRect() { return api.last && api.last.isConnected ? rectOf(api.last) : null; },
    lastState() {
      const n = api.last; if (!n || !n.isConnected) return null;
      return {
        visible: visible(n),
        checked: !!(n.checked || n.getAttribute('aria-checked') === 'true' || n.getAttribute('aria-pressed') === 'true'),
        enabled: !(n.disabled || n.getAttribute('aria-disabled') === 'true'),
        text: (n.innerText || n.textContent || '').trim(),
        value: 'value' in n ? String(n.value) : '',
      };
    },
    focusLast() { if (api.last && api.last.focus) api.last.focus(); return true; },
    selectLast(v) {
      const n = api.last; if (!n || n.tagName !== 'SELECT') return false;
      const q = norm(v);
      const opt = [...n.options].find(o => norm(o.label || o.text) === q) || [...n.options].find(o => o.value === v) || [...n.options].find(o => norm(o.text).includes(q));
      if (!opt) throw new Error(`Option "${v}" not found. Options: ${[...n.options].slice(0, 12).map(o => o.text.trim()).join(', ')}`);
      n.value = opt.value;
      n.dispatchEvent(new Event('input', { bubbles: true }));
      n.dispatchEvent(new Event('change', { bubbles: true }));
      return true;
    },
    clearLast() {
      const n = api.last; if (!n) return false;
      if ('value' in n) {
        const proto = n.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
        const setter = Object.getOwnPropertyDescriptor(proto, 'value');
        setter && setter.set ? setter.set.call(n, '') : (n.value = '');
        n.dispatchEvent(new Event('input', { bubbles: true }));
      } else if (n.isContentEditable) n.textContent = '';
      return true;
    },
    exists(t) { return !!resolve(t); },
    pageText() { return (document.body && document.body.innerText) || ''; },
    ready() {
      const res = performance.getEntriesByType('resource').length;
      return { state: document.readyState, res, url: location.href };
    },
    scrollEdge(bottom) { scrollTo({ top: bottom ? document.documentElement.scrollHeight : 0, behavior: 'smooth' }); return true; },
    async settleScroll() {
      let prev = -1, still = 0; const t0 = performance.now();
      while (performance.now() - t0 < 2000 && still < 5) { await frame(); still = scrollY === prev ? still + 1 : 0; prev = scrollY; }
      return scrollY;
    },
    suggest(t, k) {
      const q = t.q || '';
      const scored = controls().map(n => ({ n, s: similarity(q, nameOf(n)) })).filter(o => o.s > 0.25).sort((a, b) => b.s - a.s);
      const out = [];
      for (const o of scored) { const d = describe(o.n); if (!out.includes(d)) out.push(d); if (out.length >= (k || 6)) break; }
      return out;
    },
    inspect(max) {
      const items = [];
      const seen = new Set();
      const nodes = deepAll(INTERACTIVE + ',h1,h2,h3').filter(visible);
      let more = false;
      for (const n of nodes) {
        let role = roleOf(n);
        if (role === 'label' || role === 'generic' && !n.matches('[onclick],[tabindex]')) continue;
        const nm = clip(nameOf(n), 60);
        if (!nm && role !== 'textbox') continue;
        let line = role === 'generic' ? `"${nm}"` : `${role} "${nm}"`;
        if (role === 'link') { const h = n.getAttribute('href') || ''; if (h && !h.startsWith('javascript')) line += ` → ${clip(h.replace(location.origin, ''), 40)}`; }
        if (n.tagName === 'SELECT') line += ` [${[...n.options].slice(0, 6).map(o => clip(o.text, 20)).join(' | ')}${n.options.length > 6 ? ' …' : ''}]`;
        if (n.tagName === 'INPUT' && ['password', 'email', 'number', 'date', 'file'].includes(n.type)) line += ` (${n.type})`;
        if (!nm && n.id) line += ` css=#${n.id}`;
        const r = n.getBoundingClientRect();
        if (r.top > innerHeight) line += ' ↓';
        if (seen.has(line)) continue;
        seen.add(line); items.push(line);
        if (items.length >= max) { more = true; break; }
      }
      return { url: location.href, title: document.title, items, more };
    },
  };
  Object.defineProperty(window, '__rs', { value: api, configurable: true });
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', mount, { once: true }); else mount();
})();
