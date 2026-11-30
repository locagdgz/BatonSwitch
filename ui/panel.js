// BatonSwitch panel. Talks to the Rust side through Tauri commands; when opened
// in a plain browser it runs on mock data so the UI can be worked on alone.

const TAURI = window.__TAURI__;
const ICONS = {
  tower: '<rect width="14" height="20" x="5" y="2" rx="2"/><path d="M15 14h.01M9 6h6M9 10h6"/>',
  terminal: '<path d="m7 11 2-2-2-2M11 13h4"/><rect width="18" height="18" x="3" y="3" rx="2"/>',
  laptop: '<path d="M20 16V7a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v9m16 0H4m16 0 1.28 2.55a1 1 0 0 1-.9 1.45H3.62a1 1 0 0 1-.9-1.45L4 16"/>',
  arrow: '<path d="M5 12h14M12 5l7 7-7 7"/>',
  moon: '<path d="M12 3a6 6 0 0 0 9 9 9 9 0 1 1-9-9Z"/>',
  monitorOff: '<path d="M17 17H4a2 2 0 0 1-2-2V5c0-1.5 1-2 1-2M22 15V5a2 2 0 0 0-2-2H9M8 21h8M12 17v4M2 2l20 20"/>',
};

// ------------------------------------------------------------------ mock

const mock = {
  state: {
    platform: 'linux',
    this_device: 'ubuntu',
    devices: [
      { id: 'win', name: 'Windows 主机', icon: 'tower', port: 'HDMI', keys: ['Ctrl', 'Alt', '1'], presence: 'asleep' },
      { id: 'ubuntu', name: 'Ubuntu 主机', icon: 'terminal', port: 'DP', keys: ['Ctrl', 'Alt', '2'], presence: 'this' },
      { id: 'mac', name: 'MacBook Pro', icon: 'laptop', port: 'Type-C', keys: ['Ctrl', 'Alt', '3'], presence: 'online' },
    ],
    monitors: [{ name: 'Redmi A27Q', backend_id: '/dev/i2c-8', configured: true, input: 15, showing: 'ubuntu', brightness: 70, volume: 40, error: null }],
    showing: 'ubuntu',
    on_screen: true,
    networked: true,
    online: 2,
    error: null,
  },
  listeners: {},
};

if (!TAURI && new URLSearchParams(location.search).has('setup')) Object.assign(mock.state, { error: 'no config', setup: true });

const wait = (ms) => new Promise((r) => setTimeout(r, ms));

async function call(cmd, args) {
  if (TAURI) return TAURI.core.invoke(cmd, args);
  await wait(60);
  const s = mock.state;
  switch (cmd) {
    case 'get_state': return structuredClone(s);
    case 'switch_to': {
      const d = s.devices.find((x) => x.id === args.device);
      if (d.presence === 'asleep') {
        mock.listeners['switch-progress']?.({ payload: { kind: 'waking', device: d.id } });
        await wait(1800);
        d.presence = 'online';
        mock.listeners['switch-progress']?.({ payload: { kind: 'awake', device: d.id } });
      }
      await wait(900);
      s.showing = d.id;
      s.on_screen = d.id === s.this_device;
      return { route: 'local', via: null };
    }
    case 'auto_setup': return false;
    case 'start_pairing': return { code: String(100000 + Math.floor(Math.random() * 900000)), seconds: 120 };
    case 'pairing_active': return true;
    case 'join_pairing':
      if (args.code === '000000') throw '配对码不对';
      if (args.code === '111111') return { name: null, choose: [{ id: 'win', name: 'Windows 主机', port: 'HDMI' }, { id: 'mac', name: 'MacBook Pro', port: 'Type-C' }] };
      return { name: 'Windows 主机', choose: [] };
    case 'finish_join': return args.device === 'win' ? 'Windows 主机' : 'MacBook Pro';
    default: return null;
  }
}

