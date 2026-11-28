(() => {
  const q = (s, r = document) => r.querySelector(s);
  const stage = q('[data-hero-graph]');
  if (!(stage instanceof HTMLElement)) return;
  const canvas = q('canvas', stage), labelsEl = q('[data-graph-labels]', stage), readout = q('[data-graph-readout]', stage);
  if (!(canvas instanceof HTMLCanvasElement) || !(labelsEl instanceof HTMLElement) || !(readout instanceof HTMLElement)) return;
  const ctx = canvas.getContext('2d');
  if (!ctx) return;

  let raw = [];
  try { raw = JSON.parse(stage.dataset.nodes || '[]'); } catch { return; }
  const byId = new Map(raw.map(([id, label, state, kind, summary]) => [id, { id, label, state, kind, summary }]));
  const hint = stage.dataset.hint || '', M = Math, P = M.PI * 2, now = () => performance.now();
  const on = (el, ev, fn) => el.addEventListener(ev, fn);
  const mm = (s) => matchMedia(s), reduced = mm('(prefers-reduced-motion: reduce)'), darkMql = mm('(prefers-color-scheme: dark)');

  let seed = 4219;
  const rnd = () => ((seed = (seed * 16807) % 2147483647) - 1) / 2147483646;
  const bgNodes = Array.from({ length: 56 }, () => {
    const th = rnd() * P, ph = M.acos(2 * rnd() - 1), r = 0.45 + M.pow(rnd(), 0.65) * 0.75;
    return { x: M.sin(ph) * M.cos(th) * r * 1.35, y: M.cos(ph) * r * 0.85, z: M.sin(ph) * M.sin(th) * r * 0.95 };
  });
  const bgEdges = [];
  for (let i = 0; i < bgNodes.length; i++) {
    const d = [];
    for (let j = i + 1; j < bgNodes.length; j++) {
      const a = bgNodes[i], b = bgNodes[j], dx = a.x - b.x, dy = a.y - b.y, dz = a.z - b.z;
      d.push([j, dx * dx + dy * dy + dz * dz]);
    }
    d.sort((a, b) => a[1] - b[1]);
    for (let k = 0; k < 2 && k < d.length; k++) if (d[k][1] < 0.42) bgEdges.push([i, d[k][0]]);
  }

  const dagGeo = [
    ['work', -0.9, 0.16, -0.18, -18, 24],
    ['contract', -0.45, -0.02, 0.16, -48, -62],
    ['slice-a', 0.04, -0.42, 0.34, 20, -22],
    ['slice-b', 0.02, 0.36, -0.05, 20, 14],
    ['integrate', 0.5, -0.04, 0.22, -16, 26],
    ['verify', 0.88, -0.26, -0.14, -14, -52],
  ].map(([id, x, y, z, dx, dy]) => ({ id, x, y, z, dx, dy, ...(byId.get(id) || { label: id, state: '', kind: 'blocked', summary: '' }) }));

  const dagEdges = [[0, 1, 'ok'], [1, 2, 'claimed'], [1, 3, 'ok'], [2, 4, 'dim'], [3, 4, 'dim'], [4, 5, 'dim']];
  const sats = [{ p: 1, x: -0.48, y: -0.34, z: 0.4 }, { p: 2, x: 0.16, y: -0.66, z: 0.52 }, { p: 2, x: -0.14, y: -0.6, z: 0.16 }, { p: 3, x: 0.18, y: 0.6, z: -0.24 }];

  let W = 0, H = 0, yaw = -0.32, pitch = 0.24, tYaw = yaw, tPitch = pitch;
  let selectedId = null, paused = false, dragging = false, moved = false, lx = 0, ly = 0;
  let visible = true, phase = 0, raf = 0, last = 0, theme = {};
  const btns = new Map(), col = (d, l) => (theme.dark ? d : l);
  const line = (x1, y1, x2, y2) => { ctx.moveTo(x1, y1); ctx.lineTo(x2, y2); };

  const readTheme = () => {
    const cs = getComputedStyle(document.documentElement), g = (k) => cs.getPropertyValue(k).trim();
    theme = { bg: g('--bg'), muted: g('--ink-muted'), accent: g('--accent'), secondary: g('--secondary'), ok: g('--ok'), warn: g('--warn'), dark: darkMql.matches };
  };

  const circle = (x, y, r, fill, stroke, lw) => {
    ctx.beginPath(); ctx.arc(x, y, r, 0, P);
    if (fill) { ctx.fillStyle = fill; ctx.fill(); }
    if (stroke) { ctx.strokeStyle = stroke; ctx.lineWidth = lw; ctx.stroke(); }
  };

  const neighborsOf = (id) => {
    const idx = dagGeo.findIndex((n) => n.id === id);
    if (idx < 0) return null;
    const set = new Set([idx]);
    for (const [a, b] of dagEdges) { if (a === idx) set.add(b); if (b === idx) set.add(a); }
    return set;
  };

  const selectNode = (id) => {
    selectedId = id;
    const nb = id ? neighborsOf(id) : null;
    dagGeo.forEach((n, i) => {
      const b = btns.get(n.id);
      if (!b) return;
      b.setAttribute('aria-pressed', String(n.id === id));
      b.classList.toggle('is-dim', Boolean(nb && !nb.has(i)));
    });
    readout.textContent = (id && byId.get(id)?.summary) || hint;
    draw(now());
  };

  const measure = () => {
    W = stage.clientWidth || 350; H = stage.clientHeight || 320;
    const dpr = M.min(2, devicePixelRatio || 1);
    canvas.width = M.round(W * dpr); canvas.height = M.round(H * dpr);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  };

  const proj = (pt) => {
    const cy = M.cos(yaw), sy = M.sin(yaw), cp = M.cos(pitch), sp = M.sin(pitch);
    const x1 = pt.x * cy + pt.z * sy, z1 = -pt.x * sy + pt.z * cy, y2 = pt.y * cp - z1 * sp, z2 = pt.y * sp + z1 * cp;
    const k = 720 / (720 + z2 * 240), s = W < 520;
    return { sx: W * (s ? 0.45 : 0.48) + x1 * W * (s ? 0.34 : 0.37) * k, sy: H * 0.48 + y2 * H * (s ? 0.34 : 0.36) * k, k, z: z2 };
  };

  function draw(t) {
    if (!W || !H) return;
    ctx.clearRect(0, 0, W, H);
    const compact = W < 520, nb = selectedId ? neighborsOf(selectedId) : null;

    ctx.strokeStyle = col('rgba(79,117,155,.14)', 'rgba(30,91,136,.14)');
    ctx.lineWidth = 1;
    for (let ring = 0.55; ring <= 1.25; ring += 0.35) {
      ctx.beginPath();
      for (let a = 0; a <= 48; a++) {
        const ang = (a / 48) * P, pt = proj({ x: M.cos(ang) * ring * 1.15, y: 0.62, z: M.sin(ang) * ring * 0.9 });
        a ? ctx.lineTo(pt.sx, pt.sy) : ctx.moveTo(pt.sx, pt.sy);
      }
      ctx.stroke();
    }

    const bgP = bgNodes.map(proj);
    ctx.strokeStyle = col('rgba(107,179,224,.11)', 'rgba(30,91,136,.1)');
    ctx.beginPath();
    for (const [i, j] of bgEdges) line(bgP[i].sx, bgP[i].sy, bgP[j].sx, bgP[j].sy);
    ctx.stroke();
    for (const pt of [...bgP].sort((a, b) => b.z - a.z)) {
      const a = M.max(0.12, M.min(0.42, (pt.k - 0.65) * 0.65)).toFixed(2);
      circle(pt.sx, pt.sy, M.max(1.1, 2 * pt.k), col(`rgba(148,163,184,${a})`, `rgba(71,85,105,${a})`));
    }

    const dP = dagGeo.map((n, index) => ({ ...n, index, p: proj(n) }));
    for (const [a, b, st] of dagEdges) {
      const pa = dP[a].p, pb = dP[b].p, active = !nb || (nb.has(a) && nb.has(b));
      ctx.save();
      ctx.globalAlpha = active ? 1 : 0.25;
      if (st === 'ok' || st === 'claimed') {
        ctx.strokeStyle = st === 'claimed' ? theme.accent : theme.ok;
        ctx.lineWidth = st === 'claimed' ? 2.4 : 2.2;
      } else {
        ctx.strokeStyle = col('rgba(148,163,184,.36)', 'rgba(71,85,105,.36)');
        ctx.lineWidth = 1.4;
        ctx.setLineDash([4, 5]);
      }
      ctx.beginPath(); line(pa.sx, pa.sy, pb.sx, pb.sy); ctx.stroke();
      if ((st === 'ok' || st === 'claimed') && active) {
        const u = ((st === 'claimed' ? 0.62 : 0.35) + phase) % 1;
        circle(pa.sx + (pb.sx - pa.sx) * u, pa.sy + (pb.sy - pa.sy) * u, 3.4, st === 'claimed' ? theme.accent : theme.ok);
      }
      ctx.restore();
    }

    for (const s of sats) {
      const sp = proj(s), pp = dP[s.p].p;
      ctx.strokeStyle = col('rgba(107,179,224,.3)', 'rgba(30,91,136,.26)');
      ctx.lineWidth = 1;
      ctx.beginPath(); line(pp.sx, pp.sy, sp.sx, sp.sy); ctx.stroke();
      circle(sp.sx, sp.sy, 2.8 * sp.k, theme.accent);
    }

    const cols = { work: theme.muted, ok: theme.ok, claimed: theme.accent, eligible: theme.warn, blocked: theme.secondary };
    for (const n of [...dP].sort((a, b) => b.p.z - a.p.z)) {
      const c = cols[n.kind] || theme.secondary, r = (n.kind === 'claimed' ? 9.5 : 7.5) * n.p.k * (compact ? 0.85 : 1);
      ctx.save();
      ctx.globalAlpha = nb && !nb.has(n.index) ? 0.28 : 1;
      if ((n.kind !== 'work' && n.kind !== 'blocked') || n.id === selectedId) {
        circle(n.p.sx, n.p.sy, r + 5.5 * n.p.k, null, n.id === selectedId ? theme.accent : c, n.id === selectedId ? 2 : 1.4);
      }
      circle(n.p.sx, n.p.sy, r, theme.bg, c, 2.3);
      circle(n.p.sx, n.p.sy, r * 0.42, c);
      ctx.restore();

      const btn = btns.get(n.id);
      if (btn) {
        const bw = btn.offsetWidth || 88, bh = btn.offsetHeight || 40;
        btn.style.left = `${M.max(8, M.min(W - bw - 8, n.p.sx + (compact ? n.dx * 0.55 : n.dx))).toFixed(1)}px`;
        btn.style.top = `${M.max(8, M.min(H - bh - 44, n.p.sy + (compact ? n.dy * 0.72 : n.dy))).toFixed(1)}px`;
      }
    }
    last = t;
  }

  function tick(t) {
    raf = 0;
    if (!visible || reduced.matches) return;
    if (t - last >= 33) {
      if (!dragging && !paused && !selectedId) tYaw += 0.0014;
      yaw += (tYaw - yaw) * 0.14;
      pitch += (tPitch - pitch) * 0.14;
      phase = (phase + 0.008) % 1;
      draw(t);
    }
    raf = requestAnimationFrame(tick);
  }

  const syncLoop = () => {
    if (raf) cancelAnimationFrame(raf);
    raf = 0;
    if (visible && !reduced.matches) raf = requestAnimationFrame(tick);
    else draw(now());
  };

  for (const node of dagGeo) {
    const btn = document.createElement('button'), b = document.createElement('b'), i = document.createElement('i');
    btn.type = 'button'; btn.className = 'g-node'; btn.dataset.id = node.id; btn.dataset.kind = node.kind;
    btn.setAttribute('aria-pressed', 'false');
    b.textContent = node.label; i.textContent = node.state;
    btn.append(b, i);
    on(btn, 'click', () => selectNode(selectedId === node.id ? null : node.id));
    on(btn, 'focus', () => { paused = true; });
    on(btn, 'blur', () => { if (!stage.matches(':hover')) paused = false; });
    labelsEl.appendChild(btn);
    btns.set(node.id, btn);
  }

  on(canvas, 'pointerdown', (e) => { dragging = true; moved = false; lx = e.clientX; ly = e.clientY; canvas.setPointerCapture(e.pointerId); });
  on(canvas, 'pointermove', (e) => {
    if (!dragging) return;
    const dx = e.clientX - lx, dy = e.clientY - ly;
    if (M.abs(dx) > 3 || M.abs(dy) > 3) moved = true;
    lx = e.clientX; ly = e.clientY;
    tYaw += dx * 0.008; tPitch = M.max(-0.65, M.min(0.65, tPitch + dy * 0.006));
    if (reduced.matches) { yaw = tYaw; pitch = tPitch; draw(now()); }
  });
  const endDrag = () => { if (dragging && !moved && selectedId) selectNode(null); dragging = false; };
  on(canvas, 'pointerup', endDrag);
  on(canvas, 'pointercancel', endDrag);
  on(stage, 'pointerenter', () => { paused = true; });
  on(stage, 'pointerleave', () => { paused = false; });
  on(stage, 'keydown', (e) => { if (e.key === 'Escape' && selectedId) selectNode(null); });

  readTheme(); measure(); draw(now());
  stage.classList.add('is-live');

  if ('IntersectionObserver' in window) new IntersectionObserver((es) => { visible = es.some((e) => e.isIntersecting); syncLoop(); }, { threshold: 0.05 }).observe(stage);
  if ('ResizeObserver' in window) new ResizeObserver(() => { measure(); draw(now()); }).observe(stage);
  on(darkMql, 'change', () => { readTheme(); draw(now()); });
  on(reduced, 'change', syncLoop);
  on(window, 'pagehide', () => { if (raf) cancelAnimationFrame(raf); });
  syncLoop();
})();
