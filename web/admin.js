// Admin pages: NVRs, cameras, users, status.
import {
  $, h, t, icon, api, header, button, field, dialog, confirmDialog, toast, badge, nvrBadge, errText, setBusy, state, refreshRemember,
} from './app.js';

let data = null;
let pollTimer = null;

const TABS = [
  ['nvrs', 'server'],
  ['cameras', 'camera'],
  ['users', 'users'],
  ['remote', 'globe'],
  ['status', 'activity'],
];

async function load() {
  data = await api('/api/admin/state');
  return data;
}

export async function adminView(tab) {
  clearInterval(pollTimer);
  if (!TABS.some(([k]) => k === tab)) tab = 'nvrs';
  const nav = h('nav.tabs', { 'aria-label': t('nav.admin') }, TABS.map(([k, ic]) =>
    h('a.tab', { href: `#/admin/${k}`, class: k === tab ? 'on' : '', 'aria-current': k === tab ? 'page' : null },
      icon(ic), h('span', t(`admin.tab.${k}`)))));
  const body = h('div.admin-body', { 'aria-busy': 'true' }, h('div.list', [1, 2, 3].map(() => h('div.row.skeleton-row'))));
  $('#app').replaceChildren(header(t('nav.admin'), { backTo: '#/' }), h('main.page.admin', nav, body));
  try {
    await load();
  } catch (err) {
    body.replaceChildren(h('div.empty', { role: 'alert' }, h('div.empty-icon', icon('wifioff')),
      h('h2', t('admin.load_failed')), h('p.muted', errText(err.code)),
      button(t('common.retry'), { variant: 'primary', onclick: () => adminView(tab) })));
    return;
  }
  body.setAttribute('aria-busy', 'false');
  const render = { nvrs: renderNvrs, cameras: renderCameras, users: renderUsers, remote: renderRemote, status: renderStatus }[tab];
  const rerender = async () => {
    if (!document.body.contains(body)) return;
    try { await load(); } catch (_) { return; }
    render(body, rerender);
  };
  render(body, rerender);
  const updated = sessionStorage.getItem('camrelay-updated');
  if (updated) {
    sessionStorage.removeItem('camrelay-updated');
    toast(t('update.done', { v: updated }));
  }
  // Live status: refresh every 5 s while an admin page with status is open.
  if (tab === 'status' || tab === 'nvrs' || tab === 'remote') {
    pollTimer = setInterval(() => {
      if (!document.body.contains(body)) return clearInterval(pollTimer);
      if (document.hidden || document.querySelector('.backdrop')) return;
      rerender();
    }, 5000);
  }
}

function section(title, desc, action, content) {
  return h('section.panel',
    h('div.panel-head', h('div', h('h2.panel-title', title), desc ? h('p.muted.small', desc) : null), action),
    content);
}

function emptyBox(ic, title, text, action) {
  return h('div.empty.empty-inline', { role: 'status' }, h('div.empty-icon', icon(ic)), h('h3', title), h('p.muted', text), action);
}

const nvrName = (id) => (data.nvrs.find((n) => n.id === id) || {}).name || '?';

// ------------------------------------------------------------------ NVRs

function renderNvrs(body, rerender) {
  const add = button(t('nvr.add'), { icon: 'plus', variant: 'primary', onclick: () => nvrDialog(null, rerender) });
  if (!data.nvrs.length) {
    body.replaceChildren(section(t('admin.tab.nvrs'), t('nvr.desc'), null,
      emptyBox('server', t('nvr.empty_title'), t('nvr.empty_text'), add)));
    return;
  }
  const list = h('div.list');
  for (const n of data.nvrs) {
    const cams = data.cameras.filter((c) => c.nvr_id === n.id).length;
    list.append(h('div.row',
      h('div.row-icon', icon('server')),
      h('div.row-main',
        h('div.row-title', h('span.truncate', n.name), nvrBadge(n.state)),
        h('div.row-sub',
          h('span.mono', `${n.host}:${n.port}`),
          h('span', t(`nvr.transport.${n.transport}`)),
          h('span', t('nvr.camera_count', { n: cams })))),
      h('div.row-actions',
        button(t('nvr.test'), { icon: 'plug', size: 'sm', onclick: () => testDialog(n, rerender) }),
        button('', { icon: 'edit', variant: 'ghost', size: 'icon', label: t('common.edit'), title: t('common.edit'), onclick: () => nvrDialog(n, rerender) }))));
  }
  body.replaceChildren(section(t('admin.tab.nvrs'), t('nvr.desc'), add, list));
}