function listen(event, fn) {
  if (TAURI) TAURI.event.listen(event, fn);
  else mock.listeners[event] = fn;
}

// ----------------------------------------------------------------- helpers

const $ = (id) => document.getElementById(id);
const el = (tag, cls, html) => {
  const n = document.createElement(tag);
  if (cls) n.className = cls;
  if (html != null) n.innerHTML = html;
  return n;
};
const svg = (name) => `<svg viewBox="0 0 24 24" aria-hidden="true">${ICONS[name] || ICONS.tower}</svg>`;
const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);

let state = null;
let busy = null;      // { device, phase: 'switching' | 'waking' | 'relaying', via }
let arrived = null;   // device id whose dot should pop in
let failed = null;    // { device, message }

const nameOf = (id) => state?.devices.find((d) => d.id === id)?.name ?? id;

// --------------------------------------------------------------- main view

function render() {
  const rows = $('rows');
  rows.innerHTML = '';

  if (state?.error && state.setup) return renderSetup();
  if (state?.error) {
    return renderEmpty('配置文件读不出来', `<span style="opacity:.8">${esc(state.error)}</span>`);
  }
  if (!state.monitors.length && !state.networked) {
    return renderEmpty('没找到可以控制的显示器', '在显示器菜单里打开 DDC/CI；扩展坞和部分转接头会挡住命令，试试直连。<br>只有屏幕正在显示的这台电脑能控制它；配对其他电脑后，从任意一台都能切换。');
  }

  const mon = state.monitors[0];
  $('mon-name').textContent = state.monitors.length > 1 ? `${state.monitors.length} 台显示器` : (mon?.name ?? '显示器');
  $('mon-sub').textContent = state.networked && state.peersKnown ? `${state.online} / ${state.devices.length} 台在线` : '';

  const current = state.showing;
  for (const d of state.devices) rows.appendChild(row(d, current));

  renderFoot();
  renderLevels(state.on_screen ? mon : null);
  fit();
}

function row(d, current) {
  const isCurrent = d.id === current;
  const isBusy = busy?.device === d.id;
  const isFailed = failed?.device === d.id;
  const asleep = d.presence === 'asleep';
  const offline = d.presence === 'offline';

  const b = el('button', 'row');
  b.type = 'button';
  b.setAttribute('role', 'listitem');
  if (isCurrent) b.classList.add('is-current');
  if (isBusy) b.classList.add(busy.phase === 'waking' ? 'is-waking' : 'is-switching');
  if (isFailed) b.classList.add('is-error');
  b.disabled = isCurrent || busy !== null;
  b.setAttribute('aria-label', isCurrent ? `${d.name}，正在显示` : `${asleep ? '唤醒并切换到' : '切换到'} ${d.name}`);

  let slot;
  if (isCurrent) {
    slot = `<span class="state on"><span class="dot${arrived === d.id ? ' arrive' : ''}"></span>正在显示</span>`;
  } else if (isBusy) {
    const text = busy.phase === 'waking' ? '唤醒中…' : busy.phase === 'relaying' && busy.via ? `经由 ${esc(nameOf(busy.via))}…` : '切换中…';
    slot = `<span class="state">${text}</span>`;
  } else if (isFailed) {
    slot = '<span class="state warn">没切过去</span>';
  } else if (asleep) {
    slot = `<span class="rest state sleep">${svg('moon')}已睡眠</span><span class="go">唤醒并切换 ${svg('arrow')}</span>`;
  } else if (offline) {
    slot = `<span class="rest state">离线</span><span class="go">切换 ${svg('arrow')}</span>`;
  } else {
    const keys = d.keys.map((k) => `<span class="kbd">${esc(k)}</span>`).join('');
    const label = d.presence === 'this' ? '切回这台' : '切换';
    slot = `<span class="rest">${keys}</span><span class="go">${label} ${svg('arrow')}</span>`;
  }
  b.innerHTML = `
    <span class="icon">${svg(d.icon)}</span>
    <span class="label"><span class="n${asleep || offline ? ' dim' : ''}">${esc(d.name)}</span><span class="p">${esc(d.port ?? '')}</span></span>
    <span class="slot">${slot}</span>
    <span class="bar"></span>`;
  b.addEventListener('click', () => switchTo(d));
  return b;
}

