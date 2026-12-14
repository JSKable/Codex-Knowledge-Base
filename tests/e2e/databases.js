const { chromium } = require('playwright');
// Databases: saved views with filters, column resize, keyboard, ranges, paste, bulk
// edits, board collapse/WIP, calendar, timeline drag, CSV export and import.
//   node tests/e2e/databases.js <out-dir>   (needs ada@example.com)
const path = require('path'), fs = require('fs');
const OUT = (process.argv[2] || '.') + '/shots', B = 'http://localhost:8099/';
fs.mkdirSync(OUT, { recursive: true });
const CSV = path.join(OUT, '..', 'import.csv');
fs.writeFileSync(CSV, 'Task,Priority\nImported one,High\nImported two,Low\n');
let failed = 0;
const ok = (name, cond) => { if (!cond) failed++; console.log((cond ? 'ok   ' : 'FAIL ') + name); };
(async () => {
  const b = await chromium.launch();
  const ctx = await b.newContext({ viewport: { width: 1440, height: 900 }, acceptDownloads: true });
  const p = await ctx.newPage(); const errs = [];
  p.on('pageerror', e => errs.push(e.message)); p.on('console', m => m.type() === 'error' && errs.push(m.text()));
  const r = await (await fetch(B + 'api/auth/login', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ email: 'ada@example.com', password: 'supersecret1' }) })).json();
  await p.goto(B); await p.evaluate(t => localStorage.setItem('codex.token', t), r.token); await p.goto(B); await p.waitForSelector('.hero');
  const api = (path) => p.evaluate(async (path) => (await fetch(path, { headers: { Authorization: 'Bearer ' + localStorage.getItem('codex.token') } })).json(), path);
  const shot = async (n) => { await p.waitForTimeout(500); await p.screenshot({ path: `${OUT}/${n}.png` }); };
  const dbid = (await api('/api/databases'))[0].id;
  const rowsN = () => p.$$eval('.db-table tbody tr', e => e.length);
  await p.goto(B + '#/page/' + dbid); await p.waitForSelector('.db-wrap');
  await p.click('.seg button:has-text("Table")'); await p.waitForSelector('.db-table');
  const n0 = await rowsN();
  // saved view with a filter
  p.once('dialog', d => d.accept('In progress'));
  await p.click('.view-tab.add'); await p.waitForTimeout(300);
  await p.click('.add-filter'); await p.waitForSelector('.filter-editor');
  const statusId = await p.$eval('.filter-editor select[aria-label=Property]', (s) => [...s.options].find(o => o.textContent === 'Status').value);
  await p.selectOption('.filter-editor select[aria-label=Property]', statusId);
  await p.selectOption('.filter-editor select[aria-label=Value]', 'In progress');
  await p.click('.filter-editor button:has-text("Done")'); await p.waitForTimeout(300);
  ok(`filter narrows rows (${n0} -> ${await rowsN()})`, (await rowsN()) < n0 && (await rowsN()) > 0);
  await shot('e01-filtered-view');
  await p.waitForTimeout(900); await p.reload(); await p.waitForSelector('.view-tab');
  ok('saved view survives reload', (await p.$$eval('.view-tab', t => t.map(x => x.textContent))).some(t => t.includes('In progress')));
  await p.click('.view-tab:has-text("All")'); await p.waitForSelector('.db-table');
  // column resize
  const th = p.locator('.db-th >> nth=2'); const w0 = (await th.boundingBox()).width;
  const h = await p.locator('.db-th >> nth=2 >> .col-resize').boundingBox();
  await p.mouse.move(h.x + 3, h.y + 10); await p.mouse.down(); await p.mouse.move(h.x + 103, h.y + 10, { steps: 6 }); await p.mouse.up();
  await p.waitForTimeout(300);
  ok(`column resized (${Math.round(w0)} -> ${Math.round((await th.boundingBox()).width)})`, (await th.boundingBox()).width > w0 + 60);
  // keyboard: arrow down moves to the next row
  await p.click('td[data-r="0"][data-c="0"] input'); await p.keyboard.press('ArrowDown');
  ok('arrow down moves to next row', await p.evaluate(() => document.activeElement.closest('td')?.dataset.r === '1'));
  // range copy
  await p.click('td[data-r="0"][data-c="1"]'); await p.click('td[data-r="1"][data-c="2"]', { modifiers: ['Shift'] });
  ok('shift+click picks a range', (await p.$$('.db-td.in-range')).length === 4);
  await p.keyboard.press('Escape');
  // paste TSV fills cells: two titles
  await p.click('td[data-r="0"][data-c="0"] input');
  await p.evaluate(() => { const dt = new DataTransfer(); dt.setData('text/plain', 'Pasted A\nPasted B'); document.activeElement.dispatchEvent(new ClipboardEvent('paste', { clipboardData: dt, bubbles: true, cancelable: true })); });
  await p.waitForTimeout(800);
  const titles = (await api(`/api/db/${dbid}`)).rows.map(r => Object.values(r.values)).flat();
  ok('pasting two lines fills two cells', titles.includes('Pasted A') && titles.includes('Pasted B'));
  // bulk: tick two, set Priority, delete one
  await p.click('tbody tr >> nth=0 >> .db-check input'); await p.click('tbody tr >> nth=1 >> .db-check input');
  await p.waitForSelector('.selection-bar'); await shot('e02-selection');
  const prioId = await p.$eval('.selection-bar select[aria-label="Property to set"]', s => [...s.options].find(o => o.textContent === 'Priority').value);
  await p.selectOption('.selection-bar select[aria-label="Property to set"]', prioId);
  await p.selectOption('.selection-bar select[aria-label=Value]', 'Low'); await p.waitForTimeout(800);
  const d1 = await api(`/api/db/${dbid}`);
  ok('bulk set Priority on 2 rows', d1.rows.filter(r => r.values[prioId] === 'Low').length >= 2);
  // board: collapse a column, WIP limit
  await p.click('.seg button:has-text("Board")'); await p.waitForSelector('.kanban-col');
  p.once('dialog', d => d.accept('1'));
  await p.click('.kanban-col >> nth=1 >> .wip'); await p.waitForTimeout(400);
  await p.click('.kanban-col >> nth=2 >> button[aria-label="Collapse column"]'); await p.waitForTimeout(300);
  ok('column collapsed', (await p.$$('.kanban-col.collapsed')).length === 1);
  await shot('e03-board');
  // calendar
  await p.click('.seg button:has-text("Calendar")'); await p.waitForSelector('.calendar');
  ok('rows on the calendar', (await p.$$('.cal-item')).length > 0);
  await shot('e04-calendar');
  // timeline: drag a bar 2 days right
  await p.click('.seg button:has-text("Timeline")'); await p.waitForSelector('.tl-bar');
  const dueId = await p.$eval('select[aria-label="Date property"]', s => s.value);
  const before = (await api(`/api/db/${dbid}`)).rows.map(r => r.values[dueId]).filter(Boolean).sort();
  const bar = await p.locator('.tl-bar >> nth=0').boundingBox();
  await p.mouse.move(bar.x + 10, bar.y + 10); await p.mouse.down(); await p.mouse.move(bar.x + 70, bar.y + 10, { steps: 5 }); await p.mouse.up();
  await p.waitForTimeout(800);
  const after = (await api(`/api/db/${dbid}`)).rows.map(r => r.values[dueId]).filter(Boolean).sort();
  ok('dragging a bar moves its date', JSON.stringify(before) !== JSON.stringify(after));
  await shot('e05-timeline');
  // CSV export / import
  await p.click('.seg button:has-text("Table")'); await p.waitForSelector('.db-table');
  await p.click('button[aria-label="More database actions"]');
  const [dl] = await Promise.all([p.waitForEvent('download'), p.click('.db-more button:has-text("Export CSV")')]);
  ok('CSV export: ' + dl.suggestedFilename(), dl.suggestedFilename().endsWith('.csv'));
  const n1 = (await api(`/api/db/${dbid}`)).rows.length;
  await p.click('button[aria-label="More database actions"]');
  const [fc] = await Promise.all([p.waitForEvent('filechooser'), p.click('.db-more button:has-text("Import CSV")')]);
  await fc.setFiles(CSV); await p.waitForTimeout(1200);
  ok('CSV import adds rows', (await api(`/api/db/${dbid}`)).rows.length === n1 + 2);
  console.log('errors:', errs.join(' | ') || 'none');
  await b.close();
  if (failed || errs.some(e => /panicked|pageerror/.test(e))) { console.error(`FAILED: ${failed} database checks`); process.exit(1); }
  console.log('databases: all passed');
})().catch(e => { console.error('FAILED', e); process.exit(1); });