function nvrDialog(n, rerender) {
  const isNew = !n;
  n = n || { name: '', host: '', port: 80, transport: 'http', username: '', enabled: true, channels: 8, has_password: false };
  const name = h('input', { value: n.name, maxlength: 64, required: true });
  const host = h('input', { value: n.host, placeholder: '192.168.1.108', autocapitalize: 'none', spellcheck: 'false', required: true });
  const port = h('input', { value: String(n.port), inputmode: 'numeric', required: true });
  const transport = h('select.select', h('option', { value: 'http' }, t('nvr.transport.http')), h('option', { value: 'rtsp' }, t('nvr.transport.rtsp')));
  transport.value = n.transport;
  transport.onchange = () => {
    if (port.value === '80' || port.value === '554') port.value = transport.value === 'http' ? '80' : '554';
  };
  const user = h('input', { value: n.username, autocomplete: 'off', autocapitalize: 'none', spellcheck: 'false' });
  const pass = h('input', { type: 'password', autocomplete: 'new-password', placeholder: n.has_password ? t('nvr.password_keep') : '' });
  const channels = h('input', { value: String(n.channels), inputmode: 'numeric' });
  const enabled = h('input', { type: 'checkbox', checked: n.enabled });
  const alert = h('div.alert', { role: 'alert', hidden: true });
  const payload = () => ({
    id: n.id, name: name.value.trim(), host: host.value.trim(), port: parseInt(port.value, 10) || 0,
    transport: transport.value, username: user.value, password: pass.value, enabled: enabled.checked,
    channels: parseInt(channels.value, 10) || 0,
  });
  const save = button(isNew ? t('nvr.add') : t('common.save'), { variant: 'primary', type: 'submit' });
  save.setAttribute('form', 'nvrform');
  const form = h('form.form', {
    id: 'nvrform',
    onsubmit: async (e) => {
      e.preventDefault();
      alert.hidden = true;
      setBusy(save, true, t('common.saving'));
      try {
        const r = await api('/api/admin/nvrs', payload());
        d.close();
        toast(t('common.saved'));
        await rerender();
        if (isNew) testDialog(data.nvrs.find((x) => x.id === r.id), rerender);
      } catch (err) {
        alert.textContent = errText(err.code);
        alert.hidden = false;
      } finally {
        setBusy(save, false);
      }
    },
  }, alert,
  field(t('nvr.name'), name),
  h('div.cols', field(t('nvr.host'), host), field(t('nvr.port'), port)),
  field(t('nvr.transport'), transport, t('nvr.transport_hint')),
  h('div.cols', field(t('nvr.username'), user, t('nvr.username_hint')), field(t('nvr.password'), pass)),
  field(t('nvr.channels'), channels, t('nvr.channels_hint')),
  h('label.check', enabled, h('span', t('nvr.enabled'))));
  const footer = [];
  if (!isNew) {
    footer.push(button(t('common.delete'), {
      variant: 'ghost-danger', icon: 'trash',
      onclick: async () => {
        const cams = data.cameras.filter((c) => c.nvr_id === n.id).length;
        const ok = await confirmDialog({
          title: t('nvr.delete_title', { name: n.name }),
          description: t('nvr.delete_desc', { n: cams }),
          confirm: t('nvr.delete_confirm'),
        });
        if (!ok) return;
        try {
          await api(`/api/admin/nvrs/${n.id}/delete`, {});
          d.close();
          toast(t('common.deleted'));
          rerender();
        } catch (err) {
          toast(errText(err.code), 'error');
        }
      },
    }), h('span.spacer'));
  }
  footer.push(button(t('common.cancel'), { onclick: () => d.close() }), save);
  const d = dialog({ title: isNew ? t('nvr.add_title') : t('nvr.edit_title'), description: t('nvr.form_desc'), size: 'lg', body: form, footer });
}