// First run with no config: look for the monitor once by itself; if this
// computer isn't on screen, offer to join one that is set up.
let setupTried = false;

function renderSetup() {
  if (!setupTried) {
    setupTried = true;
    renderEmpty('正在检测显示器…', '第一次打开，正在读取显示器的输入口。');
    call('auto_setup').then((ok) => (ok ? refresh() : render()));
    return;
  }
  renderEmpty(
    '没有检测到显示器',
    '这台电脑现在可能不在显示器上，或者显示器的 DDC/CI 没有打开。<br>另一台电脑已经设置好的话：在那台的面板右上角点设备按钮，显示配对码，在这里输入。',
    [
      ['输入配对码', () => showView('pair')],
      ['重新检测', () => { setupTried = false; render(); }],
    ],
  );
}

function renderEmpty(title, body, actions = []) {
  $('mon-name').textContent = 'BatonSwitch';
  $('mon-sub').textContent = '';
  const box = el('div', 'empty', `${svg('monitorOff')}<div class="t">${title}</div><p>${body}</p>`);
  if (actions.length) {
    const row = el('div', 'empty-actions', '');
    actions.forEach(([label, fn], i) => {
      const b = el('button', i ? 'btn quiet' : 'btn', esc(label));
      b.type = 'button';
      b.addEventListener('click', fn);
      row.appendChild(b);
    });
    box.appendChild(row);
  }
  $('rows').appendChild(box);
  $('levels').hidden = true;
  $('foot').classList.remove('open');
  fit();
}

function renderFoot() {
  const foot = $('foot');
  const inner = $('foot-in');
  if (failed) {
    inner.innerHTML = `<span class="msg">${esc(failed.message)}</span>`;
    const retry = el('button', 'btn', '重试');
    retry.type = 'button';
    retry.addEventListener('click', () => {
      const d = state.devices.find((x) => x.id === failed.device);
      failed = null;
      if (d) switchTo(d);
    });
    inner.appendChild(retry);
    foot.classList.add('open');
  } else if (state.networked && !state.on_screen && state.showing) {
    inner.innerHTML = `<span class="msg">屏幕在 ${esc(nameOf(state.showing))} 上，切换会经由它完成。</span>`;
    foot.classList.add('open');
  } else {
    foot.classList.remove('open');
  }
}

function renderLevels(mon) {
  const box = $('levels');
  box.hidden = !mon || (mon.brightness == null && mon.volume == null);
  if (box.hidden) return;
  for (const [id, value] of [['bright', mon.brightness], ['vol', mon.volume]]) {
    const input = $(id);
    input.closest('.level').hidden = value == null;
    if (value == null || document.activeElement === input) continue;
    input.value = value;
    paintRange(input);
  }
}

function paintRange(input) {
  input.style.setProperty('--p', `${input.value}%`);
  $(`${input.id}-val`).textContent = input.value;
}

async function switchTo(d) {
  if (busy) return;
  busy = { device: d.id, phase: 'switching' };
  failed = null;
  render();
  try {
    const res = await call('switch_to', { device: d.id });
    busy = null;
    arrived = d.id;
    const comingHome = d.id === state.this_device;
    state.showing = d.id;
    state.on_screen = comingHome;
    render();
    // The screen is leaving this computer: get out of the way. When it's
    // coming back here, stay and show the result.
    if (!comingHome) setTimeout(() => call('hide_panel'), res?.route === 'relayed' ? 900 : 700);
    else setTimeout(refresh, 1500);
  } catch (e) {
    busy = null;
    failed = { device: d.id, message: humanError(String(e)) };
    render();
  }
}

