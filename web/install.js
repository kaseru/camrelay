// "Add to home screen": a one-tap install on Android Chrome (over HTTPS), step-by-step help elsewhere.
import { h, t, icon, button, dialog } from './app.js';

const DISMISS_KEY = 'installDismissed';
let deferred = null; // Chrome's beforeinstallprompt event
let installed = false;

window.addEventListener('beforeinstallprompt', (e) => {
  e.preventDefault(); // we show our own button instead of the mini-infobar
  deferred = e;
});
window.addEventListener('appinstalled', () => {
  installed = true;
  deferred = null;
  document.querySelectorAll('.install-card').forEach((el) => el.remove());
});

function platform() {
  const ua = navigator.userAgent;
  // iPadOS reports itself as a Mac; touch support gives it away.
  if (/iPhone|iPad|iPod/.test(ua) || (/Macintosh/.test(ua) && navigator.maxTouchPoints > 1)) return 'ios';
  if (/Android/.test(ua)) return 'android';
  return 'other';
}

export function isStandalone() {
  return window.matchMedia('(display-mode: standalone)').matches || navigator.standalone === true;
}

/** True on a phone/tablet that is not already running the installed app. */
export function canInstall() {
  return !installed && !isStandalone() && platform() !== 'other';
}

// Browser on iPhone/iPad: each one puts the Share button somewhere else.
function iosBrowser() {
  const ua = navigator.userAgent;
  if (/CriOS/.test(ua)) return 'chrome';
  if (/EdgiOS|FxiOS|OPiOS|YaBrowser/.test(ua)) return 'other';
  return 'safari';
}

function steps(kind) {
  const share = h('span.inline-icon', icon('share'));
  const dots = h('span.inline-icon', icon('dots'));
  const first = { safari: 'install.ios_1', chrome: 'install.ios_chrome_1', other: 'install.ios_other_1' }[iosBrowser()];
  const rows = kind === 'ios'
    ? [
        [t(`${first}_before`), share, t(`${first}_after`)],
        [t('install.ios_2')],
        [t('install.ios_3')],
      ]
    : [
        [t('install.android_1_before'), dots, t('install.android_1_after')],
        [t('install.android_2')],
        [t('install.android_3')],
      ];
  return h('ol.steps', rows.map((r, i) => h('li', h('span.step-num', String(i + 1)), h('span.step-text', r))));
}

function helpDialog() {
  const kind = platform();
  const sections = kind === 'other'
    ? [h('h3.steps-title', 'iPhone / iPad'), steps('ios'), h('h3.steps-title', 'Android'), steps('android')] // i18n-ok
    : [steps(kind)];
  const d = dialog({
    title: t('install.title'),
    description: t('install.desc'),
    size: 'sm',
    body: h('div.stack', sections),
    footer: [button(t('install.done'), { variant: 'primary', onclick: () => d.close() })],
  });
}

/** Ask the browser to install, or show the steps when it cannot do it by itself. */
export async function openInstall() {
  if (deferred) {
    const e = deferred;
    deferred = null;
    e.prompt();
    const choice = await e.userChoice.catch(() => null);
    if (choice && choice.outcome === 'accepted') installed = true;
    return;
  }
  helpDialog();
}

/** Card shown above the camera grid on phones, until installed or dismissed. */
export function installCard() {
  if (!canInstall() || localStorage.getItem(DISMISS_KEY)) return null;
  const card = h('div.install-card', { role: 'region', 'aria-label': t('install.title') },
    h('div.install-icon', icon('smartphone')),
    h('div.install-text', h('strong', t('install.card_title')), h('span', t('install.card_text'))),
    button(t('install.add'), { variant: 'primary', size: 'sm', onclick: () => openInstall() }),
    button('', {
      icon: 'x', variant: 'ghost', size: 'icon', label: t('install.dismiss'), title: t('install.dismiss'),
      onclick: () => {
        localStorage.setItem(DISMISS_KEY, '1');
        card.remove();
      },
    }));
  return card;
}
