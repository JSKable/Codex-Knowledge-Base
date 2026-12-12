// Measures how long the app freezes in a large workspace: loading, opening a page,
// and typing a page title (each pause refreshes the sidebar).
//
//   1. Start a server with an empty data dir and register ada@example.com / supersecret1.
//   2. Stop it, run `python3 tests/scale/seed.py <data-dir>/codex.db` (16,431 pages), start it again.
//   3. node tests/scale/freeze.js
//
// "long tasks" are stretches where the browser could not respond to clicks.
const { chromium } = require('playwright');
(async () => {
  const b = await chromium.launch(); const p = await b.newPage({ viewport: { width: 1360, height: 880 } });
  await p.addInitScript(() => { window.__long = []; new PerformanceObserver(l => l.getEntries().forEach(e => window.__long.push(Math.round(e.duration)))).observe({ type: 'longtask', buffered: true }); });
  await p.goto('http://localhost:8099/'); await p.waitForSelector('.login-card');
  await p.fill('input[type=email]', 'ada@example.com'); await p.fill('input[type=password]', 'supersecret1');
  await p.click('button[type=submit]'); await p.waitForSelector('.hero');
  await p.waitForFunction(() => document.querySelectorAll('.tree-row').length > 60, null, { timeout: 120000 });
  await p.waitForTimeout(1500);
  const take = () => p.evaluate(() => { const l = window.__long; window.__long = []; return { count: l.length, total: l.reduce((a, b) => a + b, 0), max: Math.max(0, ...l) }; });
  console.log('load: long tasks', await take());
  // open an imported page and edit its title (draft page title edits bump the tree)
  const t0 = Date.now();
  await p.click('.tree-link:has-text("Imported page 3")', { timeout: 120000 }); await p.waitForSelector('.page-head', { timeout: 120000 });
  console.log('open page ms', Date.now() - t0, await take());
  // create a page in the big space (refreshes the tree), then type a title (refreshes after each pause)
  await p.click('.space-row:has-text("Notion import") .row-action'); await p.waitForSelector('.modal');
  await p.click('.modal .btn.primary:has-text("Create")'); await p.waitForSelector('.title-input', { timeout: 120000 });
  await p.waitForTimeout(1500); await take();
  const t1 = Date.now();
  for (const w of ['Quarterly', ' planning', ' notes']) { await p.type('.title-input', w, { delay: 30 }); await p.waitForTimeout(600); }
  await p.waitForFunction(() => [...document.querySelectorAll('.tree-link')].some(a => a.textContent.includes('Quarterly planning notes')), null, { timeout: 120000 });
  console.log('typing title (3 sidebar refreshes) ms', Date.now() - t1, await take());
  // responsiveness right after: how long until a click lands
  const t2 = Date.now(); await p.click('.nav-item >> text=Portal'); await p.waitForFunction(() => location.hash === '#/portal');
  console.log('next click ms', Date.now() - t2);
  await b.close();
})();
