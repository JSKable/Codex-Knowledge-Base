const { chromium } = require('playwright');
// Two people at once: live-doc co-editing, whiteboard stickies and cursors, databases,
// comments with mentions, public links, notifications, light theme.
//   node tests/e2e/e2e2.js <out-dir>
// Needs ada@example.com (admin, from e2e.js) and grace@example.com / supersecret2.
const SP = process.argv[2] || '.';
require('fs').mkdirSync(`${SP}/shots`, { recursive: true });
const assert = require('assert');
const B = 'http://localhost:8099/';
async function login(browser, email, pw) {
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  const page = await ctx.newPage();
  page.errors = [];
  page.on('console', m => { if (m.type() === 'error') page.errors.push(`[${email}] ${m.text()}`); });
  page.on('pageerror', e => page.errors.push(`[${email}] pageerror ${e.message}`));
  await page.goto(B);
  await page.waitForSelector('.login-card');
  // switch to sign-in mode if needed
  const sw = await page.$('.login-switch button, .login-switch a');
  if (await page.$('input[autocomplete=name]')) { if (sw) await sw.click(); }
  await page.fill('input[type=email]', email);
  await page.fill('input[type=password]', pw);
  await page.click('button[type=submit]');
  await page.waitForSelector('.hero', { timeout: 15000 });
  return page;
}
(async () => {
  const browser = await chromium.launch();
  const a = await login(browser, 'ada@example.com', 'supersecret1');
  const g = await login(browser, 'grace@example.com', 'supersecret2');
  const shot = async (p, n) => { await p.waitForTimeout(800); await p.screenshot({ path: `${SP}/shots/${n}.png` }); };
  // find ids
  const pages = await a.evaluate(async () => {
    const t = localStorage.getItem('codex.token');
    const r = await fetch('/api/search?q=retro', { headers: { Authorization: 'Bearer ' + t } });
    const h = await r.json();
    const live = await (await fetch('/api/search?q=hackathon', { headers: { Authorization: 'Bearer ' + t } })).json();
    const dbs = await (await fetch('/api/databases', { headers: { Authorization: 'Bearer ' + t } })).json();
    return { wb: h.find(x => x.kind === 'whiteboard').page_id, live: live.find(x => x.kind === 'live').page_id, db: dbs[0].id };
  });
  // --- live doc co-editing
  await a.goto(B + '#/page/' + pages.live); await g.goto(B + '#/page/' + pages.live);
  await a.waitForSelector('.doc.editing'); await g.waitForSelector('.doc.editing');
  await a.waitForTimeout(1200);
  await a.click('.doc-tail'); await a.waitForTimeout(400);
  await a.keyboard.type('Realtime line typed by Ada', { delay: 15 });
  await a.waitForTimeout(1500);
  const seen = await g.evaluate(() => document.querySelector('.doc').innerText.includes('Realtime line typed by Ada'));
  console.log('grace sees ada typing:', seen);
  assert.ok(seen, 'live doc: Grace should see what Ada types');
  await shot(g, '20-live-grace');
  // --- whiteboard
  await a.goto(B + '#/page/' + pages.wb); await g.goto(B + '#/page/' + pages.wb);
  await a.waitForSelector('.wb-canvas'); await g.waitForSelector('.wb-canvas');
  await a.waitForTimeout(1200);
  const box = await a.$eval('.wb-canvas', e => { const r = e.getBoundingClientRect(); return { x: r.x, y: r.y, w: r.width, h: r.height }; });
  await a.mouse.move(box.x + box.w * 0.6, box.y + box.h * 0.5);
  await a.mouse.move(box.x + box.w * 0.62, box.y + box.h * 0.52);
  await a.keyboard.press('s');
  await a.mouse.click(box.x + box.w * 0.75, box.y + box.h * 0.3);
  await a.waitForTimeout(300); await a.keyboard.type('New idea from Ada');
  await a.mouse.click(box.x + 200, box.y + box.h - 40); // blur by clicking empty
  await a.click('.burst-btn >> nth=0');
  await a.mouse.move(box.x + box.w * 0.5, box.y + box.h * 0.4);
  await g.waitForTimeout(300);
  await shot(g, '21-wb-grace');
  const gText = await g.evaluate(() => document.querySelector('.wb-canvas').textContent.includes('New idea from Ada'));
  const cursor = !!(await g.$('.wb-cursor'));
  console.log('grace sees new sticky:', gText, 'cursor:', cursor);
  assert.ok(gText, "whiteboard: Grace should see Ada's new sticky");
  assert.ok(cursor, "whiteboard: Grace should see Ada's cursor");
  await shot(a, '22-wb-ada');
  // --- database
  await a.goto(B + '#/page/' + pages.db);
  await a.waitForSelector('.db-wrap');
  await a.click('.seg button:has-text("Table")');
  await a.waitForSelector('.db-table');
  await shot(a, '23-db-table');
  await a.click('.seg button:has-text("Board")');
  await a.waitForSelector('.kanban-col');
  await shot(a, '24-db-board');
  await a.click('.kanban-card >> nth=0');
  await a.waitForSelector('.drawer');
  await shot(a, '25-db-row');
  await a.keyboard.press('Escape');
  // --- comment with mention from grace on handbook
  const hb = await g.evaluate(async () => { const t = localStorage.getItem('codex.token'); const h = await (await fetch('/api/search?q=handbook', { headers: { Authorization: 'Bearer ' + t } })).json(); return h[0].page_id; });
  await g.goto(B + '#/page/' + hb);
  await g.waitForSelector('.page-head');
  await g.click('button[aria-label=Comments]');
  await g.fill('.comment-compose textarea', 'Looks great @ada — can we add the rollback steps?');
  await g.click('.comment-compose button:has-text("Send")');
  await g.waitForSelector('.thread');
  await shot(g, '26-comment');
  // share dialog
  await a.goto(B + '#/page/' + hb);
  await a.waitForSelector('.page-head');
  await a.click('button:has-text("Share")');
  await a.click('.tabs button:has-text("Public link")');
  await a.click('button:has-text("Create link")');
  await a.waitForSelector('.link-row');
  await shot(a, '27-share');
  const link = await a.$eval('.link-row code', e => e.textContent);
  // anonymous view
  const anon = await (await browser.newContext({ viewport: { width: 1280, height: 860 } })).newPage();
  await anon.goto(link); await anon.waitForSelector('.public-shell .page-head');
  await shot(anon, '28-public');
  // notifications for ada
  await a.goto(B + '#/');
  await a.waitForTimeout(500);
  await a.click('.topbar button[aria-label^=Notifications]').catch(() => {});
  await shot(a, '29-notifs');
  // light theme
  await a.evaluate(() => { localStorage.setItem('codex.theme', 'light'); });
  await a.goto(B + '#/page/' + pages.wb); await a.reload();
  await a.waitForSelector('.wb-canvas');
  await shot(a, '30-wb-light');
  const errors = [...a.errors, ...g.errors];
  console.log(errors.slice(0, 30).join('\n'));
  await browser.close();
  const fatal = errors.filter(e => /pageerror|panicked/.test(e));
  if (fatal.length) { console.error('FAILED: page errors\n' + fatal.join('\n')); process.exit(1); }
  console.log('e2e2: all passed');
})().catch(e => { console.error('FAILED', e); process.exit(1); });
