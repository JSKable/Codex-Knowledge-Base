const { chromium } = require('playwright');
// Onboarding, phones, accessibility, polish and admin: template previews, inviting from
// Home, sample-content removal (typed confirmation), admin navigation, sorting and bulk
// roles, audit filters, skip link, text size, undo after archive and move, plain errors,
// bottom tabs, pull to refresh, long-press block menu and the keyboard bar.
//   node tests/e2e/polish.js <base-url> <out-dir>   (a fresh server: this removes the demo)
const fs = require('fs');
const B = process.argv[2] || 'http://localhost:8096/', OUT = (process.argv[3] || '.') + '/shots';
fs.mkdirSync(OUT, { recursive: true });
let failed = 0;
const ok = (name, cond) => { if (!cond) failed++; console.log((cond ? 'ok   ' : 'FAIL ') + name); };
const post = async (path, body, token) => (await fetch(B + path.slice(1), { method: 'POST', headers: { 'content-type': 'application/json', ...(token ? { authorization: 'Bearer ' + token } : {}) }, body: JSON.stringify(body) })).json();
(async () => {
  let r = await post('/api/auth/register', { email: 'ada@example.com', name: 'Ada Lovelace', password: 'supersecret1' });
  if (!r.token) r = await post('/api/auth/login', { email: 'ada@example.com', password: 'supersecret1' });
  const T = r.token;
  for (const [e, n] of [['grace@example.com', 'Grace Hopper'], ['linus@example.com', 'Linus T']]) await post('/api/admin/users', { email: e, name: n, password: 'supersecret2', role: 'member' }, T);
  const b = await chromium.launch();
  const errs = [];
  const open = async (opts = {}) => {
    const p = await (await b.newContext({ viewport: { width: 1440, height: 900 }, ...opts })).newPage();
    p.on('pageerror', e => errs.push(e.message)); p.on('console', m => m.type() === 'error' && !/status of 4\d\d/.test(m.text()) && errs.push(m.text()));
    await p.goto(B); await p.evaluate(t => localStorage.setItem('codex.token', t), T); await p.goto(B); await p.waitForSelector('.hero, .bottom-tabs', { timeout: 20000 });
    return p;
  };
  const p = await open();
  const api = (path, method = 'GET') => p.evaluate(async ([path, method]) => (await fetch(path, { method, headers: { Authorization: 'Bearer ' + localStorage.getItem('codex.token') } })).json(), [path, method]);
  const shot = async (pg, n) => { await pg.waitForTimeout(300); await pg.screenshot({ path: `${OUT}/${n}.png` }); };

  // skip link is the first thing keyboard users reach
  await p.keyboard.press('Tab');
  ok('skip link first in tab order', (await p.evaluate(() => document.activeElement.className)).includes('skip-link'));
  await p.keyboard.press('Enter');
  ok('skip link moves focus to the content', await p.evaluate(() => document.activeElement.id === 'main-content'));

  // template gallery preview
  await p.click('.hero-actions .btn'); await p.waitForSelector('.template-preview');
  await p.click('.template:has-text("Meeting notes")'); await p.waitForTimeout(500);
  ok('template preview shows its blocks', (await p.textContent('.template-preview')).includes('Agenda'));
  await shot(p, 'h01-templates');
  await p.keyboard.press('Escape'); await p.click('.modal-backdrop', { position: { x: 5, y: 5 } }).catch(() => {});

  // sample content: typed confirmation
  await p.goto(B + '#/'); await p.waitForSelector('.sample-card');
  const before = (await api('/api/admin/sample-content')).pages;
  await p.click('.sample-card button'); await p.waitForSelector('.confirm-modal');
  ok('confirm button locked until typed', await p.$eval('.confirm-modal .btn.danger', b => b.disabled));
  await p.fill('.confirm-modal input', 'remove');
  ok('typing the word unlocks it', !(await p.$eval('.confirm-modal .btn.danger', b => b.disabled)));
  await p.click('.confirm-modal .btn.danger'); await p.waitForTimeout(800);
  ok(`sample content removed (${before} pages)`, before > 0 && (await api('/api/admin/sample-content')).pages === 0);

  // a space and pages to work with
  const sp = await p.evaluate(async () => (await (await fetch('/api/spaces', { method: 'POST', headers: { 'content-type': 'application/json', Authorization: 'Bearer ' + localStorage.getItem('codex.token') }, body: JSON.stringify({ name: 'Team' }) })).json()));
  const mk = (title, parent) => p.evaluate(async ([s, title, parent]) => (await (await fetch('/api/pages', { method: 'POST', headers: { 'content-type': 'application/json', Authorization: 'Bearer ' + localStorage.getItem('codex.token') }, body: JSON.stringify({ space_id: s, parent_id: parent, title, kind: 'page' }) })).json()), [sp.id, title, parent]);
  const a = await mk('Alpha', null), bb = await mk('Beta', null);

  // invite from Home (Get started is shown while steps remain)
  await p.evaluate(() => localStorage.removeItem('codex.getstarted.hidden'));
  await p.goto(B + '#/'); await p.waitForTimeout(600);
  const step = await p.$('.step:has-text("Invite your team")');
  if (step) {
    await step.click(); await p.waitForSelector('.invite-form');
    await p.fill('.invite-form input[type=email]', 'new.person@example.com'); await p.keyboard.press('Enter');
    await p.waitForSelector('.invite-made', { timeout: 5000 }).catch(() => {});
    ok('invite from Home makes an account', (await p.textContent('.invite-form')).includes('new.person@example.com'));
  } else {
    // with others already invited the step is done; use the form through the API check instead
    ok('invite step present on Home (done: team already invited)', !!(await p.$('.step.done:has-text("Invite your team")')));
  }

  // archive with undo
  await p.goto(B + '#/page/' + a.id); await p.waitForSelector('.page-head');
  await p.click('button[aria-label="More actions"]');
  await p.waitForSelector('.menu-item:has-text("Archive")'); await p.click('.menu-item:has-text("Archive")');
  await p.waitForSelector('.toast-action:has-text("Undo")');
  ok('archived (no confirm dialog)', (await api('/api/pages/' + a.id)).meta?.archived === true);
  await p.click('.toast-action:has-text("Undo")'); await p.waitForTimeout(800);
  ok('undo restores the page', (await api('/api/pages/' + a.id)).meta?.archived === false);

  // plain-language error for a page that isn't there
  await p.goto(B + '#/page/doesnotexist0000'); await p.waitForTimeout(1200);
  const body = await p.textContent('.content');
  ok('missing page explained in plain words', /doesn.t exist|not found|moved, archived or deleted/i.test(body) && !/rusqlite|database error/i.test(body));

  // admin: left nav, sorting, bulk role, typed deactivate
  await p.goto(B + '#/admin/users'); await p.waitForSelector('.admin-nav');
  ok('admin sections in a left nav', (await p.$$('.admin-nav a')).length >= 8);
  await p.selectOption('select[aria-label="Sort people"]', 'role'); await p.waitForTimeout(200);
  ok('sorted by role: admin first', (await p.textContent('tbody tr >> nth=0')).includes('Ada'));
  await p.check('input[aria-label="Select Grace Hopper"]'); await p.check('input[aria-label="Select Linus T"]');
  await p.waitForSelector('.selection-bar');
  await p.selectOption('.selection-bar select[aria-label="Set role"]', 'guest'); await p.waitForTimeout(1000);
  const users = await api('/api/admin/users');
  ok('bulk role change', users.filter(u => u.user.role === 'guest').length === 2);
  await shot(p, 'h02-admin');
  await p.click('tr:has-text("Linus T") button:has-text("Deactivate")'); await p.waitForSelector('.confirm-modal');
  await p.fill('.confirm-modal input', 'linus@example.com'); await p.click('.confirm-modal .btn.danger'); await p.waitForTimeout(800);
  ok('typed confirmation deactivates', (await api('/api/admin/users')).find(u => u.user.email === 'linus@example.com').user.disabled === true);
  // audit filters
  await p.goto(B + '#/admin/audit'); await p.waitForSelector('select[aria-label=Action]');
  const all = (await p.$$('tbody tr')).length;
  await p.selectOption('select[aria-label=Action]', 'user.'); await p.waitForTimeout(700);
  const users_only = await p.$$eval('tbody tr td:nth-child(3)', tds => tds.map(t => t.textContent));
  ok(`audit filtered by action (${all} -> ${users_only.length})`, users_only.length > 0 && users_only.length < all && users_only.every(t => t.startsWith('user.')));
  await shot(p, 'h03-audit');

  // text size
  await p.goto(B + '#/settings'); await p.waitForSelector('button:has-text("Large")');
  await p.click('button:has-text("Large")');
  ok('text size applies to the page', (await p.evaluate(() => document.documentElement.dataset.text)) === 'lg');
  await p.click('button:has-text("Default")');

  // move in the sidebar with undo (API-level move, then the toast's Undo)
  await p.goto(B + '#/space/' + sp.id); await p.reload(); await p.waitForSelector('.space-row'); await p.waitForTimeout(500);
  if (!(await p.$('.tree-row:has-text("Beta")'))) { await p.click('.space:has(.space-link:has-text("Team")) .twisty'); await p.waitForTimeout(400); }
  // drag Beta onto Alpha in the tree
  const src = await p.$('.tree-row:has-text("Beta")'), dst = await p.$('.tree-row:has-text("Alpha")');
  if (src && dst) {
    const sb = await src.boundingBox(), db = await dst.boundingBox();
    await p.mouse.move(sb.x + 40, sb.y + sb.height / 2); await p.mouse.down();
    await p.mouse.move(db.x + 60, db.y + db.height / 2, { steps: 12 }); await p.waitForTimeout(150); await p.mouse.up();
    await p.waitForSelector('.toast-action:has-text("Undo")', { timeout: 4000 }).catch(() => {});
    const moved = (await api('/api/pages/' + bb.id)).meta.parent_id === a.id;
    ok('drag in the sidebar moves the page', moved);
    if (moved) { await p.click('.toast-action:has-text("Undo")'); await p.waitForTimeout(900); }
    ok('undo puts it back', (await api('/api/pages/' + bb.id)).meta.parent_id === null);
  } else ok('sidebar rows for the move test', false);

  // phone
  const m = await open({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, deviceScaleFactor: 2 });
  await m.waitForSelector('.bottom-tabs');
  ok('bottom tabs on phones', await m.isVisible('.bottom-tabs'));
  await m.tap('.bottom-tabs a:has-text("Inbox")'); await m.waitForTimeout(500);
  ok('inbox tab opens the inbox', m.url().includes('#/inbox'));
  const bh = await m.$eval('.bottom-tabs .tab', t => t.getBoundingClientRect().height);
  ok(`tap targets at least 44px (${bh})`, bh >= 44);
  await shot(m, 'h04-phone');
  // pull to refresh
  await m.goto(B + '#/'); await m.waitForTimeout(800);
  const cdp = await m.context().newCDPSession(m);
  const touch = (type, pts) => cdp.send('Input.dispatchTouchEvent', { type, touchPoints: pts.map(([x, y], id) => ({ x, y, id })) });
  await touch('touchStart', [[200, 200]]);
  for (let i = 1; i <= 10; i++) await touch('touchMove', [[200, 200 + i * 22]]);
  ok('pull indicator shows', (await m.$eval('.ptr', e => e.textContent)).includes('Release'));
  await touch('touchEnd', []); await m.waitForTimeout(300);
  ok('pull to refresh announces it', (await m.textContent('#announcer')).includes('Refreshed'));
  // editor on a phone: keyboard bar and long-press menu
  await m.goto(B + '#/page/' + a.id); await m.waitForSelector('.page-head');
  const edit = await m.$('button:has-text("Edit")'); if (edit) await edit.tap();
  await m.waitForSelector('.editable', { timeout: 5000 });
  await m.tap('.editable >> nth=0'); await m.waitForTimeout(400);
  ok('keyboard bar while writing', await m.isVisible('.keyboard-bar'));
  await shot(m, 'h05-keyboard-bar');
  const eb = await (await m.$('.blk >> nth=0')).boundingBox();
  await touch('touchStart', [[eb.x + 60, eb.y + 10]]); await m.waitForTimeout(800); await touch('touchEnd', []);
  await m.waitForTimeout(300);
  ok('long-press opens the block menu', !!(await m.$('.block-menu, .blk-menu')));

  // light theme screenshots for review
  await p.evaluate(() => localStorage.setItem('codex.theme', 'light')); await p.goto(B + '#/'); await p.reload(); await p.waitForSelector('.hero'); await p.waitForTimeout(800); await shot(p, 'h06-light-home');

  const real = errs.filter(e => !/favicon|ResizeObserver|WebSocket/.test(e));
  ok('no console errors' + (real.length ? ': ' + real.slice(0, 3).join(' | ') : ''), real.length === 0);
  await b.close();
  if (failed) { console.log(failed + ' failed'); process.exit(1); }
})().catch(e => { console.error(e); process.exit(1); });
