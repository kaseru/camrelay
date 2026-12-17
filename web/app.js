// camrelay web app: login, camera grid, full-screen view, account. Admin pages live in admin.js.
import { Player, canPlay, isOldIphone } from './player.js';
import { canInstall, installCard, openInstall } from './install.js';

// ------------------------------------------------------------------ helpers

export const $ = (sel, root = document) => root.querySelector(sel);

const SVG = {
  camera: '<path d="M14.5 4h-5L7 7H4a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2V9a2 2 0 0 0-2-2h-3l-2.5-3z"/><circle cx="12" cy="13" r="3"/>',
  settings: '<path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z"/><circle cx="12" cy="12" r="3"/>',
  user: '<circle cx="12" cy="8" r="4"/><path d="M4 21a8 8 0 0 1 16 0"/>',
  users: '<path d="M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><path d="M22 21v-2a4 4 0 0 0-3-3.87"/><path d="M16 3.13a4 4 0 0 1 0 7.75"/>',
  chevron: '<path d="m6 9 6 6 6-6"/>',
  back: '<path d="m15 18-6-6 6-6"/>',
  expand: '<path d="M15 3h6v6"/><path d="M9 21H3v-6"/><path d="M21 3l-7 7"/><path d="M3 21l7-7"/>',
  x: '<path d="M18 6 6 18"/><path d="m6 6 12 12"/>',
  plus: '<path d="M12 5v14"/><path d="M5 12h14"/>',
  server: '<rect x="2" y="3" width="20" height="8" rx="2"/><rect x="2" y="13" width="20" height="8" rx="2"/><path d="M6 7h.01"/><path d="M6 17h.01"/>',
  activity: '<path d="M22 12h-4l-3 9L9 3l-3 9H2"/>',
  logout: '<path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4"/><path d="m16 17 5-5-5-5"/><path d="M21 12H9"/>',
  key: '<circle cx="7.5" cy="15.5" r="5.5"/><path d="m21 2-9.6 9.6"/><path d="m15.5 7.5 3 3L22 7l-3-3"/>',
  up: '<path d="m18 15-6-6-6 6"/>',
  down: '<path d="m6 9 6 6 6-6"/>',
  edit: '<path d="M12 20h9"/><path d="M16.5 3.5a2.12 2.12 0 0 1 3 3L7 19l-4 1 1-4Z"/>',
  trash: '<path d="M3 6h18"/><path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6"/><path d="M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/>',
  plug: '<path d="M12 22v-5"/><path d="M9 8V2"/><path d="M15 8V2"/><path d="M18 8v5a4 4 0 0 1-4 4h-4a4 4 0 0 1-4-4V8Z"/>',
  alert: '<path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3"/><path d="M12 9v4"/><path d="M12 17h.01"/>',
  layout1: '<rect x="3" y="4" width="18" height="7" rx="1.5"/><rect x="3" y="13" width="18" height="7" rx="1.5"/>',
  layout2: '<rect x="3" y="4" width="7.5" height="7" rx="1.5"/><rect x="13.5" y="4" width="7.5" height="7" rx="1.5"/><rect x="3" y="13" width="7.5" height="7" rx="1.5"/><rect x="13.5" y="13" width="7.5" height="7" rx="1.5"/>',
  layout3: '<path d="M3 6h4M10 6h4M17 6h4M3 12h4M10 12h4M17 12h4M3 18h4M10 18h4M17 18h4" stroke-width="3.5" stroke-linecap="butt"/>',
  layout4: '<path d="M2.5 6h3M8 6h3M13.5 6h3M19 6h3M2.5 12h3M8 12h3M13.5 12h3M19 12h3M2.5 18h3M8 18h3M13.5 18h3M19 18h3" stroke-width="3" stroke-linecap="butt"/>',
  globe: '<circle cx="12" cy="12" r="10"/><path d="M2 12h20"/><path d="M12 2a15.3 15.3 0 0 1 4 10 15.3 15.3 0 0 1-4 10 15.3 15.3 0 0 1-4-10 15.3 15.3 0 0 1 4-10z"/>',
  smartphone: '<rect x="5" y="2" width="14" height="20" rx="2"/><path d="M12 18h.01"/>',
  monitor: '<rect x="2" y="3" width="20" height="14" rx="2"/><path d="M8 21h8"/><path d="M12 17v4"/>',
  share: '<path d="M12 3v12"/><path d="m8 7 4-4 4 4"/><path d="M5 12v7a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2v-7"/>',
  dots: '<circle cx="12" cy="5" r="1"/><circle cx="12" cy="12" r="1"/><circle cx="12" cy="19" r="1"/>',
  refresh: '<path d="M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8"/><path d="M21 3v5h-5"/><path d="M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16"/><path d="M8 16H3v5"/>',
  download: '<path d="M12 15V3"/><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><path d="m7 10 5 5 5-5"/>',
  copy: '<rect width="14" height="14" x="8" y="8" rx="2" ry="2"/><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/>',
  wifioff: '<path d="M12 20h.01"/><path d="M8.5 16.43a5 5 0 0 1 7 0"/><path d="M2 2l20 20"/><path d="M5 12.86a10 10 0 0 1 5.17-2.69"/><path d="M19 12.86a10 10 0 0 0-2-1.43"/><path d="M2 8.82a15 15 0 0 1 4.17-2.65"/><path d="M10.66 5c4.01-.36 8.14.9 11.34 3.76"/>',
};