function testDialog(n, rerender) {
  const body = h('div.stack', { 'aria-busy': 'true' },
    h('div.progress', { role: 'status' }, h('span.ov-spin'), h('span', t('test.running', { n: n.channels }))));
  const addBtn = button(t('test.add'), { variant: 'primary', disabled: true });
  const d = dialog({
    title: t('test.title', { name: n.name }),
    description: t('test.desc'),
    size: 'lg',
    body,
    footer: [button(t('common.close'), { onclick: () => d.close() }), addBtn],
  });
  api('/api/admin/nvrs/test', { id: n.id, host: n.host, port: n.port, transport: n.transport, username: n.username, password: '', channels: n.channels })
    .then((r) => {
      body.setAttribute('aria-busy', 'false');
      if (!r.ok) {
        body.replaceChildren(h('div.alert', { role: 'alert' }, icon('alert'), h('span', t(`test.err.${r.error}`))));
        rerender();
        return;
      }
      if (!r.channels.length) {
        body.replaceChildren(h('div.alert.alert-warning', { role: 'alert' }, icon('alert'), h('span', t('test.none'))));
        return;
      }
      const existing = data.cameras.filter((c) => c.nvr_id === n.id);
      const rows = [];
      const list = h('div.list.list-compact');
      for (const ch of r.channels) {
        const have = existing.find((c) => c.channel === ch.channel);
        const pick = h('input', { type: 'checkbox', checked: !have, disabled: !!have, 'aria-label': t('test.channel', { n: ch.channel }) });
        const name = h('input.input-sm', { value: have ? have.name : t('test.default_name', { n: ch.channel }), disabled: !!have, 'aria-label': t('cam.name') });
        const stream = h('select.select.input-sm', { disabled: !!have, 'aria-label': t('cam.stream') },
          h('option', { value: '1' }, `${t('cam.sub')} · ${fmtStream(ch.sub)}`),
          ch.main ? h('option', { value: '0' }, `${t('cam.main')} · ${fmtStream(ch.main)}`) : null);
        const warn = (ch.main && ch.main.codec === 'h265') ? h('span.hint-warn', icon('alert'), t('cam.h265_warn')) : null;
        rows.push({ ch, pick, name, stream });
        list.append(h('div.row.row-test',
          pick,
          h('div.row-main',
            h('div.row-title', h('span', t('test.channel', { n: ch.channel })), have ? badge(t('test.added'), 'neutral') : null),
            h('div.test-inputs', name, stream), warn)));
      }
      const update = () => {
        const n2 = rows.filter((r2) => r2.pick.checked && !r2.pick.disabled).length;
        addBtn.disabled = n2 === 0;
        addBtn.querySelector('span').textContent = n2 ? t('test.add_n', { n: n2 }) : t('test.add');
      };
      rows.forEach((r2) => { r2.pick.onchange = update; });
      update();
      body.replaceChildren(h('p.ok-line', badge(t('test.ok', { n: r.channels.length }), 'success', true)), list);
      addBtn.onclick = async () => {
        setBusy(addBtn, true, t('common.saving'));
        try {
          for (const r2 of rows) {
            if (!r2.pick.checked || r2.pick.disabled) continue;
            const sub = r2.stream.value;
            const info = sub === '0' ? r2.ch.main : r2.ch.sub;
            await api('/api/admin/cameras', {
              nvr_id: n.id, channel: r2.ch.channel, subtype: parseInt(sub, 10), name: r2.name.value.trim() || t('test.default_name', { n: r2.ch.channel }),
              codec: info ? info.codec : '',
            });
          }
          d.close();
          toast(t('common.saved'));
          rerender();
        } catch (err) {
          toast(errText(err.code), 'error');
          setBusy(addBtn, false);
        }
      };
      rerender();
    })
    .catch((err) => {
      body.replaceChildren(h('div.alert', { role: 'alert' }, icon('alert'), h('span', errText(err.code))));
    });
}

function fmtStream(s) {
  if (!s) return '';
  const res = s.width ? `${s.width}×${s.height}` : '';
  return [s.codec.toUpperCase().replace('H26', 'H.26'), res].filter(Boolean).join(' ');
}

// ------------------------------------------------------------------ cameras

