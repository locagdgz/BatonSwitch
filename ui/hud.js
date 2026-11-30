// Handover prompt: shown on the on-screen computer when another one asks
// for the screen. Cancel within the countdown keeps it here. The window is
// created per request, so everything it shows arrives in its URL.
const T = window.__TAURI__;
const q = new URLSearchParams(location.search);
const from = q.get('from') || '另一台电脑';
const target = q.get('target') || from;
const port = q.get('port');
const ms = Number(q.get('ms')) || 2000;

const cancel = () => T && T.core.invoke('cancel_handover');
document.getElementById('cancel').addEventListener('click', cancel);
document.addEventListener('keydown', (e) => { if (e.key === 'Escape') cancel(); });
if (T && /mac|win/i.test(navigator.platform)) document.body.classList.add('vibrant');

document.getElementById('hud-t').textContent = from === target ? `${from} 要回屏幕` : `${from} 把屏幕切给 ${target}`;
document.getElementById('hud-s').textContent = `来自局域网 · ${Math.round(ms / 1000)} 秒后切到 ${port || target}`;
const ring = document.getElementById('ring');
ring.style.setProperty('--ms', `${ms}ms`);
ring.classList.add('run');
document.getElementById('cancel').focus();
