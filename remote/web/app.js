// gridterm remote: phone-first web UI. No framework, no inline scripts
// (the page runs under a strict Content-Security-Policy).
'use strict';

const $ = (id) => document.getElementById(id);
const el = (tag, cls, text) => {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
};
const store = {
  get(k, d) { try { const v = localStorage.getItem(k); return v === null ? d : JSON.parse(v); } catch (_) { return d; } },
  set(k, v) { try { localStorage.setItem(k, JSON.stringify(v)); } catch (_) { /* private mode */ } },
};

const S = {
  me: null,
  csrf: null,
  windows: [],
  viewers: {},
  order: [],          // tabs in list order (needs-you first)
  flat: [],           // tabs in gridterm's order (for swiping)
  gridWin: null,      // window shown in the grid
  fitAsk: false,      // fit mode: ask for the phone's size at the next layout
  current: null,      // open session name
  control: false,
  fit: false,
  ws: null,
  wsWanted: false,
  retry: 0,
  term: null,
  size: { cols: 80, rows: 24 },
  screen: { alt: false, mouse: false }, // full-screen program? does it take the mouse?
  scale: store.get('gt.scale', 1),
  ctrl: false,
  alt: false,
  hiddenAt: 0,
  pollTimer: 0,
  gridTerms: new Map(),
};

const FONT = 'ui-monospace, "DejaVu Sans Mono", "Ubuntu Mono", Menlo, Consolas, monospace';
const THEME = {
  background: '#1e1e1e', foreground: '#f0eff4', cursor: '#f0eff4', selectionBackground: '#4a4a55',
  black: '#171421', red: '#c01c28', green: '#26a269', yellow: '#a2734c', blue: '#12488b', magenta: '#a347ba', cyan: '#2aa1b3', white: '#d0cfcc',
  brightBlack: '#5e5c64', brightRed: '#f66151', brightGreen: '#33da7a', brightYellow: '#e9ad0c', brightBlue: '#2a7bde', brightMagenta: '#c061cb', brightCyan: '#33c7de', brightWhite: '#ffffff',
};

// ---------- small UI helpers ----------

let toastTimer = 0;
function toast(msg, ms = 2600) {
  const t = $('toast');
  t.textContent = msg;
  t.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { t.hidden = true; }, ms);
}

function banner(msg) {
  const b = $('banner');
  b.textContent = msg || '';
  b.hidden = !msg;
}

function show(screen) {
  for (const id of ['lock', 'list', 'term']) $(id).hidden = id !== screen;
}

// Keep the app above the phone keyboard and inside the visible area.
function trackViewport() {
  const vv = window.visualViewport;
  const apply = () => {
    const h = vv ? vv.height : window.innerHeight;
    document.documentElement.style.setProperty('--vh', h + 'px');
    document.documentElement.style.setProperty('--top', (vv ? vv.offsetTop : 0) + 'px');
    if (S.term && !$('term').hidden) layoutTerm();
    if (!$('grid').hidden) fitGridTerms();
  };
  if (vv) { vv.addEventListener('resize', apply); vv.addEventListener('scroll', apply); }
  window.addEventListener('resize', apply);
  apply();
}

// ---------- API ----------

class AuthError extends Error {}

async function api(path, body) {
  const opt = { credentials: 'same-origin', cache: 'no-store', headers: {} };
  if (body !== undefined) {
    opt.method = 'POST';
    opt.headers['Content-Type'] = 'application/json';
    opt.headers['X-GT-Request'] = '1';
    if (S.csrf) opt.headers['X-GT-CSRF'] = S.csrf;
    opt.body = JSON.stringify(body);
  }
  const r = await fetch(path, opt);
  if (r.status === 401) { lockNow(); throw new AuthError('signed out'); }
  const ct = r.headers.get('content-type') || '';
  const data = ct.includes('json') ? await r.json() : await r.text();
  if (r.status === 403) throw new Error((typeof data === 'string' && data && data.length < 120) ? data : 'Not allowed (Cloudflare sign-in may have expired: reload the page)');
  if (!r.ok) throw new Error((data && data.error) || (typeof data === 'string' ? data : 'Request failed'));
  return data;
}

// ---------- passkeys ----------

const b64u = {
  dec(s) {
    s = s.replace(/-/g, '+').replace(/_/g, '/');
    while (s.length % 4) s += '=';
    return Uint8Array.from(atob(s), (c) => c.charCodeAt(0)).buffer;
  },
  enc(buf) {
    const b = new Uint8Array(buf);
    let s = '';
    for (let i = 0; i < b.length; i++) s += String.fromCharCode(b[i]);
    return btoa(s).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  },
};

function creationOptions(o) {
  const pk = structuredClone(o.publicKey);
  pk.challenge = b64u.dec(pk.challenge);
  pk.user.id = b64u.dec(pk.user.id);
  if (pk.excludeCredentials) pk.excludeCredentials = pk.excludeCredentials.map((c) => ({ ...c, id: b64u.dec(c.id) }));
  return { publicKey: pk };
}

function requestOptions(o) {
  const pk = structuredClone(o.publicKey);
  pk.challenge = b64u.dec(pk.challenge);
  if (pk.allowCredentials) pk.allowCredentials = pk.allowCredentials.map((c) => ({ ...c, id: b64u.dec(c.id) }));
  return { publicKey: pk };
}

function regJSON(c) {
  return {
    id: c.id, rawId: b64u.enc(c.rawId), type: c.type,
    response: {
      attestationObject: b64u.enc(c.response.attestationObject),
      clientDataJSON: b64u.enc(c.response.clientDataJSON),
      transports: c.response.getTransports ? c.response.getTransports() : undefined,
    },
    extensions: c.getClientExtensionResults ? c.getClientExtensionResults() : {},
  };
}