listen('switch-progress', ({ payload: p }) => {
  if (!busy || busy.device !== (p.kind === 'relaying' ? busy.device : p.device)) return;
  if (p.kind === 'waking') busy = { device: busy.device, phase: 'waking' };
  else if (p.kind === 'awake') busy = { device: busy.device, phase: 'switching' };
  else if (p.kind === 'relaying') busy = { device: busy.device, phase: 'relaying', via: p.device };
  render();
});

function humanError(msg) {
  if (/cancel|取消/i.test(msg)) return '屏幕那边取消了切换。';
  if (/没有找到其他在线|no configured monitor answered/i.test(msg)) return '这台不在屏幕上，局域网里也没找到正在显示的电脑。';
  if (/no monitor has an input mapped/i.test(msg)) return '配置里没有给这台设备填输入编号。';
  if (/没有一台电脑能切换/.test(msg)) return '正在显示的电脑没有接受切换，可能它的 BatonSwitch 没在运行。';
  return '显示器没有接受切换命令，可能正在唤醒。';
}

const levelTimer = {};
for (const [id, kind] of [['bright', 'brightness'], ['vol', 'volume']]) {
  $(id).addEventListener('input', (e) => {
    paintRange(e.target);
    clearTimeout(levelTimer[kind]);
    levelTimer[kind] = setTimeout(() => call('set_level', { kind, value: Number(e.target.value) }).catch(() => {}), 120);
  });
}

// --------------------------------------------------------------- pair view

let offerTimer = null;

function showView(name) {
  $('view-main').hidden = name !== 'main';
  $('view-pair').hidden = name !== 'pair';
  if (name !== 'pair') stopOffer();
  if (name === 'pair') {
    $('join-choose').hidden = true;
    $('join-msg').textContent = '';
    $('join-msg').className = 'pp';
  }
  fit();
}

async function startOffer() {
  try {
    const { code, seconds } = await call('start_pairing');
    const box = $('code');
    box.innerHTML = [...code].map((c) => `<span>${c}</span>`).join('');
    box.setAttribute('aria-label', `配对码 ${code}`);
    box.hidden = false;
    $('show-code').hidden = true;
    let left = seconds;
    const hint = () => { $('offer-hint').textContent = `在另一台电脑的 BatonSwitch 里输入。${Math.floor(left / 60)}:${String(left % 60).padStart(2, '0')} 内有效，最多试 3 次。`; };
    hint();
    clearInterval(offerTimer);
    offerTimer = setInterval(async () => {
      left -= 1;
      if (left <= 0 || !(await call('pairing_active'))) return endOffer('配对码已失效。需要的话再显示一个。');
      hint();
    }, 1000);
  } catch (e) {
    $('offer-hint').textContent = String(e);
  }
  fit();
}

function endOffer(msg) {
  clearInterval(offerTimer);
  offerTimer = null;
  $('code').hidden = true;
  $('show-code').hidden = false;
  $('show-code').textContent = '再显示一个';
  $('offer-hint').textContent = msg;
  refresh();
  fit();
}

function stopOffer() {
  if (!offerTimer) return;
  clearInterval(offerTimer);
  offerTimer = null;
  call('stop_pairing');
  $('code').hidden = true;
  $('show-code').hidden = false;
  $('show-code').textContent = '显示配对码';
  $('offer-hint').textContent = '显示一个配对码，在另一台电脑的 BatonSwitch 里输入。';
}

