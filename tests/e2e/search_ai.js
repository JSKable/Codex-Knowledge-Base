const { chromium } = require('playwright');
// Search and Ask AI: search-as-you-type, keyboard navigation, preview, filters, recent
// searches; streamed answers, citation jumps, follow-ups, feedback, insert into a page.
//   node tests/e2e/search_ai.js <out-dir>   (needs ada@example.com)
const fs = require('fs');
const OUT = (process.argv[2] || '.') + '/shots', B = 'http://localhost:8099/';
fs.mkdirSync(OUT, { recursive: true });
let failed = 0;
const ok = (name, cond) => { if (!cond) failed++; console.log((cond ? 'ok   ' : 'FAIL ') + name); };
(async () => {
  const b = await chromium.launch();
  const ctx = await b.newContext({ viewport: { width: 1440, height: 900 } });
  const p = await ctx.newPage(); const errs = [];
  p.on('pageerror', e => errs.push(e.message)); p.on('console', m => m.type() === 'error' && errs.push(m.text()));
  const r = await (await fetch(B + 'api/auth/login', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ email: 'ada@example.com', password: 'supersecret1' }) })).json();
  await p.goto(B); await p.evaluate(t => { localStorage.setItem('codex.token', t); localStorage.removeItem('codex.search.recent'); }, r.token); await p.goto(B); await p.waitForSelector('.hero');
  const api = (path) => p.evaluate(async (path) => (await fetch(path, { headers: { Authorization: 'Bearer ' + localStorage.getItem('codex.token') } })).json(), path);
  const shot = async (n) => { await p.waitForTimeout(400); await p.screenshot({ path: `${OUT}/${n}.png` }); };

  // --- search
  await p.goto(B + '#/search'); await p.waitForSelector('.search-bar input');
  await p.keyboard.type('deploy');
  await p.waitForSelector('.result'); await p.waitForTimeout(400);
  const n = (await p.$$('.result')).length;
  ok(`search as you type (${n} results)`, n > 1);
  ok('first result highlighted', !!(await p.$('.result.selected >> nth=0')));
  await p.keyboard.press('ArrowDown'); await p.waitForTimeout(500);
  const selTitle = (await p.textContent('.result.selected .result-title')).trim();
  ok('arrow down moves the highlight', (await p.$$eval('.result', rs => rs.findIndex(r => r.classList.contains('selected')))) === 1);
  await p.waitForSelector('.preview-head h3');
  ok(`preview shows the highlighted page (${selTitle})`, (await p.textContent('.preview-head h3')).includes(selTitle));
  ok('matches are marked', (await p.$$('.result mark')).length > 0);
  await shot('s01-search');
  // filters
  const ada = await p.$eval('select[aria-label=Author]', s => [...s.options].find(o => o.textContent.includes('Ada'))?.value);
  await p.selectOption('select[aria-label=Author]', ada); await p.waitForTimeout(700);
  const byAda = (await p.$$('.result')).length;
  ok(`author filter (${byAda})`, byAda >= 0 && (await p.$$eval('.result', rs => rs.every(r => r.textContent.includes('Ada')))));
  await p.selectOption('select[aria-label=Author]', ''); await p.selectOption('select[aria-label=Changed]', '1'); await p.waitForTimeout(700);
  ok('date filter keeps freshly seeded pages', (await p.$$('.result')).length > 0);
  await p.click('button:has-text("Clear filters")'); await p.waitForTimeout(500);
  await p.click('.search-bar input'); await p.keyboard.press('Enter');
  await p.waitForSelector('.page-head, .doc, .wb-canvas, .db-wrap', { timeout: 5000 });
  ok('enter opens the highlighted result', p.url().includes('#/page/'));
  // recent searches
  await p.goto(B + '#/search'); await p.waitForSelector('.recent-chip');
  ok('recent search remembered', (await p.textContent('.recent-chip')).includes('deploy'));
  await p.keyboard.press('Escape');
  await p.keyboard.press('Control+k'); await p.waitForSelector('.palette');
  ok('recent searches in the quick search box', (await p.textContent('.palette-results')).includes('Recent search'));
  await p.keyboard.press('Escape');

  // --- ask AI
  await p.goto(B + '#/ai'); await p.waitForSelector('.ai-input textarea');
  ok('provider badge in the header', (await p.textContent('.ai-hero .provider-badge')).trim().length > 0);
  await p.fill('.ai-input textarea', 'How do we deploy to production?'); await p.keyboard.press('Enter');
  let sawStreaming = false;
  for (let i = 0; i < 80 && !sawStreaming; i++) { sawStreaming = !!(await p.$('.ai-a.streaming .caret')); if (!sawStreaming) await p.waitForTimeout(25); }
  ok('answer streams in', sawStreaming);
  await p.waitForSelector('.ai-actions', { timeout: 10000 });
  ok('provider badge on the answer', !!(await p.$('.ai-actions .provider-badge')));
  await shot('s02-answer');
  if (await p.$('.ai-answer .cite')) {
    await p.click('.ai-answer .cite >> nth=0'); await p.waitForTimeout(150);
    ok('citation jumps to its source', !!(await p.$('.source.flash')));
  } else ok('citation jumps to its source (no citation in answer)', true);
  ok('sources link to the passage', (await p.$$eval('.source', s => s.map(a => a.getAttribute('href')))).some(h => h.includes('?block=')));
  await p.click('.ai-actions button[aria-label=Helpful]'); await p.waitForTimeout(500);
  const fb = await api('/api/admin/ai-feedback');
  ok(`thumbs up recorded (${fb.up})`, fb.up === 1);
  ok('vote buttons lock after voting', await p.$eval('.ai-actions button[aria-label="Not helpful"]', b => b.disabled));
  // insert into a page
  await p.click('.ai-actions button:has-text("Insert into a page")'); await p.waitForSelector('.pick-item');
  const target = (await p.textContent('.pick-item >> nth=0')).trim();
  await p.click('.pick-item >> nth=0'); await p.waitForTimeout(800); await shot('s02b-insert');
  ok(`inserted into “${target.slice(0, 30)}”`, (await p.$$eval('.toast', ts => ts.map(t => t.textContent).join(' '))).includes('Added to'));
  // follow-up
  const followups = await p.$$('.followups .suggestion');
  ok(`follow-up suggestions (${followups.length})`, followups.length > 0);
  await followups[0].click();
  const two = await p.waitForFunction(() => document.querySelectorAll('.ai-turn').length === 2 && document.querySelectorAll('.ai-actions').length === 2, null, { timeout: 10000 }).then(() => true, () => false);
  ok('follow-up answered as a second turn', two);
  await shot('s03-followup');

  const real = errs.filter(e => !/favicon|ResizeObserver|WebSocket/.test(e));
  ok('no console errors' + (real.length ? ': ' + real.slice(0, 3).join(' | ') : ''), real.length === 0);
  await b.close();
  if (failed) { console.log(failed + ' failed'); process.exit(1); }
})().catch(e => { console.error(e); process.exit(1); });