function authJSON(c) {
  return {
    id: c.id, rawId: b64u.enc(c.rawId), type: c.type,
    response: {
      authenticatorData: b64u.enc(c.response.authenticatorData),
      clientDataJSON: b64u.enc(c.response.clientDataJSON),
      signature: b64u.enc(c.response.signature),
      userHandle: c.response.userHandle ? b64u.enc(c.response.userHandle) : null,
    },
    extensions: c.getClientExtensionResults ? c.getClientExtensionResults() : {},
  };
}

function deviceLabel() {
  const ua = navigator.userAgent;
  const os = /iPhone/.test(ua) ? 'iPhone' : /iPad/.test(ua) ? 'iPad' : /Android/.test(ua) ? 'Android' : /Mac/.test(ua) ? 'Mac' : /Windows/.test(ua) ? 'Windows' : /Linux/.test(ua) ? 'Linux' : 'device';
  const br = /Edg\//.test(ua) ? 'Edge' : /Firefox\//.test(ua) ? 'Firefox' : /Chrome\//.test(ua) ? 'Chrome' : /Safari\//.test(ua) ? 'Safari' : 'browser';
  return `${os} ${br}`;
}

function lockError(msg) { $('lock-error').textContent = msg || ''; }

async function unlock() {
  lockError('');
  if (!window.PublicKeyCredential) { lockError('This browser does not support passkeys.'); return; }
  try {
    const { ceremony, options } = await api('/api/login/start', {});
    const cred = await navigator.credentials.get(requestOptions(options));
    await api('/api/login/finish', { ceremony, credential: authJSON(cred) });
    await start();
  } catch (e) {
    if (!(e instanceof AuthError)) lockError(e.name === 'NotAllowedError' ? 'Cancelled or timed out. Try again.' : e.message);
  }
}

async function addDevice(ev) {
  ev.preventDefault();
  lockError('');
  if (!window.PublicKeyCredential) { lockError('This browser does not support passkeys.'); return; }
  try {
    const { ceremony, options } = await api('/api/register/start', { code: $('add-code').value });
    const cred = await navigator.credentials.create(creationOptions(options));
    await api('/api/register/finish', { ceremony, credential: regJSON(cred), label: $('add-label').value.trim() || deviceLabel() });
    $('add-code').value = '';
    await start();
  } catch (e) {
    if (!(e instanceof AuthError)) lockError(e.name === 'NotAllowedError' ? 'Cancelled or timed out. Try again.' : e.message);
  }
}

function showLock() {
  closeTerm();
  stopGrid();
  stopPolling();
  S.csrf = null;
  // Nothing from the terminals may stay on screen or in memory.
  $('hist').hidden = true;
  $('hist-text').textContent = '';
  histPlain = '';
  $('cards').textContent = '';
  $('grid').textContent = '';
  $('t-title').textContent = '';
  $('t-sub').textContent = '';
  $('type').value = '';
  S.windows = [];
  S.order = [];
  S.flat = [];
  S.viewers = {};
  const me = S.me || {};
  $('lock-email').textContent = me.email ? `Signed in to Cloudflare as ${me.email}` : '';
  const signin = !!me.hasPasskey;
  $('lock-signin').hidden = !signin;
  $('lock-add').hidden = signin;
  $('btn-show-signin').hidden = !me.hasPasskey;
  if (!$('add-label').value) $('add-label').value = deviceLabel();
  show('lock');
}

async function lockNow(serverToo) {
  showLock();
  if (serverToo) { try { await api('/api/logout', {}); } catch (_) { /* already out */ } }
  try { S.me = await api('/api/me'); } catch (_) { /* keep old */ }
  showLock();
}

// ---------- pane list ----------

function tabsOf(node, out, win) {
  if (!node) return;
  if (node.split) { tabsOf(node.a, out, win); tabsOf(node.b, out, win); return; }
  for (const t of node.tabs || []) out.push({ ...t, window: win, pane: node.pane });
}

function allTabs() {
  const out = [];
  for (const w of S.windows) tabsOf(w.layout, out, w.window);
  return out;
}

function baseName(p) {
  if (!p || p === '~') return '~';
  const parts = p.replace(/\/+$/, '').split('/');
  return parts[parts.length - 1] || '/';
}

function what(t) {
  if (t.command) return t.title ? `▸ ${t.command} · ${t.title}` : `▸ ${t.command}`;
  return t.branch ? '' : 'shell';
}

async function refreshPanes() {
  const d = await api('/api/panes');
  S.windows = d.windows || [];
  S.viewers = d.viewers || {};
  const tabs = allTabs();
  // Swiping follows gridterm's own order, which does not jump around.
  S.flat = tabs;
  // The list: panes that need you first, then gridterm's order.
  S.order = tabs.map((t, i) => ({ t, i })).sort((a, b) => (b.t.attention - a.t.attention) || (a.i - b.i)).map((x) => x.t);
  return tabs;
}