$('join').addEventListener('submit', async (e) => {
  e.preventDefault();
  const code = $('join-code').value.replace(/\D/g, '');
  const msg = $('join-msg');
  if (code.length !== 6) {
    msg.textContent = '配对码是 6 位数字。';
    msg.className = 'pp bad';
    return fit();
  }
  $('join-btn').disabled = true;
  msg.textContent = '正在配对…';
  msg.className = 'pp';
  fit();
  try {
    const out = await call('join_pairing', { code });
    $('join-code').value = '';
    if (out.name) {
      joined(out.name);
    } else {
      msg.textContent = '配对成功。这台电脑是哪一台？';
      msg.className = 'pp';
      const list = $('join-choose');
      list.innerHTML = '';
      for (const d of out.choose) {
        const b = el('button', 'btn quiet', `${esc(d.name)}${d.port ? ` <span class="port">${esc(d.port)}</span>` : ''}`);
        b.type = 'button';
        b.addEventListener('click', async () => {
          try {
            joined(await call('finish_join', { device: d.id }));
          } catch (err) {
            msg.textContent = String(err);
            msg.className = 'pp bad';
          }
          list.hidden = true;
          fit();
        });
        list.appendChild(b);
      }
      list.hidden = false;
    }
  } catch (err) {
    msg.textContent = String(err);
    msg.className = 'pp bad';
  } finally {
    $('join-btn').disabled = false;
    fit();
  }
});

function joined(name) {
  const msg = $('join-msg');
  msg.textContent = `配对成功：这台是 ${name}。`;
  msg.className = 'pp ok';
  setupTried = false;
  refresh();
}

$('join-code').addEventListener('input', (e) => {
  const digits = e.target.value.replace(/\D/g, '').slice(0, 6);
  e.target.value = digits.length > 3 ? `${digits.slice(0, 3)} ${digits.slice(3)}` : digits;
});

$('show-code').addEventListener('click', startOffer);
$('to-pair').addEventListener('click', () => showView('pair'));
$('back').addEventListener('click', () => showView('main'));

// ------------------------------------------------------------------ window

// Size the native window to the panel so the transparent margin stays small.
function fit() {
  if (!TAURI) return Promise.resolve();
  // Not requestAnimationFrame: WebKit runs no animation frames for a hidden
  // window, and the panel measures itself before it is shown. Reading the
  // rect forces layout anyway.
  const h = Math.ceil($('panel').getBoundingClientRect().height) + 12;
  // The app resizes it, so a panel sitting on the taskbar grows upward.
  const resize = call('fit_panel', { height: h }).catch(() => {});
  return Promise.race([resize, wait(300)]);
}

// The window is created hidden for each opening and destroyed on close. Draw
// from local data first, size the window, then ask to be shown; who else is
// online fills in when discovery answers.
let shown = false;

async function refresh() {
  arrived = null;
  failed = null;
  busy = null;
  try {
    state = await call('get_state');
    if (state.platform === 'macos' || state.platform === 'windows') document.body.classList.add('vibrant');
    render();
    await fit();
  } finally {
    // Show the window even if loading failed, so the error is visible
    // instead of an app that seems to ignore the click.
    if (!shown) {
      shown = true;
      if (TAURI) await call('panel_ready');
    }
  }
  if (!TAURI || state?.error) return;
  // Brightness, volume and the monitor's own view of its input, then who
  // else is online: both fill in after the panel is already on screen.
  const levels = call('get_levels').then((monitors) => {
    if (!monitors.length) return;
    state.monitors = monitors;
    const here = monitors.find((m) => m.showing)?.showing ?? null;
    if (here) { state.showing = here; state.on_screen = true; }
    if (!busy) { render(); fit(); }
  });
  if (state.networked) {
    const peers = await call('get_peers');
    for (const d of state.devices) {
      if (peers.presence[d.id]) d.presence = peers.presence[d.id];
    }
    state.online = peers.online;
    state.peersKnown = true;
    if (!state.on_screen && peers.showing) state.showing = peers.showing;
    if (!busy) { render(); fit(); }
  }
  await levels;
}

document.addEventListener('keydown', (e) => {
  if (e.key !== 'Escape') return;
  if (!$('view-pair').hidden) showView('main');
  else call('hide_panel');
});

showView(new URLSearchParams(location.search).get('view') === 'pair' ? 'pair' : 'main');
refresh();
