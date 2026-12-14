const { chromium } = require('playwright');
// Two people working together: request access, inline comment highlights, resolve with
// undo, reactions, presence and follow mode, watching, notification settings.
//   node tests/e2e/collaboration.js <out-dir>   (needs ada@ and grace@example.com)
const OUT = (process.argv[2] || '.') + '/shots', B = 'http://localhost:8099/';
require('fs').mkdirSync(OUT, { recursive: true });
let failed = 0;
const ok = (name, cond) => { if (!cond) failed++; console.log((cond ? 'ok   ' : 'FAIL ') + name); };
(async () => {
  const b = await chromium.launch();
  const mk = async (email, pw, w = 1440) => {
    const ctx = await b.newContext({ viewport: { width: w, height: 900 } });
    const p = await ctx.newPage(); p.errs = [];
    p.on('pageerror', e => p.errs.push(e.message)); p.on('console', m => m.type() === 'error' && !/403|Forbidden/.test(m.text()) && p.errs.push(m.text()));
    const r = await (await fetch(B + 'api/auth/login', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ email, password: pw }) })).json();
    await p.goto(B); await p.evaluate(t => localStorage.setItem('codex.token', t), r.token); await p.goto(B); await p.waitForSelector('.hero');
    return p;
  };
  const a = await mk('ada@example.com', 'supersecret1');
  const g = await mk('grace@example.com', 'supersecret2');
  const api = (p, path, opt = {}) => p.evaluate(async ([path, opt]) => { const r = await fetch(path, { ...opt, headers: { 'content-type': 'application/json', Authorization: 'Bearer ' + localStorage.getItem('codex.token') } }); return r.json(); }, [path, opt]);
  const shot = async (p, n) => { await p.waitForTimeout(500); await p.screenshot({ path: `${OUT}/${n}.png` }); };
  const me = await api(a, '/api/me');
  const rb = (await api(a, '/api/search?q=runbook')).find(h => h.title.startsWith('Runbook')).page_id;

  // --- request access
  await api(a, `/api/pages/${rb}/restrictions`, { method: 'PUT', body: JSON.stringify([{ user_id: me.id, name: '', can_edit: true }]) });
  await g.goto(B + '#/page/' + rb); await g.waitForSelector('.request-access');
  await shot(g, 'd01-request-access');
  await g.fill('.request-access textarea', 'Need it for on-call'); await g.click('button:has-text("Request access")');
  await g.waitForSelector('text=Request sent'); ok('request sent', true);
  const notes = await api(a, '/api/notifications');
  const n = notes.find(x => x.kind === 'access'); ok('owner notified', !!n);
  await a.goto(B + n.link); await a.waitForSelector('.request-row');
  await shot(a, 'd02-share-requests');
  await a.click('.request-row button:has-text("Can view")'); await a.waitForTimeout(500);
  await g.goto(B + '#/'); await g.goto(B + '#/page/' + rb); await g.waitForSelector('.page-head');
  ok('granted: Grace can read the page', !!(await g.$('.page-head h1, .page-head .title-input')));
  // undo the restriction for the rest of the tour
  await api(a, `/api/pages/${rb}/restrictions`, { method: 'PUT', body: JSON.stringify([]) });

  // --- inline comment highlighted in the page
  const hb = (await api(a, '/api/search?q=handbook'))[0].page_id;
  const full = await api(a, `/api/pages/${hb}`);
  const blk = (full.published || full.blocks).find(x => x.kind === 'p' && x.text.includes('small changes'));
  await api(g, `/api/pages/${hb}/comments`, { method: 'POST', body: JSON.stringify({ body: 'Is this still true?', parent_id: null, block_id: blk.id, quote: 'small changes often' }) });
  await a.goto(B + '#/page/' + hb); await a.waitForSelector('.page-head'); await a.waitForTimeout(800);
  ok('commented text is highlighted', !!(await a.$('mark.comment-hl')));
  await a.click('mark.comment-hl'); await a.waitForSelector('.thread.focused');
  ok('clicking it opens that thread', true);
  await shot(a, 'd03-inline-comment');
  // resolve -> undo
  await a.click('.thread.focused button:has-text("Resolve")'); await a.waitForSelector('.toast-action');
  await shot(a, 'd04-resolve-undo');
  ok('resolving removes the highlight', !(await a.$('mark.comment-hl')));
  await a.click('.toast-action'); await a.waitForTimeout(900);
  ok('undo brings the highlight back', !!(await a.$('mark.comment-hl')));
  const c = (await api(a, `/api/pages/${hb}/comments`)).find(x => x.quote === 'small changes often');
  ok('undo reopens the thread', c && !c.resolved);
  // emoji picker
  await a.click('.thread.focused .reaction.add'); await a.waitForSelector('.emoji-more');
  ok('full emoji picker', (await a.$$('.emoji-more button')).length === 24);
  await a.click('.emoji-more button >> nth=1'); await a.waitForTimeout(500);
  // --- presence + follow on the live doc
  const live = (await api(a, '/api/search?q=hackathon')).find(x => x.kind === 'live').page_id;
  await a.goto(B + '#/page/' + live); await g.goto(B + '#/page/' + live);
  await a.waitForSelector('.doc.editing'); await g.waitForSelector('.doc.editing'); await a.waitForTimeout(1000);
  await a.waitForSelector('.presence-btn'); ok('Grace shows in presence', true);
  await a.click('.presence-btn'); await a.waitForSelector('.follow-chip');
  ok('following Grace', (await a.$eval('.follow-chip', e => e.textContent)).includes('Grace'));
  await a.$eval('.content', e => e.scrollTop = 0);
  // Grace goes to the last block
  await g.click('.doc-tail'); await g.keyboard.type('Grace was here at the bottom'); await a.waitForTimeout(1200);
  const top = await a.$eval('.content', e => e.scrollTop);
  ok('follow scrolled Ada to Grace (' + top + ')', top > 0);
  await shot(a, 'd05-follow');
  // --- watch + settings
  await a.goto(B + '#/page/' + hb); await a.waitForSelector('.page-head');
  await a.click('.page-topbar button[aria-label="More actions"]'); await a.click('.menu button:has-text("Watch page"), .menu button:has-text("Stop watching")');
  await a.waitForTimeout(400);
  await a.goto(B + '#/settings'); await a.waitForSelector('#notifications');
  await a.check('#notifications input[type=checkbox]'); await a.waitForTimeout(500);
  const prefs = await api(a, '/api/me/notifications'); ok('email preference saved', prefs.email_mentions === true);
  await a.$eval('#notifications', e => e.scrollIntoView()); await shot(a, 'd06-settings');
  const errs = [...a.errs, ...g.errs]; console.log('errors:', errs.join(' | ') || 'none');
  await b.close();
  if (failed || errs.some(e => /panicked|pageerror/.test(e))) { console.error(`FAILED: ${failed} collaboration checks`); process.exit(1); }
  console.log('collaboration: all passed');
})().catch(e => { console.error('FAILED', e); process.exit(1); });