export function icon(name, cls = 'icon') {
  const s = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  s.setAttribute('viewBox', '0 0 24 24');
  s.setAttribute('class', cls);
  s.setAttribute('aria-hidden', 'true');
  s.innerHTML = SVG[name] || '';
  return s;
}

// h('div.class#id', {attr}, children...) — text children are always text nodes (no HTML injection).
export function h(spec, attrs, ...kids) {
  const m = spec.match(/^([a-z0-9]+)?((?:[.#][\w-]+)*)$/i);
  const el = document.createElement(m[1] || 'div');
  for (const part of (m[2] || '').match(/[.#][\w-]+/g) || []) {
    if (part[0] === '.') el.classList.add(part.slice(1));
    else el.id = part.slice(1);
  }
  if (attrs && (typeof attrs !== 'object' || attrs instanceof Node || Array.isArray(attrs))) {
    kids.unshift(attrs);
    attrs = null;
  }
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v == null || v === false) continue;
    if (k.startsWith('on')) el.addEventListener(k.slice(2), v);
    else if (k === 'class') el.className += ' ' + v;
    else if (k in el && typeof v !== 'string') el[k] = v;
    else el.setAttribute(k, v === true ? '' : v);
  }
  const add = (c) => {
    if (c == null || c === false) return;
    if (Array.isArray(c)) c.forEach(add);
    else el.append(c instanceof Node ? c : document.createTextNode(String(c)));
  };
  kids.forEach(add);
  return el;
}

// ------------------------------------------------------------------ i18n

const dicts = {};
export let lang = 'en';

export function t(key, vars) {
  let s = (dicts[lang] && dicts[lang][key]) ?? (dicts.en && dicts.en[key]) ?? key;
  if (vars) s = s.replace(/\{(\w+)\}/g, (_, k) => (vars[k] ?? ''));
  return s;
}

async function loadLang(l) {
  // Relative to this script, i.e. this version's texts (see src/web.rs).
  const url = (code) => new URL(`./i18n/${code}.json`, import.meta.url);
  if (!dicts[l]) dicts[l] = await (await fetch(url(l))).json();
  if (l !== 'en' && !dicts.en) dicts.en = await (await fetch(url('en'))).json();
  lang = l;
  document.documentElement.lang = l;
}

export function errText(code) {
  const k = `err.${code}`;
  const s = t(k);
  return s === k ? t('err.generic') : s;
}

// ------------------------------------------------------------------ API

export class ApiError extends Error {
  constructor(code, status) {
    super(code);
    this.code = code;
    this.status = status;
  }
}

export async function api(path, body) {
  const opts = body === undefined
    ? { credentials: 'same-origin' }
    : {
        method: 'POST',
        credentials: 'same-origin',
        headers: { 'Content-Type': 'application/json', 'X-Requested-With': 'camrelay' },
        body: JSON.stringify(body),
      };
  let r;
  try {
    r = await fetch(path, opts);
  } catch (_) {
    throw new ApiError('network', 0);
  }
  let data = {};
  try { data = await r.json(); } catch (_) { /* empty body */ }
  if (r.status === 401 && !path.startsWith('/api/login') && path !== '/api/me') {
    state.me = null;
    route();
    throw new ApiError('unauthorized', 401);
  }
  if (!r.ok) throw new ApiError(data.error || 'generic', r.status);
  return data;
}

// ------------------------------------------------------------------ shared UI

export const state = { me: null, info: null, players: [] };

const app = () => $('#app');

export function toast(msg, kind = 'ok') {
  const box = $('#toasts');
  const el = h('div.toast', { role: 'status', class: kind === 'error' ? 'toast-error' : '' }, msg);
  box.append(el);
  setTimeout(() => el.remove(), kind === 'error' ? 6000 : 2500);
}

export function field(label, input, hint) {
  return h('label.field', h('span.field-label', label), input, hint ? h('span.field-hint', hint) : null);
}

export function button(text, opts = {}) {
  const b = h('button.btn', {
    type: opts.type || 'button',
    class: `btn-${opts.variant || 'outline'}${opts.size ? ' btn-' + opts.size : ''}`,
    onclick: opts.onclick,
    title: opts.title,
    'aria-label': opts.label,
    disabled: opts.disabled,
  }, opts.icon ? icon(opts.icon) : null, text ? h('span', text) : null);
  return b;
}

export function setBusy(btn, busy, busyText) {
  btn.disabled = busy;
  const span = btn.querySelector('span');
  if (span) {
    if (busy) {
      btn.dataset.text = span.textContent;
      span.textContent = busyText;
    } else if (btn.dataset.text) span.textContent = btn.dataset.text;
  }
}

// Modal dialog. content(el) builds the body; returns {close}.
export function dialog({ title, description, body, footer, size = 'md', onclose }) {
  const prev = document.activeElement;
  const close = () => {
    back.remove();
    document.removeEventListener('keydown', onKey);
    if (onclose) onclose();
    if (prev && prev.focus) prev.focus();
  };
  const onKey = (e) => {
    if (e.key === 'Escape') close();
  };
  const box = h('div.dialog', { role: 'dialog', 'aria-modal': 'true', 'aria-label': title, class: `dialog-${size}` },
    h('div.dialog-head',
      h('div.dialog-titles', h('h2.dialog-title', title), description ? h('p.dialog-desc', description) : null),
      button('', { icon: 'x', variant: 'ghost', size: 'icon', label: t('common.close'), onclick: () => close() })),
    h('div.dialog-body', body),
    footer ? h('div.dialog-foot', footer) : null);
  const back = h('div.backdrop', { onmousedown: (e) => { if (e.target === back) close(); } }, box);
  document.body.append(back);
  document.addEventListener('keydown', onKey);
  const first = box.querySelector('.dialog-body input, .dialog-body select, .dialog-body button');
  if (first) first.focus();
  return { close, box };
}

export function confirmDialog({ title, description, confirm, danger = true }) {
  return new Promise((resolve) => {
    let done = false;
    const finish = (v) => {
      if (done) return;
      done = true;
      d.close();
      resolve(v);
    };
    const d = dialog({
      title,
      description,
      size: 'sm',
      body: null,
      footer: [
        button(t('common.cancel'), { onclick: () => finish(false) }),
        button(confirm, { variant: danger ? 'danger' : 'primary', onclick: () => finish(true) }),
      ],
      onclose: () => { if (!done) { done = true; resolve(false); } },
    });
  });
}

export function badge(text, kind = 'neutral', dot = false) {
  return h('span.badge', { class: `badge-${kind}` }, dot ? h('span.dot') : null, text);
}

export const NVR_STATE_KIND = { online: 'success', auth: 'danger', unreachable: 'warning', disabled: 'neutral', unknown: 'neutral' };

export function nvrBadge(s) {
  return badge(t(`nvr.state.${s}`), NVR_STATE_KIND[s] || 'neutral', true);
}

function langSwitch(onChange) {
  const wrap = h('div.segmented', { role: 'group', 'aria-label': t('account.language') });
  for (const [code, name] of [['vi', 'Tiếng Việt'], ['en', 'English']]) {
    wrap.append(h('button', {
      type: 'button',
      class: code === lang ? 'on' : '',
      'aria-pressed': code === lang ? 'true' : 'false',
      onclick: () => onChange(code),
    }, name));
  }
  return wrap;
}

async function changeLang(code) {
  await loadLang(code);
  if (state.me) {
    api('/api/me/lang', { lang: code }).catch(() => {});
    state.me.lang = code;
  } else {
    localStorage.setItem('lang', code);
  }
  route();
}

export function header(title, { backTo, actions = [] } = {}) {
  return h('header.topbar',
    h('div.topbar-left',
      backTo
        ? h('a.btn.btn-ghost.btn-icon', { href: backTo, 'aria-label': t('common.back') }, icon('back'))
        : h('span.brand-mark', icon('camera')),
      h('h1.topbar-title', title)),
    h('div.topbar-right', actions));
}

// ------------------------------------------------------------------ auth screens

// "camrelay 0.2.10": product name and version number, the same in every language.
function versionLine(cls) {
  const v = state.info && state.info.version;
  return v ? h(`p.${cls}.muted.small`, `camrelay ${v}`) : null; // i18n-ok
}

function authCard(title, desc, form) {
  return h('main.auth',
    h('div.auth-top', langSwitch(changeLang)),
    h('div.auth-card',
      h('div.auth-brand', h('span.brand-mark', icon('camera')), h('span.brand-name', 'camrelay')),
      h('h1.auth-title', title),
      desc ? h('p.muted', desc) : null,
      form),
    versionLine('auth-version'));
}

// "Remember account": the browser keeps the user name and a remember token from the server
// (signed with the server's key; never the password) in localStorage. The sign-in screen trades
// the token for a session by itself, so nobody has to type the password again. Signing out
// (here, from another device, or by a password change elsewhere) ends it.
// v0.2.18 kept the password itself ({u, p}); it is swapped for a token on first use.
const SAVED_LOGIN_KEY = 'camrelay-login';
const AUTO_LOGIN_GAP = 30000; // ms: never loop if the server keeps rejecting the new cookie
let lastAutoLogin = 0;

function savedLogin() {
  try {
    const s = JSON.parse(localStorage.getItem(SAVED_LOGIN_KEY) || 'null');
    return s && typeof s.u === 'string' ? s : null;
  } catch (_) {
    return null;
  }
}

function saveLogin(u, token) {
  const s = token ? { u, t: token } : { u };
  try { localStorage.setItem(SAVED_LOGIN_KEY, JSON.stringify(s)); } catch (_) { /* storage full or blocked */ }
}

// Keep the user name, drop the token: after signing out, the next visit shows the form.
function forgetLoginToken() {
  const s = savedLogin();
  if (s) saveLogin(s.u);
}

// New remember token for this signed-in browser: forced after a password change or signing
// out other devices (they invalidate it), otherwise at most daily so it does not expire.
export async function refreshRemember(force = false) {
  const s = savedLogin();
  if (!s || !state.me || s.u !== state.me.username || !(s.t || s.p)) return;
  const issued = s.t ? parseInt(s.t.split('.')[4], 16) : 0;
  if (!force && s.t && Date.now() / 1000 - issued < 86400) return;
  try {
    const r = await api('/api/me/remember', { token: s.t || '' });
    saveLogin(s.u, r.remember);
  } catch (_) { /* keep the old one; try again next time */ }
}

async function signedIn(r) {
  state.me = r.user;
  if (r.user.lang && r.user.lang !== lang) await loadLang(r.user.lang);
  else if (!r.user.lang) api('/api/me/lang', { lang }).catch(() => {});
  route();
}

function loginView() {
  const saved = savedLogin();
  const user = h('input', { name: 'username', autocomplete: 'username', autocapitalize: 'none', spellcheck: 'false', required: true, value: saved ? saved.u : '' });
  const pass = h('input', { name: 'password', type: 'password', autocomplete: 'current-password', required: true });
  const remember = h('input', { type: 'checkbox', name: 'remember', checked: !!saved });
  const alert = h('div.alert', { role: 'alert', hidden: true });
  const submit = button(t('login.submit'), { type: 'submit', variant: 'primary', size: 'lg' });
  const showError = (code) => {
    alert.textContent = errText(code);
    alert.hidden = false;
  };
  const form = h('form.form', {
    onsubmit: async (e) => {
      e.preventDefault();
      alert.hidden = true;
      setBusy(submit, true, t('login.busy'));
      try {
        const name = user.value.trim();
        const r = await api('/api/login', { username: name, password: pass.value, remember: remember.checked });
        if (remember.checked) saveLogin(name, r.remember);
        else localStorage.removeItem(SAVED_LOGIN_KEY);
        location.hash = '#/';
        await signedIn(r);
      } catch (err) {
        showError(err.code);
        pass.value = '';
        pass.focus();
      } finally {
        setBusy(submit, false);
      }
    },
  }, alert, field(t('login.username'), user), field(t('login.password'), pass),
  h('label.check', remember, h('span', t('login.remember'))), submit);
  app().replaceChildren(authCard(t('login.title'), null, form));

  if (!saved || !(saved.t || saved.p) || Date.now() - lastAutoLogin < AUTO_LOGIN_GAP) {
    (saved ? pass : user).focus();
    return;
  }
  // Saved account: sign in without asking. The form stays visible, disabled, meanwhile.
  lastAutoLogin = Date.now();
  form.inert = true;
  setBusy(submit, true, t('login.auto'));
  const attempt = saved.t
    ? api('/api/login/remember', { token: saved.t })
    : api('/api/login', { username: saved.u, password: saved.p, remember: true });
  attempt.then((r) => {
    saveLogin(r.user.username, r.remember);
    return signedIn(r);
  }, (err) => {
    form.inert = false;
    setBusy(submit, false);
    // A rejected token or old saved password is useless; a network error or lockout is not.
    if (err.status === 401) saveLogin(saved.u);
    showError(err.status === 401 ? 'remember_expired' : err.code);
    pass.focus();
  });
}

function setupView() {
  if (!state.info.setup_allowed) {
    app().replaceChildren(authCard(t('setup.title'), null,
      h('div.alert.alert-warning', { role: 'alert' }, icon('alert'), h('span', t('setup.local_only')))));
    return;
  }
  const user = h('input', { name: 'username', autocomplete: 'username', autocapitalize: 'none', spellcheck: 'false', required: true, value: 'admin' });
  const pass = h('input', { name: 'password', type: 'password', autocomplete: 'new-password', required: true, minlength: 6 });
  const pass2 = h('input', { name: 'password2', type: 'password', autocomplete: 'new-password', required: true, minlength: 6 });
  const alert = h('div.alert', { role: 'alert', hidden: true });
  const submit = button(t('setup.submit'), { type: 'submit', variant: 'primary', size: 'lg' });
  const form = h('form.form', {
    onsubmit: async (e) => {
      e.preventDefault();
      alert.hidden = true;
      if (pass.value !== pass2.value) {
        alert.textContent = t('err.password_mismatch');
        alert.hidden = false;
        return;
      }
      setBusy(submit, true, t('common.saving'));
      try {
        await api('/api/setup', { username: user.value.trim(), password: pass.value, lang });
        await boot();
        location.hash = '#/admin/nvrs';
      } catch (err) {
        alert.textContent = errText(err.code);
        alert.hidden = false;
      } finally {
        setBusy(submit, false);
      }
    },
  }, alert,
  field(t('setup.username'), user),
  field(t('setup.password'), pass, t('setup.password_hint')),
  field(t('setup.password2'), pass2),
  submit);
  app().replaceChildren(authCard(t('setup.title'), t('setup.desc'), form));
  pass.focus();
}

// ------------------------------------------------------------------ account sheet

function accountSheet() {
  const me = state.me;
  const d = dialog({
    title: me.username,
    description: t(`role.${me.role}`),
    size: 'sm',
    body: h('div.stack',
      h('div.field', h('span.field-label', t('account.language')), langSwitch(async (c) => { d.close(); await changeLang(c); })),
      h('div.stack-tight',
        canInstall() ? button(t('install.menu'), { icon: 'smartphone', onclick: () => { d.close(); openInstall(); } }) : null,
        button(t('account.change_password'), { icon: 'key', onclick: () => { d.close(); passwordDialog(); } }),
        button(t('devices.menu'), { icon: 'monitor', onclick: () => { d.close(); devicesDialog(); } }),
        button(t('account.logout'), {
          icon: 'logout',
          onclick: async () => {
            await api('/api/logout', {}).catch(() => {});
            forgetLoginToken();
            state.me = null;
            d.close();
            location.hash = '#/';
            route();
          },
        })),
      versionLine('sheet-version')),
  });
}

function passwordDialog() {
  const old = h('input', { type: 'password', autocomplete: 'current-password' });
  const nw = h('input', { type: 'password', autocomplete: 'new-password', minlength: 6 });
  const alert = h('div.alert', { role: 'alert', hidden: true });
  const save = button(t('account.save_password'), { variant: 'primary', type: 'submit', onclick: null });
  const form = h('form.form', {
    id: 'pwform',
    onsubmit: async (e) => {
      e.preventDefault();
      setBusy(save, true, t('common.saving'));
      try {
        await api('/api/me/password', { old: old.value, new: nw.value });
        refreshRemember(true);
        d.close();
        toast(t('account.password_changed'));
      } catch (err) {
        alert.textContent = errText(err.code);
        alert.hidden = false;
      } finally {
        setBusy(save, false);
      }
    },
  }, alert, field(t('account.old_password'), old), field(t('account.new_password'), nw, t('setup.password_hint')));
  save.setAttribute('form', 'pwform');
  const d = dialog({
    title: t('account.change_password'),
    description: t('account.change_password_desc'),
    body: form,
    footer: [button(t('common.cancel'), { onclick: () => d.close() }), save],
  });
}

// "Chrome · Android" from a User-Agent string; enough to recognise one's own devices.
function deviceName(ua) {
  const browser = [[/Edg\//, 'Edge'], [/OPR\//, 'Opera'], [/SamsungBrowser/, 'Samsung Internet'], [/CriOS|Chrome\//, 'Chrome'],  // i18n-ok: product names
    [/FxiOS|Firefox\//, 'Firefox'], [/Safari\//, 'Safari']].find(([re]) => re.test(ua));
  const os = [[/iPhone/, 'iPhone'], [/iPad/, 'iPad'], [/Android/, 'Android'], [/Windows/, 'Windows'], [/CrOS/, 'ChromeOS'],
    [/Mac OS X/, 'macOS'], [/Linux/, 'Linux']].find(([re]) => re.test(ua));
  const parts = [browser && browser[1], os && os[1]].filter(Boolean);
  return parts.length ? parts.join(' · ') : t('devices.unknown');
}

function lastUsed(ts) {
  const ago = Math.max(0, Date.now() / 1000 - ts);
  if (ago < 120) return t('devices.now');
  if (ago < 3600) return t('devices.min_ago', { n: Math.floor(ago / 60) });
  if (ago < 86400) return t('devices.hour_ago', { n: Math.floor(ago / 3600) });
  return t('devices.day_ago', { n: Math.floor(ago / 86400) });
}

function devicesDialog() {
  const body = h('div');
  const list = h('div.list.list-compact');
  const noOthers = h('p.muted', t('devices.no_others'));
  const others = button(t('devices.sign_out_others'), {
    variant: 'ghost-danger',
    icon: 'logout',
    disabled: true,
    onclick: async () => {
      const ok = await confirmDialog({ title: t('devices.others_title'), description: t('devices.others_desc'), confirm: t('devices.sign_out_others') });
      if (!ok) return;
      setBusy(others, true, t('devices.signing_out'));
      try {
        await api('/api/me/sessions/others', {});
        refreshRemember(true);
        setBusy(others, false);
        toast(t('devices.others_done'));
        load();
      } catch (err) {
        setBusy(others, false);
        toast(errText(err.code), 'error');
      }
    },
  });
  const d = dialog({
    title: t('devices.title'),
    description: t('devices.desc'),
    body,
    footer: [others, button(t('common.close'), { onclick: () => d.close() })],
  });
  d.box.classList.add('dialog-fixed');

  function row(s) {
    const mobile = /Mobi|iPhone|iPad|Android/.test(s.agent);
    const out = s.current ? null : button(t('devices.sign_out'), {
      variant: 'ghost',
      size: 'sm',
      label: t('devices.sign_out_one', { name: deviceName(s.agent) }),
      onclick: async () => {
        setBusy(out, true, t('devices.signing_out'));
        try {
          await api(`/api/me/sessions/${encodeURIComponent(s.id)}/delete`, {});
          toast(t('devices.signed_out'));
          el.remove();
          syncOthers();
        } catch (err) {
          setBusy(out, false);
          if (err.code === 'not_found') { el.remove(); syncOthers(); } else toast(errText(err.code), 'error');
        }
      },
    });
    const el = h('div.row',
      h('div.row-icon', icon(mobile ? 'smartphone' : 'monitor')),
      h('div.row-main',
        h('div.row-title', h('span.truncate', deviceName(s.agent)), s.current ? badge(t('devices.this'), 'accent') : null),
        h('div.row-sub', h('span.mono', s.ip), h('span', s.current ? t('devices.now') : lastUsed(s.at)))),
      out ? h('div.row-actions', out) : null);
    return el;
  }

  // "Sign out other devices" only when another device is listed.
  function syncOthers() {
    const n = list.children.length;
    others.disabled = n < 2;
    noOthers.hidden = n >= 2;
  }

  async function load() {
    others.disabled = true;
    body.setAttribute('aria-busy', 'true');
    body.replaceChildren(h('div.list', [1, 2, 3].map(() => h('div.row.skeleton-row'))));
    try {
      const r = await api('/api/me/sessions');
      list.replaceChildren(...r.sessions.map(row));
      syncOthers();
      body.replaceChildren(h('div.stack', list, noOthers, h('p.field-hint', t('devices.note'))));
    } catch (err) {
      body.replaceChildren(h('div.stack',
        h('div.alert', { role: 'alert' }, icon('alert'), h('span', errText(err.code))),
        h('div', button(t('common.retry'), { onclick: load }))));
    } finally {
      body.removeAttribute('aria-busy');
    }
  }
  load();
}

// ------------------------------------------------------------------ players

const STATE_TEXT = {
  connecting: 'st.connecting', retrying: 'st.retrying', busy: 'st.busy', auth: 'st.auth', disabled: 'st.disabled',
  codec: 'st.codec', unsupported: 'st.unsupported', unsupported_hevc: 'st.unsupported_hevc', forbidden: 'st.forbidden', notfound: 'st.notfound', gone: 'st.notfound',
  stopped: null, live: null, reconfig: 'st.connecting', kicked: 'st.kicked', unauthorized: 'st.kicked',
};

function stopAllPlayers() {
  for (const p of state.players) p.stop();
  state.players = [];
  if (state.observer) state.observer.disconnect();
  state.observer = null;
}

function makePlayer(video, camId, overlay) {
  const p = new Player(video, camId, (s) => {
    const key = STATE_TEXT[s];
    overlay.hidden = !key && s !== 'connecting';
    overlay.dataset.kind = ['auth', 'codec', 'unsupported', 'unsupported_hevc', 'forbidden', 'notfound', 'gone'].includes(s) ? 'error'
      : s === 'retrying' || s === 'busy' ? 'warn' : 'info';
    overlay.querySelector('.ov-text').textContent = key ? t(key) : '';
    if (s === 'kicked' || s === 'unauthorized') {
      state.me = null;
      route();
    }
  });
  state.players.push(p);
  return p;
}

function overlayEl() {
  return h('div.overlay', { role: 'status', 'aria-live': 'polite' }, h('span.ov-spin'), h('span.ov-text', t('st.connecting')));
}

// Pause everything when the phone locks / the app goes to background; resume on return.
document.addEventListener('visibilitychange', () => {
  if (document.hidden) {
    for (const p of state.players) {
      if (p.running) {
        p.wasRunning = true;
        p.stop();
      }
    }
  } else {
    for (const p of state.players) {
      if (p.wasRunning && (!p.el || p.visible)) p.start();
      p.wasRunning = false;
    }
  }
});

// ------------------------------------------------------------------ grid

async function gridView() {
  const filterKey = 'nvrFilter';
  const collapsedKey = 'collapsed';
  const collapsed = new Set(JSON.parse(localStorage.getItem(collapsedKey) || '[]'));
  const actions = [];
  if (state.me.role === 'admin') {
    actions.push(h('a.btn.btn-ghost.btn-icon', { href: '#/admin/nvrs', title: t('nav.admin'), 'aria-label': t('nav.admin') }, icon('settings')));
  }
  actions.push(button('', { icon: 'user', variant: 'ghost', size: 'icon', label: t('nav.account'), title: t('nav.account'), onclick: accountSheet }));
  const main = h('main.page', { 'aria-busy': 'true' }, h('div.grid', [1, 2, 3].map(() => h('div.tile.skeleton'))));
  app().replaceChildren(header(t('grid.title'), { actions }), main);

  if (!canPlay()) {
    main.before(h('div.banner', { role: 'alert' }, icon('alert'), h('span', t(isOldIphone() ? 'grid.old_ios' : 'grid.no_mse'))));
  }

  let data;
  try {
    data = await api('/api/cameras');
  } catch (err) {
    main.setAttribute('aria-busy', 'false');
    main.replaceChildren(h('div.empty', { role: 'alert' },
      h('div.empty-icon', icon('wifioff')), h('h2', t('grid.load_failed')), h('p.muted', errText(err.code)),
      button(t('common.retry'), { variant: 'primary', onclick: () => route() })));
    return;
  }
  main.setAttribute('aria-busy', 'false');
  const groups = data.groups;
  if (!groups.length) {
    const admin = state.me.role === 'admin';
    main.replaceChildren(installCard() || '', h('div.empty', { role: 'status' },
      h('div.empty-icon', icon('camera')),
      h('h2', t('grid.empty_title')),
      h('p.muted', t(admin ? 'grid.empty_admin' : 'grid.empty_viewer')),
      admin ? h('a.btn.btn-primary', { href: '#/admin/nvrs' }, icon('plus'), h('span', t('grid.add_nvr'))) : null));
    return;
  }

  let filter = localStorage.getItem(filterKey) || 'all';
  if (filter !== 'all' && !groups.some((g) => String(g.id) === filter)) filter = 'all';

  const observer = new IntersectionObserver((entries) => {
    for (const e of entries) {
      const p = e.target.player;
      p.visible = e.isIntersecting;
      clearTimeout(p.hideTimer);
      if (e.isIntersecting) {
        if (!document.hidden) p.start();
      } else {
        // Off screen: stop soon so we stay under the server's stream limit.
        p.hideTimer = setTimeout(() => p.stop(), 1500);
      }
    }
  }, { threshold: 0.2 });
  state.observer = observer;

  const sections = h('div.groups');
  const layout = layoutSwitch(sections);
  // One NVR: no filter, so the layout switch sits on the NVR's own row instead of a row of its own.
  const single = groups.length === 1;
  const renderGroups = () => {
    stopAllPlayers();
    state.observer = observer;
    sections.replaceChildren();
    for (const g of groups) {
      if (filter !== 'all' && String(g.id) !== filter) continue;
      const isCollapsed = collapsed.has(g.id);
      const grid = h('div.grid', { hidden: isCollapsed });
      for (const c of g.cameras) {
        const video = h('video', { muted: true, playsInline: true, autoplay: true });
        const ov = overlayEl();
        const tile = h('a.tile', { href: `#/cam/${c.id}`, 'aria-label': c.name },
          video, ov,
          h('div.tile-label', h('span.tile-name', c.name), c.codec === 'h265' ? badge('H.265', 'warning') : null));
        const p = makePlayer(video, c.id, ov);
        p.el = tile;
        tile.player = p;
        grid.append(tile);
        if (!isCollapsed) observer.observe(tile);
      }
      const head = h('button.group-head', {
        type: 'button',
        'aria-expanded': isCollapsed ? 'false' : 'true',
        onclick: () => {
          if (collapsed.has(g.id)) collapsed.delete(g.id);
          else collapsed.add(g.id);
          localStorage.setItem(collapsedKey, JSON.stringify([...collapsed]));
          renderGroups();
        },
      }, icon('chevron', 'icon chev'), h('span.group-name', g.name), h('span.group-count', String(g.cameras.length)),
      g.state !== 'online' && g.state !== 'unknown' ? nvrBadge(g.state) : null);
      sections.append(h('section.group', { class: isCollapsed ? 'collapsed' : '' },
        single ? h('div.group-bar', head, layout) : head, grid));
    }
  };

  let toolbar = null;
  if (!single) {
    const sel = h('select.select', {
      'aria-label': t('grid.filter'),
      onchange: () => {
        filter = sel.value;
        localStorage.setItem(filterKey, filter);
        renderGroups();
      },
    }, h('option', { value: 'all' }, t('grid.all_nvrs')), groups.map((g) => h('option', { value: String(g.id) }, g.name)));
    sel.value = filter;
    toolbar = h('div.toolbar', sel, layout);
  }
  main.replaceChildren(...[installCard(), toolbar, sections].filter(Boolean));
  renderGroups();
}

// Camera layout: one per row ("1") or 2–4 columns. Saved in this browser only.
const LAYOUTS = ['1', '2', '3', '4'];

function layoutSwitch(target) {
  const key = 'camLayout';
  let cur = localStorage.getItem(key);
  // First visit: whatever fits the screen, not saved until the user picks.
  if (!LAYOUTS.includes(cur)) cur = innerWidth < 720 ? '1' : innerWidth < 1400 ? '2' : '3';
  const wrap = h('div.segmented.layout-switch', { role: 'group', 'aria-label': t('grid.layout') });
  const apply = () => {
    target.dataset.cols = cur;
    for (const b of wrap.children) {
      const on = b.dataset.v === cur;
      b.classList.toggle('on', on);
      b.setAttribute('aria-pressed', on ? 'true' : 'false');
    }
  };
  for (const v of LAYOUTS) {
    const label = v === '1' ? t('grid.layout_list') : t('grid.layout_cols', { n: v });
    wrap.append(h('button', {
      type: 'button', 'data-v': v, title: label, 'aria-label': label,
      onclick: () => {
        cur = v;
        localStorage.setItem(key, v);
        apply();
      },
    }, icon(`layout${v}`)));
  }
  apply();
  return wrap;
}

// ------------------------------------------------------------------ full screen camera

async function camView(id) {
  let name = '';
  try {
    const data = await api('/api/cameras');
    for (const g of data.groups) for (const c of g.cameras) if (String(c.id) === id) name = c.name;
  } catch (_) { /* name is cosmetic */ }
  const video = h('video', { muted: true, playsInline: true, autoplay: true });
  const ov = overlayEl();
  const stage = h('div.stage', video, ov);
  const fsBtn = button('', {
    icon: 'expand', variant: 'ghost', size: 'icon', label: t('cam.fullscreen'), title: t('cam.fullscreen'),
    onclick: async () => {
      try {
        if (stage.requestFullscreen) await stage.requestFullscreen();
        else if (video.webkitEnterFullscreen) video.webkitEnterFullscreen(); // iPhone
        if (screen.orientation && screen.orientation.lock) await screen.orientation.lock('landscape').catch(() => {});
      } catch (_) { /* not allowed */ }
    },
  });
  app().replaceChildren(h('div.camview', header(name || t('cam.title'), { backTo: '#/', actions: [fsBtn] }), stage));
  const p = makePlayer(video, id, ov);
  p.start();
}

// ------------------------------------------------------------------ router

export async function route() {
  stopAllPlayers();
  document.querySelectorAll('.backdrop').forEach((b) => b.remove());
  if (!state.me) {
    if (state.info && state.info.setup) return setupView();
    return loginView();
  }
  const hash = location.hash || '#/';
  const cam = hash.match(/^#\/cam\/(\d+)$/);
  if (cam) return camView(cam[1]);
  if (hash.startsWith('#/admin')) {
    if (state.me.role !== 'admin') {
      location.hash = '#/';
      return;
    }
    const mod = await import('./admin.js');
    return mod.adminView(hash.split('/')[2] || 'nvrs');
  }
  return gridView();
}

async function boot() {
  const info = await api('/api/me');
  state.info = info;
  state.me = info.user;
  const preferred = (info.user && info.user.lang) || localStorage.getItem('lang') || info.lang || 'en';
  await loadLang(['en', 'vi'].includes(preferred) ? preferred : 'en');
  route();
  refreshRemember();
}

window.addEventListener('hashchange', () => route());
// Shown before any dictionary could be loaded, so it carries both languages. i18n-ok
boot().catch(() => {
  app().replaceChildren(h('div.empty', h('h2', 'camrelay'), h('p.muted', 'Cannot reach the server. / Không kết nối được máy chủ.'), // i18n-ok
    button('Retry / Thử lại', { variant: 'primary', onclick: () => location.reload() }))); // i18n-ok
});