function renderCards() {
  const box = $('cards');
  box.textContent = '';
  const multi = S.windows.length > 1;
  let lastWin = null;
  const att = S.order.filter((t) => t.attention);
  if (att.length) box.append(el('div', 'group', 'Needs you'));
  const list = att.concat(S.order.filter((t) => !t.attention));
  let inRest = false;
  for (const t of list) {
    if (!t.attention && !inRest) {
      inRest = true;
      lastWin = null;
    }
    if (!t.attention && (multi || att.length) && t.window !== lastWin) {
      box.append(el('div', 'group', multi ? `Window ${t.window}` : 'All tabs'));
      lastWin = t.window;
    }
    const c = el('button', 'card' + (t.attention ? ' attention' : ''));
    const r1 = el('div', 'row1');
    r1.append(el('span', 'folder', baseName(t.cwd)));
    if (t.attention) r1.append(el('span', 'badge att', 'NEEDS YOU'));
    if (S.viewers[t.session]) r1.append(el('span', 'badge rem', 'OPEN'));
    c.append(r1);
    c.append(el('div', 'path', t.cwd + (t.branch ? `   ⎇ ${t.branch}` : '')));
    const w = what(t);
    if (w) c.append(el('div', 'what', w));
    c.addEventListener('click', () => openTerm(t.session));
    box.append(c);
  }
  $('empty').hidden = list.length > 0;
}

// ---------- grid (tablet / laptop) ----------

const wide = () => window.matchMedia('(min-width: 768px) and (min-height: 500px)').matches;

// Only what changes the cells: not titles, attention or split sizes
// (resizing the desktop window must not reconnect every cell).
const GRID_SKIP = new Set(['attention', 'command', 'title', 'cwd', 'branch', 'focused', 'ratio', 'private']);
function gridWindow() {
  return S.windows.find((w) => w.window === S.gridWin) || S.windows[0];
}
function gridKey() {
  const w = gridWindow();
  return w ? JSON.stringify([w.window, w.layout], (k, v) => (GRID_SKIP.has(k) ? undefined : v)) : '';
}
let lastGridKey = '';

function renderWinChips() {
  const box = $('win-chips');
  box.textContent = '';
  box.hidden = S.windows.length < 2;
  if (box.hidden) return;
  const cur = gridWindow();
  S.windows.forEach((w, i) => {
    const b = el('button', 'chip' + (w === cur ? ' on' : ''), `Window ${i + 1}`);
    b.type = 'button';
    b.addEventListener('click', () => { S.gridWin = w.window; poll(); });
    box.append(b);
  });
}

function setRatios(dom, node) {
  if (!node || !node.split || !dom) return;
  const [a, b] = dom.children;
  a.style.flex = `${node.ratio} 1 0`;
  b.style.flex = `${1 - node.ratio} 1 0`;
  setRatios(a, node.a);
  setRatios(b, node.b);
}

function buildGridNode(node) {
  if (node.split) {
    const d = el('div', 'split ' + (node.split === 'h' ? 'h' : 'v'));
    const a = buildGridNode(node.a);
    const b = buildGridNode(node.b);
    d.append(a, b);
    return d;
  }
  const t = node.tabs[Math.min(node.active || 0, node.tabs.length - 1)];
  const cell = el('div', 'cell');
  cell.dataset.session = t.session;
  const title = el('div', 'ctitle');
  cell.append(title, el('div', 'cterm'));
  cell.addEventListener('click', () => openTerm(t.session));
  return cell;
}

function renderGrid() {
  const g = $('grid');
  renderWinChips();
  const w = gridWindow();
  const key = gridKey();
  if (key !== lastGridKey) {
    stopGrid();
    g.textContent = '';
    if (w) g.append(buildGridNode(w.layout));
    lastGridKey = key;
    for (const cell of g.querySelectorAll('.cell')) startGridTerm(cell);
  }
  if (w) { setRatios(g.firstElementChild, w.layout); fitGridTerms(); }
  const bySession = new Map(allTabs().map((t) => [t.session, t]));
  for (const cell of g.querySelectorAll('.cell')) {
    const t = bySession.get(cell.dataset.session);
    if (!t) continue;
    cell.classList.toggle('attention', !!t.attention);
    const title = cell.querySelector('.ctitle');
    title.textContent = '';
    title.append(el('span', '', t.cwd + (t.branch ? `  ⎇ ${t.branch}` : '') + (t.command ? `  ▸ ${t.command}` : '')));
    if (t.attention) title.append(el('span', 'badge att', 'NEEDS YOU'));
  }
}

function startGridTerm(cell) {
  if (!window.Terminal) return;
  const host = cell.querySelector('.cterm');
  const term = new window.Terminal({
    fontFamily: FONT, fontSize: 10, theme: THEME, disableStdin: true, cursorBlink: false, scrollback: 0,
    linkHandler: { activate() { /* links open from the full view only */ } },
  });
  term.open(host);
  const ent = { term, host, ws: null, size: { cols: 80, rows: 24 }, closed: false };
  S.gridTerms.set(cell.dataset.session, ent);
  const connect = () => {
    if (ent.closed) return;
    const ws = new WebSocket(wsURL(cell.dataset.session, false, false));
    ws.binaryType = 'arraybuffer';
    ent.ws = ws;
    ws.onmessage = (m) => {
      if (typeof m.data === 'string') {
        const d = JSON.parse(m.data);
        if (d.t === 'size') { ent.size = { cols: d.cols, rows: d.rows }; fitOne(ent); }
      } else term.write(new Uint8Array(m.data));
    };
    ws.onclose = () => { if (!ent.closed && !document.hidden) setTimeout(connect, 3000); };
  };
  connect();
}

function fitOne(ent) {
  const w = ent.host.clientWidth, h = ent.host.clientHeight;
  if (!w || !h) return;
  const byW = w / (ent.size.cols * charRatio());
  const byH = h / (ent.size.rows * 1.2);
  const fs = Math.max(3, Math.floor(Math.min(byW, byH) * 2) / 2);
  ent.term.options.fontSize = fs;
  ent.term.resize(ent.size.cols, ent.size.rows);
}

function fitGridTerms() { for (const ent of S.gridTerms.values()) fitOne(ent); }

