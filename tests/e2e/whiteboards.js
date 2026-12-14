const { chromium } = require('playwright');
// Whiteboards: minimap, templates, marquee + align + group, right-click menu and lock,
// snapping guides, laser pointer, presenting/following, PNG export, pinch-zoom.
//   node tests/e2e/whiteboards.js <out-dir>   (needs ada@example.com and grace@example.com)
const fs = require('fs');
const OUT = (process.argv[2] || '.') + '/shots', B = 'http://localhost:8099/';
fs.mkdirSync(OUT, { recursive: true });
let failed = 0;
const ok = (name, cond) => { if (!cond) failed++; console.log((cond ? 'ok   ' : 'FAIL ') + name); };
const token = async (email, password) => (await (await fetch(B + 'api/auth/login', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ email, password }) })).json()).token;
(async () => {
  const b = await chromium.launch();
  const errs = [];
  const open = async (t, opts = {}) => {
    const ctx = await b.newContext({ viewport: { width: 1440, height: 900 }, acceptDownloads: true, ...opts });
    const p = await ctx.newPage();
    p.on('pageerror', e => errs.push(e.message)); p.on('console', m => m.type() === 'error' && errs.push(m.text()));
    await p.goto(B); await p.evaluate(t => localStorage.setItem('codex.token', t), t); await p.goto(B); await p.waitForSelector('.hero');
    return p;
  };
  const ta = await token('ada@example.com', 'supersecret1'), tg = await token('grace@example.com', 'supersecret2');
  const call = async (method, path, body) => (await fetch(B + path.slice(1), { method, headers: { 'content-type': 'application/json', authorization: 'Bearer ' + ta }, body: body && JSON.stringify(body) })).json();
  const space = (await call('GET', '/api/spaces')).find(s => !s.personal) || (await call('GET', '/api/spaces'))[0];
  const page = await call('POST', '/api/pages', { space_id: space.id, parent_id: null, title: 'Board tour', kind: 'whiteboard' });
  const els = () => call('GET', `/api/pages/${page.id}/elements`);
  const a = await open(ta);
  const shot = async (p, n) => { await p.waitForTimeout(400); await p.screenshot({ path: `${OUT}/${n}.png` }); };
  await a.goto(B + '#/page/' + page.id); await a.waitForSelector('.wb-canvas'); await a.waitForTimeout(800);
  const box = await a.$eval('.wb-canvas', e => { const r = e.getBoundingClientRect(); return { x: r.x, y: r.y, w: r.width, h: r.height }; });
  const at = (fx, fy) => [box.x + box.w * fx, box.y + box.h * fy];

  // templates
  await a.click('button[aria-label=Templates]'); await a.waitForSelector('.wb-templates');
  await a.click('.wb-template:has-text("Retrospective")'); await a.waitForTimeout(900);
  const e1 = await els();
  ok(`retrospective template adds frames and stickies (${e1.length})`, e1.filter(e => e.kind === 'frame').length === 3 && e1.filter(e => e.kind === 'sticky').length === 3);
  await shot(a, 'w01-template');
  await a.click('button[aria-label=Templates]'); await a.click('.wb-template:has-text("Flowchart")'); await a.waitForTimeout(900);
  ok('flowchart template adds connected arrows', (await els()).filter(e => e.kind === 'arrow' && e.props.from && e.props.to).length === 5);
  await a.keyboard.press('Escape');
  await a.click('button[aria-label="Fit to content"]'); await a.waitForTimeout(300);

  // minimap
  ok('minimap shows', !!(await a.$('.wb-minimap')));
  const tf0 = await a.$eval('.wb-canvas > g[transform]', g => g.getAttribute('transform'));
  const mm = await a.$eval('.wb-minimap', e => { const r = e.getBoundingClientRect(); return { x: r.x, y: r.y }; });
  await a.mouse.click(mm.x + 10, mm.y + 10); await a.waitForTimeout(200);
  ok('clicking the minimap moves the view', tf0 !== await a.$eval('.wb-canvas > g[transform]', g => g.getAttribute('transform')));
  await a.click('button[aria-label="Fit to content"]'); await a.waitForTimeout(300);

  // new empty area: three stickies, then shift-drag a marquee around them
  await a.keyboard.press('Escape');
  const pan = async (dx, dy) => { const [x, y] = at(0.5, 0.5); await a.mouse.move(x, y); await a.mouse.wheel(-dx, -dy); };
  await a.click('button[aria-label="Zoom out"]');
  const before = (await els()).length;
  const spots = [[0.3, 0.2], [0.45, 0.27], [0.6, 0.22]];
  // pan the content away so the stickies land on empty canvas
  await pan(0, -box.h * 0.75); await a.waitForTimeout(200);
  for (const [fx, fy] of spots) {
    await a.keyboard.press('s'); const [x, y] = at(fx, fy); await a.mouse.click(x, y);
    await a.waitForTimeout(150); await a.keyboard.type('S' + fx); await a.keyboard.press('Escape'); await a.waitForTimeout(150);
  }
  await a.waitForTimeout(500);
  const mine = (await els()).filter(e => e.kind === 'sticky' && e.text.startsWith('S0.'));
  ok(`three stickies made (${(await els()).length - before})`, mine.length === 3);
  {
    const [x0, y0] = at(0.2, 0.08), [x1, y1] = at(0.72, 0.42);
    await a.keyboard.down('Shift'); await a.mouse.move(x0, y0); await a.mouse.down(); await a.mouse.move(x1, y1, { steps: 8 }); await a.mouse.up(); await a.keyboard.up('Shift');
  }
  await a.waitForSelector('.wb-count');
  ok('marquee selects the three', (await a.textContent('.wb-count')).includes('3 selected'));
  await shot(a, 'w02-multi');
  await a.click('button[aria-label="Align tops"]'); await a.waitForTimeout(600);
  const tops = new Set((await els()).filter(e => e.text.startsWith('S0.')).map(e => e.y));
  ok('align tops lines them up', tops.size === 1);
  await a.click('.wb-el-toolbar button:has-text("Group")'); await a.waitForTimeout(500);
  const groups = new Set((await els()).filter(e => e.text.startsWith('S0.')).map(e => e.props.group));
  ok('group gives them one group', groups.size === 1 && !groups.has(undefined));
  await a.keyboard.press('Escape');
  const s1 = (await els()).find(e => e.text === 'S0.3');
  const toScreen = async (wx, wy) => a.$eval('.wb-canvas > g[transform]', (g, [wx, wy]) => { const m = g.getAttribute('transform').match(/translate\(([-\d.e]+),([-\d.e]+)\) scale\(([-\d.e]+)\)/); const r = g.ownerSVGElement.getBoundingClientRect(); return [r.x + +m[1] + wx * +m[3], r.y + +m[2] + wy * +m[3]]; }, [wx, wy]);
  {
    const [x, y] = await toScreen(s1.x + 20, s1.y + 20);
    await a.mouse.click(x, y); await a.waitForTimeout(200);
    ok('clicking one selects its group', (await a.textContent('.wb-count')).includes('3 selected'));
    // right-click: duplicate
    await a.mouse.click(x, y, { button: 'right' }); await a.waitForSelector('.wb-menu');
    await shot(a, 'w03-menu');
    await a.click('.wb-menu-item:has-text("Duplicate")'); await a.waitForTimeout(600);
    ok('duplicate copies the group', (await els()).filter(e => e.text === 'S0.3').length === 2);
    await a.keyboard.press('Escape');
    // lock one, then dragging it does nothing
    await a.mouse.click(x, y); await a.mouse.click(x, y, { button: 'right' }); await a.click('.wb-menu-item:has-text("Lock")'); await a.waitForTimeout(500);
    const locked = (await els()).filter(e => e.props.locked && e.text.startsWith('S0.')).length;
    ok(`lock (${locked} locked)`, locked >= 3);
    await a.mouse.move(x, y); await a.mouse.down(); await a.mouse.move(x + 120, y + 80, { steps: 5 }); await a.mouse.up(); await a.waitForTimeout(400);
    const after = (await els()).filter(e => e.text === 'S0.3' && e.props.locked);
    ok('locked elements do not move', after.some(e => e.x === s1.x && e.y === s1.y));
    await a.mouse.click(x, y, { button: 'right' }); await a.click('.wb-menu-item:has-text("Unlock")'); await a.waitForTimeout(400);
  }
  // snapping: drag a free sticky near another; a guide shows while dragging
  await a.keyboard.press('Escape');
  {
    await a.keyboard.press('s'); const [x, y] = at(0.5, 0.75); await a.mouse.click(x, y);
    await a.waitForTimeout(150); await a.keyboard.type('Snapper'); await a.keyboard.press('Escape'); await a.waitForTimeout(400);
    const sn = (await els()).find(e => e.text === 'Snapper'), ref = (await els()).find(e => e.text === 'S0.45' && !e.props.locked);
    const [sx, sy] = await toScreen(sn.x + 30, sn.y + 30);
    const [tx] = await toScreen(ref.x + 30 + 3, 0);
    await a.mouse.move(sx, sy); await a.mouse.down(); await a.mouse.move(tx, sy, { steps: 6 });
    ok('alignment guide shows while dragging', !!(await a.$('.wb-guide')));
    await a.mouse.up(); await a.waitForTimeout(400);
    const moved = (await els()).find(e => e.text === 'Snapper');
    ok(`snaps to the other sticky's edge (${moved.x} vs ${ref.x})`, moved.x === ref.x);
  }
  // export PNG
  await a.click('button[aria-label=Export]');
  const [dl] = await Promise.all([a.waitForEvent('download'), a.click('.wb-export .wb-menu-item:has-text("PNG")')]);
  const file = OUT + '/board.png'; await dl.saveAs(file);
  const png = fs.readFileSync(file);
  ok(`PNG export (${png.length} bytes)`, png.length > 5000 && png.slice(1, 4).toString() === 'PNG');

  // laser + presenting/following with Grace
  const g = await open(tg);
  await g.goto(B + '#/page/' + page.id); await g.waitForSelector('.wb-canvas'); await g.waitForTimeout(1000);
  await a.click('.wb-peers button:has-text("Present")'); await a.waitForTimeout(300);
  await g.waitForSelector('.wb-follow-bar', { timeout: 4000 }).catch(() => {});
  ok('Grace follows the presenter', !!(await g.$('.wb-follow-bar')));
  await a.click('button[aria-label="Zoom in"]'); await a.click('button[aria-label="Zoom in"]'); await a.waitForTimeout(800);
  const za = await a.textContent('.zoom-label'), zg = await g.textContent('.zoom-label');
  ok(`follower's view tracks the presenter (${za} / ${zg})`, za === zg);
  await a.keyboard.press('l');
  {
    const [x, y] = at(0.5, 0.5);
    await a.mouse.move(x, y); await a.mouse.down();
    for (let i = 1; i <= 8; i++) { await a.mouse.move(x + i * 15, y + i * 6); await a.waitForTimeout(35); }
    ok('Grace sees the laser', !!(await g.waitForSelector('.wb-laser-trail', { timeout: 2000 }).catch(() => null)));
    await a.mouse.up();
  }
  await shot(g, 'w04-follow-laser');
  await g.click('.wb-follow-bar button:has-text("Stop")');
  ok('following can be stopped', !(await g.$('.wb-follow-bar')));
  await a.click('.wb-peers button:has-text("Stop presenting")');

  // pinch zoom on a touch screen
  const m = await open(ta, { viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true, deviceScaleFactor: 1 });
  await m.goto(B + '#/page/' + page.id); await m.waitForSelector('.wb-canvas'); await m.waitForTimeout(900);
  const mz0 = parseInt(await m.textContent('.zoom-label'));
  const cdp = await m.context().newCDPSession(m);
  const touch = (type, pts) => cdp.send('Input.dispatchTouchEvent', { type, touchPoints: pts.map(([x, y], id) => ({ x, y, id })) });
  await touch('touchStart', [[170, 400], [220, 400]]);
  for (let i = 1; i <= 6; i++) await touch('touchMove', [[170 - i * 15, 400], [220 + i * 15, 400]]);
  await touch('touchEnd', []);
  await m.waitForTimeout(300);
  const mz1 = parseInt(await m.textContent('.zoom-label'));
  ok(`pinch zooms in (${mz0}% -> ${mz1}%)`, mz1 > mz0 * 1.5);
  await shot(m, 'w05-phone');

  const real = errs.filter(e => !/favicon|ResizeObserver|WebSocket/.test(e));
  ok('no console errors' + (real.length ? ': ' + real.slice(0, 3).join(' | ') : ''), real.length === 0);
  await b.close();
  if (failed) { console.log(failed + ' failed'); process.exit(1); }
})().catch(e => { console.error(e); process.exit(1); });
