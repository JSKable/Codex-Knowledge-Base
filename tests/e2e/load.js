// 200 concurrent whiteboard collaborators: each moves its cursor at 10 Hz and edits a sticky
// every 2 s. Measures connect success and end-to-end latency of element edits to all peers.
//   node tests/e2e/load.js [clients=200] [seconds=20]
// Fails unless every client connects and stays connected, and edits reach peers fast
// enough (p99 under MAX_P99_MS, default 1000).
const N = +(process.argv[2] || 200), SECS = +(process.argv[3] || 20);
const MAX_P99 = +(process.env.MAX_P99_MS || 1000);
const B = 'http://127.0.0.1:8099';
(async () => {
  const login = await (await fetch(B + '/api/auth/login', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ email: 'ada@example.com', password: 'supersecret1' }) })).json();
  const tok = login.token;
  const hits = await (await fetch(B + '/api/search?q=retro', { headers: { Authorization: 'Bearer ' + tok } })).json();
  const wb = hits.find(h => h.kind === 'whiteboard').page_id;
  const els = await (await fetch(`${B}/api/pages/${wb}/elements`, { headers: { Authorization: 'Bearer ' + tok } })).json();
  const base = els.find(e => e.kind === 'sticky');
  const lat = []; let recv = 0, reloads = 0, open = 0, errors = 0;
  const sent = new Map();
  const socks = [];
  for (let i = 0; i < N; i++) {
    const ws = new WebSocket(`ws://127.0.0.1:8099/ws/${wb}?token=${tok}`);
    ws.onopen = () => open++;
    ws.onerror = () => errors++;
    ws.onmessage = ev => {
      recv++;
      const m = JSON.parse(ev.data);
      if (m.t === 'reload') reloads++;
      if (m.t === 'el' && m.el.text.startsWith('load:')) { const t0 = sent.get(m.el.text); if (t0) lat.push(performance.now() - t0); }
    };
    socks.push(ws);
  }
  await new Promise(r => setTimeout(r, 4000));
  console.log(`connected ${open}/${N}, errors ${errors}`);
  const timers = socks.map((ws, i) => setInterval(() => {
    if (ws.readyState === 1) ws.send(JSON.stringify({ t: 'presence', block: null, x: Math.random() * 2000, y: Math.random() * 1200 }));
  }, 100));
  let k = 0;
  const editors = socks.map((ws, i) => setInterval(() => {
    if (ws.readyState !== 1) return;
    const text = `load:${i}:${k++}`;
    sent.set(text, performance.now());
    ws.send(JSON.stringify({ t: 'el', el: { ...base, id: base.id, text, updated_at: Date.now() } }));
  }, 2000 + (i % 50) * 7));
  const t0 = Date.now(); const r0 = recv;
  await new Promise(r => setTimeout(r, SECS * 1000));
  timers.forEach(clearInterval); editors.forEach(clearInterval);
  const rate = (recv - r0) / ((Date.now() - t0) / 1000);
  lat.sort((a, b) => a - b);
  const p = q => lat.length ? lat[Math.floor(lat.length * q)].toFixed(0) : 'n/a';
  console.log(`messages delivered: ${recv} (${rate.toFixed(0)}/s across clients); reload-resyncs: ${reloads}`);
  console.log(`edit latency to peers: n=${lat.length} p50=${p(0.5)}ms p95=${p(0.95)}ms p99=${p(0.99)}ms`);
  const still = socks.filter(s => s.readyState === 1).length;
  console.log(`still connected: ${still}/${N}`);
  socks.forEach(s => s.close());
  const p99 = lat.length ? lat[Math.floor(lat.length * 0.99)] : Infinity;
  const problems = [];
  if (open < N) problems.push(`only ${open}/${N} clients connected`);
  if (still < N) problems.push(`${N - still} clients dropped`);
  if (!(p99 <= MAX_P99)) problems.push(`p99 edit latency ${p99.toFixed?.(0)}ms is over ${MAX_P99}ms`);
  if (problems.length) console.error('FAILED: ' + problems.join('; '));
  else console.log('load: passed');
  setTimeout(() => process.exit(problems.length ? 1 : 0), 500);
})();