function stopGrid() {
  for (const ent of S.gridTerms.values()) {
    ent.closed = true;
    try { ent.ws && ent.ws.close(); } catch (_) { /* gone */ }
    ent.term.dispose();
  }
  S.gridTerms.clear();
  lastGridKey = '';
}

// ---------- polling ----------

async function poll() {
  try {
    await refreshPanes();
    if (!$('list').hidden) {
      if (wide() && S.windows.length) {
        $('cards').hidden = true;
        $('grid').hidden = false;
        $('empty').hidden = true;
        renderGrid();
      } else {
        if (!$('grid').hidden) { stopGrid(); $('grid').hidden = true; }
        $('cards').hidden = false;
        renderCards();
      }
    }
    if (!$('term').hidden) updateTermTitle();
  } catch (e) {
    if (!(e instanceof AuthError)) toast(e.message);
  }
}

function startPolling() {
  stopPolling();
  poll();
  S.pollTimer = setInterval(() => { if (!document.hidden) poll(); }, 3000);
}

function stopPolling() { clearInterval(S.pollTimer); S.pollTimer = 0; }

// ---------- terminal view ----------

let ratioCache = 0;
function charRatio() {
  if (ratioCache) return ratioCache;
  const c = document.createElement('canvas').getContext('2d');
  c.font = `100px ${FONT}`;
  ratioCache = c.measureText('WWWWWWWWWW').width / 1000 || 0.6;
  return ratioCache;
}

function wsURL(session, control, fit) {
  const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
  return `${proto}//${location.host}/ws/term/${encodeURIComponent(session)}?mode=${control ? 'control' : 'view'}&fit=${fit ? 1 : 0}`;
}

function currentTab() { return allTabs().find((t) => t.session === S.current); }

function updateTermTitle() {
  const t = currentTab();
  if (!t) return;
  $('t-title').textContent = baseName(t.cwd) + (t.command ? `  ▸ ${t.command}` : '');
  $('t-sub').textContent = t.cwd + (t.branch ? `   ⎇ ${t.branch}` : '') + (t.title ? `   · ${t.title}` : '');
}

function layoutTerm() {
  if (!S.term) return;
  const wrap = $('t-wrap');
  const w = wrap.clientWidth;
  if (!w) return;
  if (S.fit) {
    const fs = 13 * S.scale;
    const cols = Math.max(20, Math.floor(w / (fs * charRatio())));
    const rows = Math.max(5, Math.floor(wrap.clientHeight / (fs * 1.2)));
    if (cols === S.size.cols && rows === S.size.rows) {
      S.term.options.fontSize = Math.max(6, Math.round(fs * 2) / 2);
      S.term.resize(cols, rows);
      return;
    }
    // The window has another size (the desktop was used, or the phone
    // turned). Ask for the phone's size only when the phone is being used,
    // so the phone and the desktop do not fight over it; meanwhile show the
    // window as it is.
    if (S.fitAsk) { S.fitAsk = false; sendJSON({ t: 'resize', cols, rows }); }
  }
  // Desktop size kept: scale the font so the whole width fits; pinch zooms.
  const fit = w / (S.size.cols * charRatio());
  const fs = Math.max(3, Math.floor(fit * S.scale * 2) / 2);
  S.term.options.fontSize = fs;
  S.term.resize(S.size.cols, S.size.rows);
}

function sendJSON(o) {
  if (S.ws && S.ws.readyState === 1) S.ws.send(JSON.stringify(o));
}

// Input in pieces the server accepts (it refuses more than 64 KB at once).
function sendInput(d) {
  if (S.fit) { S.fitAsk = true; layoutTerm(); }
  const STEP = 16384;
  for (let i = 0; i < d.length; i += STEP) sendJSON({ t: 'in', d: d.slice(i, i + STEP) });
}

function sendKeys(d) {
  if (!S.control) { toast('Tap "Take control" to type'); return; }
  sendInput(d);
}

// Links in terminal output: say where they go before opening.
const LINKS = {
  activate(_e, text) {
    let u;
    try { u = new URL(text); } catch (_) { return; }
    if (u.protocol !== 'https:' && u.protocol !== 'http:') return;
    if (window.confirm(`Open this link?\n\n${u.hostname}\n\n${u.href.slice(0, 300)}`)) window.open(u.href, '_blank', 'noopener,noreferrer');
  },
};

function applySticky(d) {
  if (S.ctrl && d.length === 1) {
    const c = d.toUpperCase().charCodeAt(0);
    if (c >= 64 && c <= 95) d = String.fromCharCode(c - 64);
    else if (d === ' ') d = '\x00';
    else if (d === '?') d = '\x7f';
  }
  if (S.alt) d = '\x1b' + d;
  if (S.ctrl || S.alt) { S.ctrl = false; S.alt = false; renderKeyStates(); }
  return d;
}