function renderCameras(body, rerender) {
  const add = data.nvrs.length
    ? button(t('cam.add'), { icon: 'plus', variant: 'primary', onclick: () => cameraDialog(null, rerender) })
    : null;
  if (!data.cameras.length) {
    body.replaceChildren(section(t('admin.tab.cameras'), t('cam.desc'), null,
      emptyBox('camera', t('cam.empty_title'), t(data.nvrs.length ? 'cam.empty_text' : 'cam.empty_no_nvr'),
        data.nvrs.length ? add : h('a.btn.btn-primary', { href: '#/admin/nvrs' }, icon('plus'), h('span', t('nvr.add'))))));
    return;
  }
  const blocks = [];
  for (const n of data.nvrs) {
    const cams = data.cameras.filter((c) => c.nvr_id === n.id);
    if (!cams.length) continue;
    const list = h('div.list');
    cams.forEach((c, i) => {
      const move = async (dir) => {
        const ids = data.cameras.map((x) => x.id);
        const all = data.cameras.filter((x) => x.nvr_id === n.id);
        const j = i + dir;
        if (j < 0 || j >= all.length) return;
        const a = ids.indexOf(all[i].id);
        const b = ids.indexOf(all[j].id);
        [ids[a], ids[b]] = [ids[b], ids[a]];
        try {
          await api('/api/admin/cameras/order', { ids });
          rerender();
        } catch (err) {
          toast(errText(err.code), 'error');
        }
      };
      list.append(h('div.row',
        h('div.row-icon', icon('camera')),
        h('div.row-main',
          h('div.row-title', h('span.truncate', c.name), c.codec === 'h265' ? badge('H.265', 'warning') : null),
          h('div.row-sub', h('span', t('cam.channel_n', { n: c.channel })), h('span', t(c.subtype === 0 ? 'cam.main' : 'cam.sub'))),
          c.codec === 'h265' ? h('div.hint-warn', icon('alert'), t('cam.h265_warn')) : null),
        h('div.row-actions',
          button('', { icon: 'up', variant: 'ghost', size: 'icon', label: t('cam.move_up'), title: t('cam.move_up'), disabled: i === 0, onclick: () => move(-1) }),
          button('', { icon: 'down', variant: 'ghost', size: 'icon', label: t('cam.move_down'), title: t('cam.move_down'), disabled: i === cams.length - 1, onclick: () => move(1) }),
          button('', { icon: 'edit', variant: 'ghost', size: 'icon', label: t('common.edit'), title: t('common.edit'), onclick: () => cameraDialog(c, rerender) }))));
    });
    blocks.push(h('div.subgroup', h('h3.subgroup-title', icon('server'), h('span', n.name)), list));
  }
  body.replaceChildren(section(t('admin.tab.cameras'), t('cam.desc'), add, h('div.stack', blocks)));
}

function cameraDialog(c, rerender) {
  const isNew = !c;
  c = c || { nvr_id: data.nvrs[0].id, channel: 1, subtype: 1, name: '' };
  const nvr = h('select.select', { disabled: !isNew }, data.nvrs.map((n) => h('option', { value: String(n.id) }, n.name)));
  nvr.value = String(c.nvr_id);
  const channel = h('input', { value: String(c.channel), inputmode: 'numeric' });
  const stream = h('select.select', h('option', { value: '1' }, t('cam.sub')), h('option', { value: '0' }, t('cam.main')));
  stream.value = String(c.subtype);
  const name = h('input', { value: c.name, maxlength: 64 });
  const alert = h('div.alert', { role: 'alert', hidden: true });
  const save = button(isNew ? t('cam.add') : t('common.save'), { variant: 'primary', type: 'submit' });
  save.setAttribute('form', 'camform');
  const form = h('form.form', {
    id: 'camform',
    onsubmit: async (e) => {
      e.preventDefault();
      alert.hidden = true;
      setBusy(save, true, t('common.saving'));
      try {
        await api('/api/admin/cameras', {
          id: c.id, nvr_id: parseInt(nvr.value, 10), channel: parseInt(channel.value, 10) || 0,
          subtype: parseInt(stream.value, 10), name: name.value.trim(),
        });
        if (u.id === state.me.id && pass.value) refreshRemember(true);
        d.close();
        toast(t('common.saved'));
        rerender();
      } catch (err) {
        alert.textContent = errText(err.code);
        alert.hidden = false;
      } finally {
        setBusy(save, false);
      }
    },
  }, alert,
  field(t('cam.name'), name),
  field(t('cam.nvr'), nvr),
  h('div.cols', field(t('cam.channel'), channel), field(t('cam.stream'), stream, t('cam.stream_hint'))));
  const footer = [];
  if (!isNew) {
    footer.push(button(t('common.delete'), {
      variant: 'ghost-danger', icon: 'trash',
      onclick: async () => {
        const ok = await confirmDialog({ title: t('cam.delete_title', { name: c.name }), description: t('cam.delete_desc'), confirm: t('cam.delete_confirm') });
        if (!ok) return;
        try {
          await api(`/api/admin/cameras/${c.id}/delete`, {});
          d.close();
          toast(t('common.deleted'));
          rerender();
        } catch (err) {
          toast(errText(err.code), 'error');
        }
      },
    }), h('span.spacer'));
  }
  footer.push(button(t('common.cancel'), { onclick: () => d.close() }), save);
  const d = dialog({ title: isNew ? t('cam.add_title') : t('cam.edit_title'), size: 'md', body: form, footer });
}

// ------------------------------------------------------------------ users

function accessSummary(u) {
  if (u.role === 'admin') return t('user.access_all');
  const parts = [];
  if (u.grant_nvrs.length) parts.push(t('user.access_nvrs', { n: u.grant_nvrs.length }));
  if (u.grant_cams.length) parts.push(t('user.access_cams', { n: u.grant_cams.length }));
  return parts.length ? parts.join(', ') : t('user.access_none');
}

