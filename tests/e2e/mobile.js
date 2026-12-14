// Phone layout: the sidebar drawer (swipes, scrim, Android Back button) and the
// Admin page with a member who has never been active.
//
//   node tests/e2e/mobile.js [base-url]      (default http://localhost:8099/)
//
// Start from a fresh data directory: the first account registered is the admin.
// `page.goBack()` stands in for Android's Back button, which in the app walks
// the WebView's history the same way.
const { chromium, devices } = require('playwright');
const assert = require('assert');
const B = process.argv[2] || 'http://localhost:8099/';

(async () => {
  const browser = await chromium.launch();
  const ctx = await browser.newContext({ ...devices['Pixel 7'] });
  const page = await ctx.newPage();
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));

  const isOpen = () => page.evaluate(() => !document.querySelector('.app').classList.contains('sidebar-collapsed'));
  const hash = () => page.evaluate(() => location.hash || '#/');
  const settle = () => page.waitForTimeout(400);
  const cdp = await ctx.newCDPSession(page);
  const swipe = async (x0, x1, y = 600) => {
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x: x0, y }] });
    for (let i = 1; i <= 8; i++) {
      await cdp.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ x: x0 + (x1 - x0) * i / 8, y }] });
      await page.waitForTimeout(16);
    }
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
    await settle();
  };
  const back = async () => { await page.goBack({ waitUntil: 'commit' }).catch(() => {}); await settle(); };
  const step = async (name, f) => { await f(); console.log('ok -', name); };

  // Register the first account (the admin).
  await page.goto(B);
  await page.waitForSelector('.login-card');
  if (!(await page.$('input[autocomplete=name]'))) await page.click('text=Create one').catch(() => {});
  await page.fill('input[autocomplete=name]', 'Ada Lovelace');
  await page.fill('input[type=email]', 'ada@example.com');
  await page.fill('input[type=password]', 'supersecret1');
  await page.click('button[type=submit]');
  await page.waitForSelector('.hero', { timeout: 15000 });

  await step('drawer starts closed on a phone', async () => assert.equal(await isOpen(), false));

  await step('swipe right opens, swipe left closes', async () => {
    await swipe(30, 300); assert.equal(await isOpen(), true);
    await swipe(350, 60); assert.equal(await isOpen(), false);
  });

  await step('a short or vertical swipe does not open it', async () => {
    await swipe(30, 70); assert.equal(await isOpen(), false);
  });

  await step('Back closes the open drawer and stays on the page', async () => {
    await page.goto(B + '#/portal'); await settle();
    await swipe(30, 300); assert.equal(await isOpen(), true);
    await back();
    assert.equal(await isOpen(), false);
    assert.equal(await hash(), '#/portal');
  });

  await step('picking a page in the drawer closes it, and Back returns in one press', async () => {
    await page.click('.topbar .mobile-only'); await settle();
    assert.equal(await isOpen(), true);
    await page.click('.nav-item >> text=Glossary'); await settle();
    assert.equal(await isOpen(), false);
    assert.equal(await hash(), '#/glossary');
    await back();
    assert.equal(await hash(), '#/portal');
    assert.equal(await isOpen(), false);
  });

  await step('closing with the scrim or a swipe leaves no extra Back step', async () => {
    await page.click('.topbar .mobile-only'); await settle();
    await page.click('.nav-item >> text=Glossary'); await settle();   // history: portal, glossary
    await swipe(30, 300); assert.equal(await isOpen(), true);
    await page.mouse.click(390, 400); await settle();                  // the scrim
    assert.equal(await isOpen(), false);
    await swipe(30, 300); await swipe(350, 60);
    assert.equal(await isOpen(), false);
    await back();
    assert.equal(await hash(), '#/portal');
  });

  await step('Admin lists a member who has never been active', async () => {
    const created = await page.evaluate(async () => {
      const r = await fetch('/api/admin/users', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json', Authorization: 'Bearer ' + localStorage.getItem('codex.token') },
        body: JSON.stringify({ email: 'newbie@example.com', name: 'New Person', role: 'member', password: 'supersecret2' }),
      });
      return r.status;
    });
    assert.ok(created < 300, 'create user: HTTP ' + created);
    await page.goto(B + '#/admin'); await page.waitForTimeout(1200);
    const toasts = await page.$$eval('.toast', ts => ts.map(t => t.textContent));
    assert.deepEqual(toasts.filter(t => /Bad response|doesn.t understand/.test(t)), []);
    const row = await page.locator('tr', { hasText: 'newbie@example.com' }).textContent();
    assert.match(row, /never/);
  });

  // Desktop: the sidebar is a column, not a drawer, and toggling it adds no history.
  await step('desktop sidebar is unchanged', async () => {
    const token = await page.evaluate(() => localStorage.getItem('codex.token'));
    const desk = await browser.newContext({ viewport: { width: 1440, height: 900 } });
    await desk.addInitScript(t => localStorage.setItem('codex.token', t), token);
    const dp = await desk.newPage();
    dp.on('pageerror', e => errors.push(e.message));
    await dp.goto(B); await dp.waitForSelector('.hero');
    const open = () => dp.evaluate(() => !document.querySelector('.app').classList.contains('sidebar-collapsed'));
    assert.equal(await open(), true);
    const len = await dp.evaluate(() => history.length);
    await dp.click('.nav-item >> text=Portal'); await dp.waitForTimeout(300);
    assert.equal(await open(), true, 'navigating keeps it open');
    await dp.click('[title="Collapse sidebar"]'); await dp.waitForTimeout(300);
    assert.equal(await open(), false);
    await dp.click('[title="Expand sidebar"]'); await dp.waitForTimeout(300);
    assert.equal(await open(), true);
    assert.equal(await dp.evaluate(() => history.length), len + 1, 'only the navigation added history');
    await desk.close();
  });

  await browser.close();
  assert.deepEqual(errors, []);
  console.log('all passed');
})().catch(e => { console.error(e); process.exit(1); });