function connect() {
  if (!S.current || !S.wsWanted) return;
  const ws = new WebSocket(wsURL(S.current, S.control, S.fit));
  ws.binaryType = 'arraybuffer';
  S.ws = ws;
  let opened = false;
  let steady = 0;
  ws.onopen = () => {
    opened = true;
    banner('');
    if (S.fit) S.fitAsk = true;
    // Back off again only once the connection has held for a while, so a
    // socket that opens and closes at once does not reconnect in a loop.
    steady = setTimeout(() => { S.retry = 0; }, 5000);
  };
  ws.onmessage = (m) => {
    if (typeof m.data === 'string') {
      let d;
      try { d = JSON.parse(m.data); } catch (_) { return; }
      if (d.t === 'size') {
        S.size = { cols: d.cols, rows: d.rows };
        // Fit mode: asks for the phone's size if this is not it yet.
        layoutTerm();
      } else if (d.t === 'screen') {
        S.screen = { alt: !!d.alt, mouse: !!d.mouse };
      }
    } else {
      S.term.write(new Uint8Array(m.data));
    }
  };
  ws.onclose = async () => {
    clearTimeout(steady);
    if (S.ws !== ws) return;
    S.ws = null;
    if (!S.wsWanted) return;
    try {
      const me = await api('/api/me');
      S.me = me;
      if (!me.signedIn) { showLock(); return; }
      await refreshPanes();
      if (!currentTab()) { toast('That tab was closed'); closeTerm(); backToList(); return; }
    } catch (_) { /* network down: keep trying */ }
    S.retry = Math.min(S.retry + 1, 5);
    banner(opened ? 'Reconnecting…' : 'Cannot connect, retrying…');
    setTimeout(() => { if (S.wsWanted && !S.ws && !document.hidden) connect(); }, 1000 * 2 ** (S.retry - 1));
  };
}

function openTerm(session) {
  if (!window.Terminal) { toast('Terminal failed to load'); return; }
  closeTerm();
  stopGrid();
  S.current = session;
  S.control = false;
  S.fit = false;
  S.ctrl = S.alt = false;
  S.size = { cols: 80, rows: 24 };
  S.screen = { alt: false, mouse: false };
  show('term');
  $('t-box').textContent = '';
  S.term = new window.Terminal({
    fontFamily: FONT, fontSize: 10, theme: THEME, cursorBlink: false, scrollback: 0,
    allowProposedApi: false, convertEol: false, macOptionIsMeta: true, linkHandler: LINKS,
  });
  S.term.open($('t-box'));
  S.term.onData((d) => { if (S.control) sendInput(applySticky(d)); });
  // Bracketed-paste friendly, but the phone keyboard sends single chars.
  const ta = $('t-box').querySelector('textarea');
  if (ta) { ta.setAttribute('autocorrect', 'off'); ta.setAttribute('autocapitalize', 'off'); ta.setAttribute('spellcheck', 'false'); }
  renderMode();
  updateTermTitle();
  S.wsWanted = true;
  connect();
  history.replaceState(null, '', '#s=' + session);
}

function closeTerm() {
  S.wsWanted = false;
  if (S.ws) { try { S.ws.close(); } catch (_) { /* gone */ } }
  S.ws = null;
  if (S.term) { S.term.dispose(); S.term = null; }
  S.current = null;
  banner('');
}

function backToList() {
  closeTerm();
  history.replaceState(null, '', '#');
  show('list');
  poll();
}

function reconnect() {
  if (S.ws) { const old = S.ws; S.ws = null; try { old.close(); } catch (_) { /* gone */ } }
  S.term && S.term.reset();
  connect();
}

function renderMode() {
  const m = $('btn-mode');
  m.textContent = S.control ? 'Control' : 'Take control';
  m.classList.toggle('on', S.control);
  $('btn-fit').hidden = !S.control;
  $('btn-fit').classList.toggle('on', S.fit);
  $('controls').hidden = !S.control;
  if (S.term) S.term.options.disableStdin = !S.control;
  setTimeout(layoutTerm, 0);
}

function toggleControl() {
  S.control = !S.control;
  if (!S.control) S.fit = false;
  renderMode();
  reconnect();
  if (S.control) toast('You can type now. The desktop sees it too.');
}

function toggleFit() {
  S.fit = !S.fit;
  renderMode();
  reconnect();
}

const KEYS = [
  ['Esc', '\x1b'], ['Tab', '\t'], ['⇧Tab', '\x1b[Z'], ['Ctrl', 'ctrl'], ['Alt', 'alt'], ['|'],
  ['←', '\x1b[D'], ['↑', '\x1b[A'], ['↓', '\x1b[B'], ['→', '\x1b[C'], ['↵', '\r'], ['|'],
  ['^C', '\x03'], ['y', 'y'], ['n', 'n'], ['1', '1'], ['2', '2'], ['3', '3'], ['|'],
  ['/', '/'], ['|', '|'], ['~', '~'], ['-', '-'], ['^D', '\x04'], ['^Z', '\x1a'], ['^L', '\x0c'],
  ['Home', '\x1b[H'], ['End', '\x1b[F'], ['PgUp', '\x1b[5~'], ['PgDn', '\x1b[6~'],
];

function buildKeys() {
  const box = $('keys');
  box.textContent = '';
  KEYS.forEach(([label, seq], i) => {
    if (seq === undefined) { box.append(el('span', 'sep')); return; }
    const b = el('button', '', label);
    b.type = 'button';
    b.dataset.k = String(i);
    if (seq === 'ctrl' || seq === 'alt') b.dataset.sticky = seq;
    // Keep the phone keyboard open: do not take focus.
    b.addEventListener('pointerdown', (e) => e.preventDefault());
    b.addEventListener('click', () => {
      if (seq === 'ctrl') { S.ctrl = !S.ctrl; renderKeyStates(); return; }
      if (seq === 'alt') { S.alt = !S.alt; renderKeyStates(); return; }
      sendKeys(applySticky(seq));
    });
    box.append(b);
  });
}

function renderKeyStates() {
  for (const b of $('keys').querySelectorAll('[data-sticky]')) b.classList.toggle('on', b.dataset.sticky === 'ctrl' ? S.ctrl : S.alt);
}

async function sendTyped(ev) {
  ev.preventDefault();
  const ta = $('type');
  const text = ta.value;
  if (!S.current) return;
  try {
    await api('/api/paste', { session: S.current, text, enter: true });
    ta.value = '';
    autoGrow();
  } catch (e) {
    if (!(e instanceof AuthError)) toast(e.message);
  }
}