function renderUsers(body, rerender) {
  const add = button(t('user.add'), { icon: 'plus', variant: 'primary', onclick: () => userDialog(null, rerender) });
  const list = h('div.list');
  for (const u of data.users) {
    list.append(h('div.row',
      h('div.row-icon', icon('user')),
      h('div.row-main',
        h('div.row-title', h('span.truncate', u.username), badge(t(`role.${u.role}`), u.role === 'admin' ? 'accent' : 'neutral'),
          u.id === state.me.id ? h('span.muted.small', t('user.you')) : null),
        h('div.row-sub', h('span', accessSummary(u)), h('span', t('user.sessions', { n: u.sessions })))),
      h('div.row-actions',
        button('', { icon: 'edit', variant: 'ghost', size: 'icon', label: t('common.edit'), title: t('common.edit'), onclick: () => userDialog(u, rerender) }))));
  }
  body.replaceChildren(section(t('admin.tab.users'), t('user.desc'), add, list));
}

function userDialog(u, rerender) {
  const isNew = !u;
  u = u || { username: '', role: 'viewer', grant_nvrs: [], grant_cams: [] };
  const username = h('input', { value: u.username, autocapitalize: 'none', spellcheck: 'false', autocomplete: 'off', maxlength: 32 });
  const role = h('select.select', h('option', { value: 'viewer' }, t('role.viewer')), h('option', { value: 'admin' }, t('role.admin')));
  role.value = u.role;
  const pass = h('input', { type: 'password', autocomplete: 'new-password', placeholder: isNew ? '' : t('user.password_keep') });
  const nvrChecks = new Map();
  const camChecks = new Map();
  const perms = h('div.perms');
  for (const n of data.nvrs) {
    const cams = data.cameras.filter((c) => c.nvr_id === n.id);
    const all = h('input', { type: 'checkbox', checked: u.grant_nvrs.includes(n.id) });
    nvrChecks.set(n.id, all);
    const camBoxes = cams.map((c) => {
      const cb = h('input', { type: 'checkbox', checked: u.grant_cams.includes(c.id) || all.checked, disabled: all.checked });
      camChecks.set(c.id, cb);
      return h('label.check', cb, h('span', c.name));
    });
    all.onchange = () => camBoxes.forEach((l) => {
      const cb = l.querySelector('input');
      cb.disabled = all.checked;
      if (all.checked) cb.checked = true;
    });
    perms.append(h('div.perm-group',
      h('label.check.check-strong', all, h('span', t('user.whole_nvr', { name: n.name }))),
      camBoxes.length ? h('div.perm-cams', camBoxes) : h('p.muted.small', t('user.no_cams'))));
  }
  const permField = h('div.field', h('span.field-label', t('user.permissions')), h('span.field-hint', t('user.permissions_hint')),
    data.nvrs.length ? perms : h('p.muted.small', t('user.no_nvrs')));
  const syncRole = () => { permField.hidden = role.value === 'admin'; };
  role.onchange = syncRole;
  syncRole();
  const alert = h('div.alert', { role: 'alert', hidden: true });
  const save = button(isNew ? t('user.add') : t('common.save'), { variant: 'primary', type: 'submit' });
  save.setAttribute('form', 'userform');
  const form = h('form.form', {
    id: 'userform',
    onsubmit: async (e) => {
      e.preventDefault();
      alert.hidden = true;
      const grantNvrs = [...nvrChecks].filter(([, cb]) => cb.checked).map(([id]) => id);
      const grantCams = [...camChecks].filter(([, cb]) => cb.checked && !cb.disabled).map(([id]) => id);
      setBusy(save, true, t('common.saving'));
      try {
        await api('/api/admin/users', {
          id: u.id, username: username.value.trim(), role: role.value, password: pass.value,
          grant_nvrs: role.value === 'admin' ? [] : grantNvrs, grant_cams: role.value === 'admin' ? [] : grantCams,
        });
        d.close();
        toast(t('common.saved'));
        rerender();
      } catch (err) {
        alert.textContent = errText(err.code);
        alert.hidden = false;
      } finally {
        setBusy(save, false);
      }
    },
  }, alert,
  h('div.cols', field(t('user.username'), username), field(t('user.role'), role)),
  field(isNew ? t('user.password') : t('user.new_password'), pass, t('setup.password_hint')),
  permField);
  const footer = [];
  if (!isNew) {
    footer.push(button(t('user.kick'), {
      icon: 'logout',
      onclick: async () => {
        try {
          await api(`/api/admin/users/${u.id}/kick`, {});
          toast(t('user.kicked'));
          if (u.id === state.me.id) {
            await refreshRemember(true);
            location.reload();
          }
          else { d.close(); rerender(); }
        } catch (err) {
          toast(errText(err.code), 'error');
        }
      },
    }));
    if (u.id !== state.me.id) {
      footer.push(button(t('common.delete'), {
        variant: 'ghost-danger', icon: 'trash',
        onclick: async () => {
          const ok = await confirmDialog({ title: t('user.delete_title', { name: u.username }), description: t('user.delete_desc'), confirm: t('user.delete_confirm') });
          if (!ok) return;
          try {
            await api(`/api/admin/users/${u.id}/delete`, {});
            d.close();
            toast(t('common.deleted'));
            rerender();
          } catch (err) {
            toast(errText(err.code), 'error');
          }
        },
      }));
    }
    footer.push(h('span.spacer'));
  }
  footer.push(button(t('common.cancel'), { onclick: () => d.close() }), save);
  const d = dialog({ title: isNew ? t('user.add_title') : t('user.edit_title'), size: 'lg', body: form, footer });
}

