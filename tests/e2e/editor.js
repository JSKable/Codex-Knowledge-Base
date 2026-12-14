const { chromium } = require('playwright');
// Editor: block menu, undo/redo, slash picker, mentions, paste, cover, width, contents, shortcuts.
//   node tests/e2e/editor.js <out-dir>   (needs ada@example.com from e2e.js)
const OUT = (process.argv[2] || '.') + '/shots', B = 'http://localhost:8099/';
require('fs').mkdirSync(OUT, { recursive: true });
let failed = 0;
(async () => {
  const b = await chromium.launch();
  const ctx = await b.newContext({ viewport: { width: 1440, height: 900 } });
  const p = await ctx.newPage(); const errs = [];
  p.on('pageerror', e => errs.push(e.message)); p.on('console', m => m.type() === 'error' && errs.push(m.text()));
  const r = await (await fetch(B + 'api/auth/login', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ email: 'ada@example.com', password: 'supersecret1' }) })).json();
  await p.goto(B); await p.evaluate(t => localStorage.setItem('codex.token', t), r.token); await p.goto(B); await p.waitForSelector('.hero');
  const api = (path) => p.evaluate(async (path) => (await fetch(path, { headers: { Authorization: 'Bearer ' + localStorage.getItem('codex.token') } })).json(), path);
  const hb = (await api('/api/search?q=handbook'))[0].page_id;
  const shot = async (n) => { await p.waitForTimeout(500); await p.screenshot({ path: `${OUT}/${n}.png` }); };
  const count = () => p.$$eval('.doc.editing .blk', e => e.length);
  const ok = (name, cond) => { if (!cond) failed++; console.log((cond ? 'ok   ' : 'FAIL ') + name); };

  await p.goto(B + '#/page/' + hb); await p.waitForSelector('.page-head');
  await p.keyboard.press('e'); await p.waitForSelector('.doc.editing');
  const n0 = await count();
  // block menu: duplicate, then undo / redo
  const first = p.locator('.doc.editing .blk').nth(2);
  await first.hover(); await first.locator('.blk-handle').click(); await p.waitForSelector('.block-menu');
  await shot('c01-block-menu');
  await p.click('.block-menu button:has-text("Duplicate")'); await p.waitForTimeout(300);
  ok('duplicate adds the block', await count() === n0 + 1);
  await p.keyboard.press('Control+z'); await p.waitForTimeout(300);
  ok('undo removes it again', await count() === n0);
  await p.keyboard.press('Control+Shift+z'); await p.waitForTimeout(300);
  ok('redo brings it back', await count() === n0 + 1);
  await p.keyboard.press('Control+z'); await p.waitForTimeout(300);
  // turn into heading
  await first.hover(); await first.locator('.blk-handle').click(); await p.click('.block-menu button:has-text("Turn into")');
  await p.click('.turn-into button:has-text("Heading 3")'); await p.waitForTimeout(300);
  ok('turn into heading 3', await first.evaluate(e => e.className.includes('blk-h3')));
  await p.keyboard.press('Control+z'); await p.waitForTimeout(300);
  ok('undo turn into', await first.evaluate(e => !e.className.includes('blk-h3')));
  // + adds a block with the picker open
  await first.hover(); await first.locator('.blk-add').click(); await p.waitForSelector('.slash-menu');
  ok('+ opens block picker with sections', (await p.$$eval('.slash-section', e => e.map(x => x.textContent))).includes('Basic blocks'));
  await shot('c02-slash');
  await p.keyboard.type('/hdg'); await p.waitForTimeout(200);
  ok('fuzzy "hdg" finds a heading', (await p.$eval('.slash-item.selected', e => e.textContent)).includes('Heading'));
  await p.keyboard.press('Escape');
  await p.keyboard.press('Control+a'); await p.keyboard.press('Backspace');
  // mentions
  await p.keyboard.type('Due @to'); await p.waitForSelector('.mention-menu .slash-item');
  await shot('c03-mention');
  await p.keyboard.press('Enter'); await p.waitForTimeout(300);
  ok('@today inserts a date chip', await p.evaluate(() => !!document.querySelector('.doc.editing [data-mention^="date:"]')));
  await p.keyboard.type(' see [[runb'); await p.waitForTimeout(900);
  await p.waitForSelector('.mention-menu .slash-item');
  await p.keyboard.press('Enter'); await p.waitForTimeout(300);
  ok('[[ inserts a page link', await p.evaluate(() => [...document.querySelectorAll('.doc.editing a[href^="#/page/"]')].some(a => a.textContent.includes('Runbook'))));
  // paste a table
  await p.keyboard.press('Enter');
  await p.evaluate(() => {
    const dt = new DataTransfer(); dt.setData('text/plain', 'Name\tRole\nAda\tAdmin\nGrace\tMember');
    document.activeElement.dispatchEvent(new ClipboardEvent('paste', { clipboardData: dt, bubbles: true, cancelable: true }));
  });
  await p.waitForTimeout(400);
  ok('pasted cells become a table', await p.evaluate(() => !!document.querySelector('.doc.editing .blk-table td')));
  // markdown paste
  await p.evaluate(() => {
    const dt = new DataTransfer(); dt.setData('text/plain', '## Pasted heading\n- one\n- two');
    document.activeElement.dispatchEvent(new ClipboardEvent('paste', { clipboardData: dt, bubbles: true, cancelable: true }));
  });
  await p.waitForTimeout(400);
  ok('pasted markdown becomes blocks', await p.evaluate(() => [...document.querySelectorAll('.doc.editing .blk-h2')].some(b => b.textContent.includes('Pasted heading'))));
  await shot('c04-pasted');
  // cover + width + word count
  await p.keyboard.press('Escape'); await p.waitForTimeout(300);
  await p.hover('.page-head'); await p.click('button:has-text("Add cover")'); await p.click('.cover-swatch >> nth=1'); await p.waitForTimeout(300);
  ok('cover set', !!(await p.$('.page-cover')));
  await p.click('.page-topbar button[aria-label="More actions"]');
  const info = await p.$eval('.menu-info', e => e.textContent); ok('word count shown: ' + info, /words? · \d+ min read/.test(info));
  await p.click('.seg.mini button:has-text("Narrow")'); await p.waitForTimeout(300);
  ok('narrow width', !!(await p.$('.page-content.width-narrow')));
  await p.mouse.click(10, 880);
  await p.reload(); await p.waitForSelector('.page-head'); await p.waitForTimeout(500);
  ok('cover and width saved', !!(await p.$('.page-cover')) && !!(await p.$('.page-content.width-narrow')));
  await shot('c05-cover');
  // toc follows scrolling
  await p.$eval('.content', e => e.scrollTop = 0); await p.waitForTimeout(300);
  const t1 = await p.$eval('.floating-toc a.active', e => e.textContent).catch(() => '');
  await p.$eval('.content', e => e.scrollTop = e.scrollHeight); await p.waitForTimeout(400);
  const t2 = await p.$eval('.floating-toc a.active', e => e.textContent).catch(() => '');
  ok(`toc follows: "${t1}" -> "${t2}"`, t1 && t2 && t1 !== t2);
  // ? sheet
  await p.mouse.click(700, 500); await p.keyboard.press('?'); await p.waitForTimeout(300);
  ok('? opens shortcuts', !!(await p.$('.shortcuts'))); await shot('c06-shortcuts');
  console.log('errors:', errs.join(' | ') || 'none');
  await b.close();
  if (failed || errs.some(e => /panicked|pageerror/.test(e))) { console.error(`FAILED: ${failed} editor checks`); process.exit(1); }
  console.log('editor: all passed');
})().catch(e => { console.error('FAILED', e); process.exit(1); });