function autoGrow() {
  const ta = $('type');
  ta.style.height = 'auto';
  ta.style.height = Math.min(ta.scrollHeight, window.innerHeight * 0.3) + 'px';
}

// Swipe left/right: next/previous tab. Pinch: font size. Double-tap: fit.
// Drag up/down: move over a zoomed-in screen first; past its edge, scroll a
// full-screen program (control mode), or open the scroll-back view.

// Full-screen programs (some coding agents, less, vim) keep their own history, which
// tmux does not have. Scroll them as a terminal does: with the mouse wheel if
// they take the mouse, else with the arrow keys. Returns the pixels used.
function scrollProgram(px) {
  const line = Math.max(4, (S.term ? S.term.options.fontSize : 10) * 1.2);
  const step = S.screen.mouse ? Math.max(12, 3 * line) : Math.max(8, line);
  const n = Math.min(20, Math.floor(Math.abs(px) / step));
  if (!n) return 0;
  const older = px > 0;
  const at = `${Math.ceil(S.size.cols / 2)};${Math.ceil(S.size.rows / 2)}M`;
  const one = S.screen.mouse ? `\x1b[<${older ? 64 : 65};${at}` : (older ? '\x1b[A' : '\x1b[B');
  sendInput(one.repeat(n));
  return Math.sign(px) * n * step;
}

function setupGestures() {
  const wrap = $('t-wrap');
  let drag = null, glide = 0;
  const canScroll = () => S.current && S.control && S.screen.alt;
  // What a one-finger drag does, decided on its first move (the browser
  // takes the drag over if that move is not claimed).
  const dragKind = (dx, dy) => {
    if (Math.abs(dy) <= Math.abs(dx)) return '';
    const older = dy > 0;
    const edge = older ? wrap.scrollTop <= 0 : wrap.scrollTop + wrap.clientHeight >= wrap.scrollHeight - 1;
    if (!edge) return '';
    if (S.screen.alt) return S.control ? 'program' : 'locked';
    return older ? 'history' : '';
  };
  const dragMove = (e) => {
    const t = e.touches[0];
    if (!drag) {
      const dy = t.clientY - start.y;
      drag = { kind: dragKind(t.clientX - start.x, dy), y: start.y, at: performance.now(), v: 0, rest: 0, opened: false };
    }
    if (!drag.kind) return;
    if (e.cancelable) e.preventDefault();
    const now = performance.now();
    const d = t.clientY - drag.y;
    drag.v = 0.6 * drag.v + 0.4 * (d / Math.max(1, now - drag.at));
    drag.y = t.clientY;
    drag.at = now;
    if (drag.kind === 'program') {
      if (!canScroll()) return;
      drag.rest += d;
      drag.rest -= scrollProgram(drag.rest);
    } else if (drag.kind === 'history') {
      if (!drag.opened) {
        if (t.clientY - start.y > 40) { drag.opened = true; openHistory(); }
      } else if (!$('hist').hidden) $('hist-text').scrollTop -= d; // the same drag goes on
    } else if (!drag.opened && Math.abs(t.clientY - start.y) > 40) {
      drag.opened = true;
      toast('Tap "Take control" to scroll this program');
    }
  };
  // Keep going after a flick.
  const flick = (d) => {
    if (d.kind !== 'program' || performance.now() - d.at > 80 || Math.abs(d.v) < 0.3) return;
    const session = S.current;
    let v = Math.max(-4, Math.min(4, d.v)), rest = d.rest, last = performance.now();
    const tick = (now) => {
      const dt = Math.min(50, Math.max(0, now - last));
      last = now;
      if (S.current !== session || !canScroll()) return;
      rest += v * dt;
      rest -= scrollProgram(rest);
      v *= Math.exp(-dt / 325);
      if (Math.abs(v) > 0.05) glide = requestAnimationFrame(tick);
    };
    glide = requestAnimationFrame(tick);
  };
  let start = null, pinch = null, lastTap = 0;
  const dist = (t) => Math.hypot(t[0].clientX - t[1].clientX, t[0].clientY - t[1].clientY);
  wrap.addEventListener('touchstart', (e) => {
    cancelAnimationFrame(glide);
    drag = null;
    if (e.touches.length === 2) { pinch = { d: dist(e.touches), s: S.scale }; start = null; return; }
    if (e.touches.length === 1) {
      const t = e.touches[0];
      start = { x: t.clientX, y: t.clientY, at: Date.now(), canX: wrap.scrollWidth <= wrap.clientWidth + 2 };
    }
  }, { passive: true });
  wrap.addEventListener('touchmove', (e) => {
    if (pinch && e.touches.length === 2) {
      e.preventDefault();
      S.scale = Math.min(4, Math.max(0.5, pinch.s * dist(e.touches) / pinch.d));
      layoutTerm();
    } else if (start && e.touches.length === 1) dragMove(e);
  }, { passive: false });
  wrap.addEventListener('touchcancel', () => { start = drag = pinch = null; });
  wrap.addEventListener('touchend', (e) => {
    if (pinch) {
      if (e.touches.length === 0) { store.set('gt.scale', S.scale); pinch = null; if (S.fit) layoutTerm(); }
      return;
    }
    if (!start || e.changedTouches.length !== 1) return;
    const t = e.changedTouches[0];
    const dx = t.clientX - start.x, dy = t.clientY - start.y, dt = Date.now() - start.at;
    const s0 = start, d0 = drag;
    start = drag = null;
    if (d0 && d0.kind) { flick(d0); return; }
    if (Math.abs(dx) < 10 && Math.abs(dy) < 10 && dt < 300) {
      if (Date.now() - lastTap < 320) { S.scale = 1; store.set('gt.scale', 1); layoutTerm(); lastTap = 0; } else lastTap = Date.now();
      return;
    }
    if (dt > 700) return;
    if (s0.canX && Math.abs(dx) > 70 && Math.abs(dx) > 2 * Math.abs(dy)) { step(dx < 0 ? 1 : -1); }
  });
}