// ------------------------------------------------------------------ status

function fmtUptime(s) {
  const d = Math.floor(s / 86400);
  const hh = Math.floor((s % 86400) / 3600);
  const mm = Math.floor((s % 3600) / 60);
  return d ? `${d}d ${hh}h` : hh ? `${hh}h ${mm}m` : `${mm}m`;
}

function fmtTime(ts) {
  return new Date(ts * 1000).toLocaleString(document.documentElement.lang === 'vi' ? 'vi-VN' : 'en-GB',
    { day: '2-digit', month: '2-digit', hour: '2-digit', minute: '2-digit', second: '2-digit' });
}

function renderStatus(body, rerender) {
  const s = data.status;
  // `version` exists in every release (older ones have no `update` block).
  if (updatingFrom && s.version !== updatingFrom) {
    updatingFrom = null;
    sessionStorage.setItem('camrelay-updated', s.version);
    location.reload();
    return;
  }
  const camName = (id) => (data.cameras.find((c) => c.id === id) || {}).name || `#${id}`;
  const stats = h('div.stats',
    h('div.stat', h('span.stat-label', t('status.streams')), h('span.stat-value', `${s.active} / ${s.max}`)),
    h('div.stat', h('span.stat-label', t('status.memory')), h('span.stat-value', s.rss_kb ? `${(s.rss_kb / 1024).toFixed(1)} MB` : '–')),
    h('div.stat', h('span.stat-label', t('status.uptime')), h('span.stat-value', fmtUptime(s.uptime))),
    versionStat(s, rerender));

  const streams = s.streams.length
    ? h('div.list', s.streams.map((x) => h('div.row',
      h('div.row-icon', icon('camera')),
      h('div.row-main', h('div.row-title', h('span.truncate', camName(x.cam_id)), badge(t(`stream.${x.status}`), x.status === 'live' ? 'success' : x.status === 'retrying' ? 'warning' : 'neutral', true)),
        h('div.row-sub', h('span', nvrName(x.nvr_id)), h('span', t('status.viewers', { n: x.viewers })))))))
    : h('p.muted', t('status.no_streams'));

  const nvrs = data.nvrs.length
    ? h('div.list', data.nvrs.map((n) => h('div.row', h('div.row-icon', icon('server')),
      h('div.row-main', h('div.row-title', h('span.truncate', n.name), nvrBadge(n.state)), h('div.row-sub', h('span.mono', `${n.host}:${n.port}`))))))
    : h('p.muted', t('nvr.empty_title'));

  // Max streams setting
  const set = data.settings;
  const max = h('input', { value: set.max_streams ? String(set.max_streams) : '', placeholder: String(set.default_max_streams), inputmode: 'numeric', disabled: set.max_streams_locked, 'aria-label': t('status.max_streams') });
  const saveMax = button(t('common.save'), {
    disabled: set.max_streams_locked,
    onclick: async () => {
      const v = max.value.trim();
      try {
        await api('/api/admin/settings', { max_streams: v ? parseInt(v, 10) : null });
        toast(t('common.saved'));
        rerender();
      } catch (err) {
        toast(errText(err.code), 'error');
      }
    },
  });
  const limit = h('div.inline-form', field(t('status.max_streams'), max, set.max_streams_locked ? t('status.max_locked') : t('status.max_hint', { n: set.default_max_streams })), saveMax);

  const log = data.log.length
    ? h('div.table-wrap', h('table.table',
      h('thead', h('tr', h('th', t('log.time')), h('th', t('log.user')), h('th', t('log.ip')), h('th', t('log.result')))),
      h('tbody', data.log.map((l) => h('tr',
        h('td.num', fmtTime(l.at)), h('td', l.user), h('td.mono', l.ip),
        h('td', badge(t(`log.${l.result}`), l.result === 'ok' || l.result === 'auto' ? 'success' : l.result === 'locked' ? 'danger' : 'warning')))))))
    : h('p.muted', t('log.empty'));

  body.replaceChildren(h('div.stack-lg',
    stats,
    section(t('status.active_streams'), null, null, streams),
    section(t('status.nvrs'), null, null, nvrs),
    section(t('status.limits'), null, null, limit),
    section(t('status.login_log'), t('status.login_log_desc'), null, log)));
}

