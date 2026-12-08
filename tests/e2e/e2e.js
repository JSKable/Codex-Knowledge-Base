const { chromium } = require('playwright');
const SP = process.argv[2];
(async () => {
  const browser = await chromium.launch();
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  const errors = [];
  page.on('console', m => { if (m.type() === 'error' || m.type() === 'warning') errors.push(`[${m.type()}] ${m.text()}`); });
  page.on('pageerror', e => errors.push('[pageerror] ' + e.message));
  const shot = async (n) => { await page.waitForTimeout(700); await page.screenshot({ path: `${SP}/shots/${n}.png` }); };
  await page.goto('http://localhost:8099/');
  await page.waitForSelector('.login-card', { timeout: 15000 });
  await shot('01-login');
  await page.fill('input[autocomplete=name]', 'Ada Lovelace');
  await page.fill('input[type=email]', 'ada@example.com');
  await page.fill('input[type=password]', 'supersecret1');
  await page.click('button[type=submit]');
  await page.waitForSelector('.hero', { timeout: 15000 });
  await shot('02-home');
  // open a space
  await page.click('.space-link >> nth=0');
  await shot('03-space');
  // search for handbook
  await page.goto('http://localhost:8099/#/search?q=handbook');
  await page.waitForSelector('.result', { timeout: 10000 });
  await shot('04-search');
  await page.click('.result >> nth=0');
  await page.waitForSelector('.page-head', { timeout: 10000 });
  await shot('05-page-read');
  // edit
  const edit = await page.$('button:has-text("Edit")');
  if (edit) { await edit.click(); await page.waitForSelector('.doc.editing'); }
  await shot('06-page-edit');
  // type into the last block
  await page.click('.doc-tail');
  await page.keyboard.type('Hello from the e2e test ');
  await page.keyboard.type('/head');
  await shot('07-slash');
  await page.keyboard.press('Escape');
  // comments panel
  await page.click('button[title=Comments]');
  await shot('08-comments');
  await page.click('button[title="Version history"]');
  await page.waitForTimeout(800);
  await shot('09-history');
  await page.goto('http://localhost:8099/#/ai?q=How%20do%20we%20deploy%20to%20production%3F');
  await page.waitForSelector('.ai-answer', { timeout: 15000 });
  await shot('10-ai');
  await page.goto('http://localhost:8099/#/admin/audit');
  await page.waitForSelector('.data-table');
  await page.click('button:has-text("Verify integrity")');
  await shot('11-audit');
  await page.goto('http://localhost:8099/#/analytics');
  await page.waitForSelector('.kpis', { timeout: 10000 });
  await shot('12-analytics');
  await page.goto('http://localhost:8099/#/automations');
  await page.waitForSelector('.rule-card', { timeout: 10000 });
  await shot('13-automations');
  await page.goto('http://localhost:8099/#/portal');
  await shot('14-portal');
  console.log(errors.slice(0, 40).join('\n'));
  await browser.close();
})().catch(e => { console.error('FAILED', e); process.exit(1); });
