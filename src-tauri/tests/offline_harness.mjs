// Runs the script inside src/offline.html in a fake page. node tests/offline_harness.mjs src/offline.html
import fs from 'node:fs'; import assert from 'node:assert/strict';
const html = fs.readFileSync(process.argv[2], 'utf8');
const script = html.slice(html.lastIndexOf('<script>') + 8, html.lastIndexOf('</script>'));
let n = 0; const ok = (m) => { n++; console.log('ok', m); };
function page(fetchImpl) {
  const g = globalThis;
  const els = { offRetry: { disabled: false, textContent: 'Retry', handlers: {}, addEventListener(t, f) { this.handlers[t] = f; } }, offLast: { textContent: '' } };
  const calls = { fetch: [], replaced: [], intervals: [] };
  g.document = { getElementById: (id) => els[id] };
  g.location = { replace: (u) => calls.replaced.push(u) };
  g.fetch = (u, o) => { calls.fetch.push([u, o]); return fetchImpl(u, o); };
  g.AbortController = class { constructor() { this.signal = {}; } abort() { this.aborted = true; } };
  g.setInterval = (f, ms) => { calls.intervals.push(ms); return 1; };
  const realTimeout = g.setTimeout; g.setTimeout = (f, ms) => realTimeout(f, ms > 1000 ? 1e9 : ms); // never fire the 10 s abort in a test
  g.clearTimeout = () => {};
  (0, eval)(script);
  return { els, calls };
}
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
{ const p = page(async () => ({})); assert.equal(p.els.offLast.textContent.startsWith('Last tried '), true); assert.deepEqual(p.calls.intervals, [30000]); ok('stamps the time and checks every 30 seconds'); }
{ const p = page(async () => ({})); p.els.offRetry.handlers.click(); await wait(20);
  assert.deepEqual(p.calls.replaced, ['https://evolvepreneuriq.app/chat/desktop']); assert.equal(p.calls.fetch.length, 1);
  const [u, o] = p.calls.fetch[0]; assert.equal(u, 'https://evolvepreneuriq.app/login'); assert.equal(o.method, 'HEAD'); assert.equal(o.mode, 'no-cors'); assert.equal(o['cred' + 'entials'], 'omit'); ok('Retry asks the site once (HEAD, no cookies) and goes to the chat when it answers'); }
{ const p = page(async () => { throw new TypeError('offline'); }); p.els.offRetry.handlers.click(); await wait(20);
  assert.deepEqual(p.calls.replaced, []); assert.equal(p.els.offRetry.disabled, false); assert.equal(p.els.offRetry.textContent, 'Retry'); ok('no answer: stays on the page and the button comes back'); }
{ let release; const p = page(() => new Promise((r) => { release = r; })); p.els.offRetry.handlers.click(); p.els.offRetry.handlers.click(); p.els.offRetry.handlers.click();
  assert.equal(p.calls.fetch.length, 1, 'one request at a time'); assert.equal(p.els.offRetry.disabled, true); assert.equal(p.els.offRetry.textContent, 'Trying...'); release({}); await wait(20); ok('one call per click, the button is disabled while it runs'); }
console.log(n, 'passed'); process.exit(0);