// ------------------------------------------------------------------ software update

// Version that was running when "Update" was pressed: once the server answers with another one,
// the new version is up and the page reloads to get its web files.
let updatingFrom = null;
const UPDATE_BUSY = ['downloading', 'installing', 'restarting', 'requested'];

// Fourth card of the stats row: running version, whether a newer one exists, and the update button.
function versionStat(s, rerender) {
  const u = s.update;
  const card = h('div.stat.stat-version');
  if (!u) {
    card.append(h('span.stat-label', t('status.version')), h('span.stat-value', s.version));
    return card;
  }
  const busy = UPDATE_BUSY.includes(u.state);

  const check = button('', {
    icon: 'refresh',
    variant: 'ghost',
    size: 'icon',
    label: t('update.check'),
    title: u.checked_at ? `${t('update.check')} · ${t('update.checked_at', { time: fmtTime(u.checked_at) })}` : t('update.check'),
    disabled: busy || u.state === 'checking',
    onclick: async () => {
      check.disabled = true;
      check.classList.add('spinning');
      try {
        const r = await api('/api/admin/update/check', {});
        if (r.update.check_error && !r.update.latest) toast(t('update.check_failed_hint'), 'error');
        else if (!r.update.available) toast(t('update.up_to_date'));
        await rerender();
      } catch (err) {
        check.disabled = false;
        check.classList.remove('spinning');
        toast(errText(err.code), 'error');
      }
    },
  });

  let state;
  if (u.state === 'downloading') state = badge(t('update.downloading', { v: u.latest }), 'warning', true);
  else if (u.state === 'installing') state = badge(t('update.installing'), 'warning', true);
  else if (busy) state = badge(t('update.restarting'), 'warning', true);
  else if (u.state === 'error') state = badge(t('update.failed'), 'danger', true);
  else if (u.available) state = badge(t('update.available', { v: u.latest }), 'accent', true);
  else if (u.latest) state = badge(t('update.up_to_date_short'), 'success', true);
  else if (u.check_error) state = badge(t('update.check_failed'), 'neutral', true);

  let action = null;
  if (busy) {
    action = h('span.stat-note', t('update.busy_hint'));
  } else if (u.state === 'error') {
    action = button(t('update.see_error'), { size: 'sm', onclick: () => updateErrorDialog(u, rerender) });
  } else if (u.available && u.mode === 'manual') {
    action = button(t('update.how'), { size: 'sm', onclick: () => manualUpdateDialog(u) });
  } else if (u.available) {
    action = button(t('update.install_short'), {
      variant: 'primary', size: 'sm', icon: 'download',
      onclick: () => startUpdate(u, rerender),
    });
  }

  card.append(
    h('div.stat-head', h('span.stat-label', t('status.version')), check),
    h('div.stat-line', h('span.stat-value', u.current), state || ''));
  if (action) card.append(action);
  return card;
}

async function startUpdate(u, rerender) {
  const ok = await confirmDialog({
    title: t('update.confirm_title', { v: u.latest }),
    description: t('update.confirm_desc'),
    confirm: t('update.install', { v: u.latest }),
    danger: false,
  });
  if (!ok) return;
  try {
    await api('/api/admin/update/install', {});
    updatingFrom = u.current;
    await rerender();
  } catch (err) {
    toast(errText(err.code), 'error');
  }
}

function updateErrorDialog(u, rerender) {
  const footer = [button(t('common.close'), { onclick: () => d.close() })];
  if (u.available && u.mode !== 'manual') {
    footer.push(button(t('common.retry'), { variant: 'primary', onclick: () => { d.close(); startUpdate(u, rerender); } }));
  }
  const d = dialog({
    title: t('update.failed'),
    description: t('update.failed_desc'),
    size: 'sm',
    body: h('p.update-code', u.error),
    footer,
  });
}

