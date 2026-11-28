(() => {
  const root = document.querySelector('[data-ledger-inspector]');
  if (!(root instanceof HTMLElement)) return;
  const all = (s) => Array.from(root.querySelectorAll(s));
  const tabs = all('[data-tab-btn]'), modes = all('[data-mode-btn]'), blocks = all('[data-mode-block]'), panes = all('[data-pane]');
  let activeTab = root.dataset.tab || 'transitions', activeMode = root.dataset.mode || 'valid';

  const sync = (focusKey) => {
    root.dataset.tab = activeTab;
    root.dataset.mode = activeMode;
    root.setAttribute('data-ready', 'true');
    const apply = (els, val, key, attr, fKey) => {
      for (const el of els) {
        if (!(el instanceof HTMLElement)) continue;
        const on = el.dataset[key] === val;
        el.setAttribute(attr, String(on));
        el.tabIndex = on ? 0 : -1;
        if (on && focusKey === fKey) el.focus();
      }
    };
    apply(tabs, activeTab, 'tabBtn', 'aria-selected', 'tab');
    apply(modes, activeMode, 'modeBtn', 'aria-checked', 'mode');
    for (const m of blocks) if (m instanceof HTMLElement) m.hidden = m.dataset.modeBlock !== activeMode;
    for (const p of panes) if (p instanceof HTMLElement) p.hidden = p.dataset.pane !== activeTab;
  };

  const bind = (els, key, def, set, fKey) => {
    els.forEach((el, idx) => {
      if (!(el instanceof HTMLElement)) return;
      el.addEventListener('click', () => { set(el.dataset[key] || def); sync(); });
      el.addEventListener('keydown', (e) => {
        const n = els.length;
        const next = e.key === 'ArrowDown' || e.key === 'ArrowRight' ? (idx + 1) % n
          : e.key === 'ArrowUp' || e.key === 'ArrowLeft' ? (idx - 1 + n) % n
          : e.key === 'Home' ? 0 : e.key === 'End' ? n - 1 : -1;
        if (next < 0) return;
        e.preventDefault();
        const target = els[next];
        if (target instanceof HTMLElement) { set(target.dataset[key] || def); sync(fKey); }
      });
    });
  };

  bind(tabs, 'tabBtn', 'transitions', (v) => { activeTab = v; }, 'tab');
  bind(modes, 'modeBtn', 'valid', (v) => { activeMode = v; }, 'mode');
  sync();
})();