function step(dir) {
  const list = S.flat;
  if (list.length < 2 || !S.current) return;
  const i = list.findIndex((t) => t.session === S.current);
  const n = list[(i + dir + list.length) % list.length];
  openTerm(n.session);
  toast(`${baseName(n.cwd)}${n.command ? '  ▸ ' + n.command : ''}`, 1200);
}

// ---------- scroll-back (ANSI → HTML, no innerHTML) ----------

const PAL = ['#171421', '#c01c28', '#26a269', '#a2734c', '#12488b', '#a347ba', '#2aa1b3', '#d0cfcc',
  '#5e5c64', '#f66151', '#33da7a', '#e9ad0c', '#2a7bde', '#c061cb', '#33c7de', '#ffffff'];
function xcolor(n) {
  if (n < 16) return PAL[n];
  if (n < 232) { const v = [0, 95, 135, 175, 215, 255]; n -= 16; return `rgb(${v[Math.floor(n / 36)]},${v[Math.floor(n / 6) % 6]},${v[n % 6]})`; }
  const g = 8 + (n - 232) * 10;
  return `rgb(${g},${g},${g})`;
}

function ansiToNodes(text) {
  const frag = document.createDocumentFragment();
  let st = {};
  const re = /\x1b\[([0-9;:]*)m|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[@-Z\\-_]|\x1b\[[0-9;?]*[A-Za-z]/g;
  let last = 0, m;
  const push = (s) => {
    if (!s) return;
    if (!st.fg && !st.bg && !st.b && !st.i && !st.u && !st.d && !st.inv) { frag.append(document.createTextNode(s)); return; }
    const span = document.createElement('span');
    span.textContent = s;
    let fg = st.fg, bg = st.bg;
    if (st.inv) { [fg, bg] = [bg || '#1e1e1e', fg || '#f0eff4']; }
    if (fg) span.style.color = fg;
    if (bg) span.style.background = bg;
    if (st.b) span.style.fontWeight = 'bold';
    if (st.i) span.style.fontStyle = 'italic';
    if (st.u) span.style.textDecoration = 'underline';
    if (st.d) span.style.opacity = '0.7';
    frag.append(span);
  };
  while ((m = re.exec(text))) {
    push(text.slice(last, m.index));
    last = re.lastIndex;
    if (m[1] === undefined) continue;
    const p = m[1] === '' ? [0] : m[1].split(/[;:]/).map((x) => parseInt(x, 10) || 0);
    for (let i = 0; i < p.length; i++) {
      const c = p[i];
      if (c === 0) st = {};
      else if (c === 1) st.b = true;
      else if (c === 2) st.d = true;
      else if (c === 3) st.i = true;
      else if (c === 4) st.u = true;
      else if (c === 7) st.inv = true;
      else if (c === 22) { st.b = false; st.d = false; }
      else if (c === 23) st.i = false;
      else if (c === 24) st.u = false;
      else if (c === 27) st.inv = false;
      else if (c >= 30 && c <= 37) st.fg = PAL[c - 30];
      else if (c === 39) st.fg = null;
      else if (c >= 40 && c <= 47) st.bg = PAL[c - 40];
      else if (c === 49) st.bg = null;
      else if (c >= 90 && c <= 97) st.fg = PAL[c - 82];
      else if (c >= 100 && c <= 107) st.bg = PAL[c - 92];
      else if ((c === 38 || c === 48) && p[i + 1] === 5) { const col = xcolor(p[i + 2] & 255); if (c === 38) st.fg = col; else st.bg = col; i += 2; }
      else if ((c === 38 || c === 48) && p[i + 1] === 2) { const col = `rgb(${p[i + 2] & 255},${p[i + 3] & 255},${p[i + 4] & 255})`; if (c === 38) st.fg = col; else st.bg = col; i += 4; }
    }
  }
  push(text.slice(last));
  return frag;
}

let histPlain = '';
async function openHistory() {
  if (!S.current) return;
  try {
    const text = await api(`/api/history/${encodeURIComponent(S.current)}?lines=3000`);
    histPlain = String(text).replace(/\x1b\[[0-9;:?]*[A-Za-z]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g, '');
    const pre = $('hist-text');
    pre.textContent = '';
    pre.append(ansiToNodes(String(text).replace(/\n+$/, '\n')));
    $('hist').hidden = false;
    pre.scrollTop = pre.scrollHeight;
    if (S.screen.alt) toast(S.control ? 'Only this screen: the program keeps its own history. Drag the terminal to scroll it.' : 'Only this screen: the program keeps its own history. Take control, then drag to scroll it.', 5000);
  } catch (e) {
    if (!(e instanceof AuthError)) toast(e.message);
  }
}

// ---------- notifications ----------

function urlKey(b64) {
  return new Uint8Array(b64u.dec(b64));
}

async function pushSubscription() {
  const reg = await navigator.serviceWorker.register('/sw.js');
  await navigator.serviceWorker.ready;
  return { reg, sub: await reg.pushManager.getSubscription() };
}

function notifyIcon(on) { $('btn-notify').textContent = on ? '🔔' : '🔕'; }

// The bell turns notifications on, or off for this device.
async function toggleNotifications() {
  if (!S.me || !S.me.pushKey) { toast('Notifications are turned off on the server'); return; }
  if (!('serviceWorker' in navigator) || !('PushManager' in window)) {
    const ios = /iPhone|iPad/.test(navigator.userAgent);
    toast(ios ? 'On iPhone: Share → Add to Home Screen, then open gridterm from there' : 'This browser cannot show notifications', 5000);
    return;
  }
  try {
    if (Notification.permission === 'granted') {
      const { sub } = await pushSubscription();
      if (sub) {
        await api('/api/push/unsubscribe', { endpoint: sub.endpoint });
        await sub.unsubscribe();
        notifyIcon(false);
        toast('Notifications off on this device');
        return;
      }
    }
    const perm = await Notification.requestPermission();
    if (perm !== 'granted') { toast('Notifications are blocked for this site'); return; }
    const { reg, sub } = await pushSubscription();
    const s2 = sub || await reg.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: urlKey(S.me.pushKey) });
    await api('/api/push/subscribe', { subscription: s2.toJSON() });
    toast('Notifications on: you will hear when a pane needs you');
    notifyIcon(true);
  } catch (e) {
    if (!(e instanceof AuthError)) toast('Notifications: ' + e.message, 4000);
  }
}

// After signing in: send the server this device's current subscription
// again (browsers renew them, and the server ties it to this passkey).
async function refreshPush() {
  if (!S.me.pushKey || !('serviceWorker' in navigator) || !('PushManager' in window) || Notification.permission !== 'granted') {
    notifyIcon(false);
    return;
  }
  try {
    const { sub } = await pushSubscription();
    notifyIcon(!!sub);
    if (sub) await api('/api/push/subscribe', { subscription: sub.toJSON() });
  } catch (_) { /* stays as it is */ }
}

// ---------- start ----------

function wire() {
  $('btn-unlock').addEventListener('click', unlock);
  $('lock-add').addEventListener('submit', addDevice);
  $('btn-show-add').addEventListener('click', () => { $('lock-signin').hidden = true; $('lock-add').hidden = false; lockError(''); });
  $('btn-show-signin').addEventListener('click', () => { $('lock-add').hidden = true; $('lock-signin').hidden = false; lockError(''); });
  $('btn-lock').addEventListener('click', () => lockNow(true));
  $('btn-notify').addEventListener('click', toggleNotifications);
  $('btn-back').addEventListener('click', backToList);
  $('btn-mode').addEventListener('click', toggleControl);
  $('btn-fit').addEventListener('click', toggleFit);
  $('btn-hist').addEventListener('click', openHistory);
  $('btn-hist-close').addEventListener('click', () => { $('hist').hidden = true; $('hist-text').textContent = ''; });
  $('btn-hist-copy').addEventListener('click', async () => {
    try { await navigator.clipboard.writeText(histPlain); toast('Copied'); } catch (_) { toast('Copy failed: select the text instead'); }
  });
  $('typebar').addEventListener('submit', sendTyped);
  $('type').addEventListener('input', autoGrow);
  $('type').addEventListener('keydown', (e) => { if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) { e.preventDefault(); $('typebar').requestSubmit(); } });
  buildKeys();
  setupGestures();

  // Ping while visible (the grid's cells too); lock after a while in the
  // background.
  setInterval(() => {
    if (document.hidden) return;
    sendJSON({ t: 'ping' });
    for (const ent of S.gridTerms.values()) if (ent.ws && ent.ws.readyState === 1) ent.ws.send('{"t":"ping"}');
  }, 30000);
  document.addEventListener('visibilitychange', () => {
    if (document.hidden) {
      S.hiddenAt = Date.now();
      // No terminal stays connected while nobody can see it.
      if (S.ws) { const old = S.ws; S.ws = null; try { old.close(); } catch (_) { /* gone */ } }
      stopGrid();
      return;
    }
    const away = S.hiddenAt ? (Date.now() - S.hiddenAt) / 1000 : 0;
    S.hiddenAt = 0;
    if (S.me && S.me.signedIn !== false && away > (S.me.lockSecs || 300) && $('lock').hidden) { lockNow(true); return; }
    if (S.current && !S.ws && S.wsWanted) { S.term && S.term.reset(); connect(); }
    if ($('lock').hidden) poll();
  });
  // Restored from the back/forward cache: start over, from the server.
  window.addEventListener('pageshow', (e) => { if (e.persisted) location.reload(); });
  window.addEventListener('pagehide', () => { closeTerm(); stopGrid(); });
  if ('serviceWorker' in navigator) {
    navigator.serviceWorker.addEventListener('message', (e) => {
      const s = e.data && e.data.open;
      if (typeof s === 'string' && /^gt-[0-9a-f]{10}$/.test(s) && $('lock').hidden) openTerm(s);
    });
  }
  window.addEventListener('hashchange', routeHash);
  window.matchMedia('(min-width: 768px)').addEventListener('change', () => { if (!$('list').hidden) { stopGrid(); poll(); } });
}

function routeHash() {
  const m = /^#s=(gt-[0-9a-f]{10})$/.exec(location.hash);
  if (m && $('lock').hidden && S.current !== m[1]) openTerm(m[1]);
}

async function start() {
  try {
    S.me = await api('/api/me');
  } catch (e) {
    show('lock');
    lockError(e.message);
    return;
  }
  if (!S.me.signedIn) { showLock(); return; }
  S.csrf = S.me.csrf;
  lockError('');
  show('list');
  startPolling();
  refreshPush();
  await poll();
  routeHash();
}

trackViewport();
wire();
start();