function manualUpdateDialog(u) {
  const cmd = h('code.update-code', { 'aria-label': t('update.manual_cmd') }, u.command);
  const copy = button(t('update.copy'), {
    icon: 'copy',
    variant: 'primary',
    onclick: async () => {
      try {
        await navigator.clipboard.writeText(u.command);
      } catch (_) {
        // Plain http (no clipboard API): select it so Ctrl+C / long-press works.
        window.getSelection().selectAllChildren(cmd);
        if (!document.execCommand('copy')) return;
      }
      toast(t('update.copied'));
    },
  });
  const d = dialog({
    title: t('update.install', { v: u.latest }),
    description: t('update.manual_desc'),
    body: cmd,
    footer: [button(t('common.close'), { onclick: () => d.close() }), copy],
  });
}

// ------------------------------------------------------------------ remote access (Cloudflare Tunnel)

const TUNNEL_KIND = { connected: 'success', connecting: 'warning', error: 'danger', off: 'neutral' };

function renderRemote(body, rerender) {
  const tn = data.tunnel;
  // Keep a half-typed token across the 5 s refresh.
  const typing = body.querySelector('#tunnel-token');
  const draft = typing ? typing.value : '';

  const status = h('div.tunnel-status',
    badge(t(`tunnel.status.${tn.status}`), TUNNEL_KIND[tn.status] || 'neutral', true),
    tn.status === 'connected' && tn.hostnames.length
      ? h('div.tunnel-hosts', tn.hostnames.map((host) => h('a.mono', { href: `https://${host}`, target: '_blank', rel: 'noopener' }, `https://${host}`)))
      : null,
    tn.status === 'connected' && !tn.hostnames.length ? h('p.muted.small', t('tunnel.no_hostname')) : null,
    tn.status === 'error'
      ? h('p.tunnel-error', tn.error === 'bad_token' ? t('err.bad_token') : tn.error === 'rejected' ? t('tunnel.err.rejected') : tn.error)
      : null,
    tn.status === 'connecting' && tn.error
      ? h('div.tunnel-retry', h('span.small.muted', t('tunnel.last_error')),
        tn.error === 'rejected' ? h('p.tunnel-error', t('tunnel.err.rejected')) : h('p.mono.tunnel-error', tn.error),
        /refused|timed out|unreachable|No route/i.test(tn.error) ? h('p.tunnel-hint', t('tunnel.err.blocked')) : null)
      : null);

  const input = h('input#tunnel-token', {
    type: 'password', autocomplete: 'off', spellcheck: 'false', value: draft,
    placeholder: t('tunnel.token_placeholder'), 'aria-label': t('tunnel.token'),
  });
  const alert = h('div.alert', { role: 'alert', hidden: true });
  const connect = button(t(tn.configured ? 'tunnel.replace' : 'tunnel.connect'), { variant: 'primary', type: 'submit' });
  const form = h('form.form', {
    onsubmit: async (e) => {
      e.preventDefault();
      alert.hidden = true;
      if (!input.value.trim()) {
        alert.textContent = t('err.bad_token');
        alert.hidden = false;
        return;
      }
      setBusy(connect, true, t('common.saving'));
      try {
        await api('/api/admin/tunnel', { token: input.value });
        input.value = '';
        toast(t('tunnel.saved'));
        await rerender();
      } catch (err) {
        alert.textContent = errText(err.code);
        alert.hidden = false;
      } finally {
        setBusy(connect, false);
      }
    },
  }, alert, field(t('tunnel.token'), input, t('tunnel.token_hint')), h('div.form-actions', connect));

  const steps = h('ol.steps',
    [
      [t('tunnel.step1_before'),
        h('a.text-link', { href: 'https://dash.cloudflare.com/?to=/:account/tunnels', target: '_blank', rel: 'noopener' }, 'Networking › Tunnels'), // i18n-ok
        t('tunnel.step1_after')],
      [t('tunnel.step2')],
      [t('tunnel.step3_before'), h('code', 'http://localhost:8080'), t('tunnel.step3_after')], // i18n-ok
    ].map((r, i) => h('li', h('span.step-num', String(i + 1)), h('span.step-text', r))));

  const disconnect = tn.configured
    ? button(t('tunnel.disconnect'), {
        variant: 'ghost-danger', icon: 'x',
        onclick: async () => {
          const ok = await confirmDialog({ title: t('tunnel.disconnect_title'), description: t('tunnel.disconnect_desc'), confirm: t('tunnel.disconnect') });
          if (!ok) return;
          try {
            await api('/api/admin/tunnel', { token: null });
            toast(t('tunnel.removed'));
            rerender();
          } catch (err) {
            toast(errText(err.code), 'error');
          }
        },
      })
    : null;

  body.replaceChildren(h('div.stack-lg',
    section(t('tunnel.title'), t('tunnel.desc'), disconnect, h('div.stack', status)),
    section(t(tn.configured ? 'tunnel.change_title' : 'tunnel.setup_title'), null, null, h('div.stack', tn.configured ? null : steps, form)),
  ));
}
