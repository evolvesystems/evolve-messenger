// Per-message notification rule of live_unread.js. Usage: node per_message_harness.mjs live_unread.js   (no jsdom needed)
import fs from 'node:fs'; import assert from 'node:assert/strict';
const src = fs.readFileSync(process.argv[2], 'utf8').replace(/__HOST__/g, 'evolvepreneuriq.app');
let passed = 0; const ok = (n) => { passed++; console.log('ok', n); };
const M1 = '0192f8a0-0000-7000-8000-0000000000b1', M2 = '0192f8a0-0000-7000-8000-0000000000b2', CH = '0192f8a0-0000-7000-8000-0000000000aa', CH2 = '0192f8a0-0000-7000-8000-0000000000ab';
const enc = new TextEncoder();
function run({ events, path = '/chat/desktop', focused = false, hidden = false, badge = null }) {
  const calls = []; const g = globalThis;
  g.window = g; g.location = { hostname: 'evolvepreneuriq.app', pathname: path };
  g.document = { hasFocus: () => focused, hidden };
  delete g.__evolve_live_started; delete g.__evolve_live_ok;
  g.__TAURI_INTERNALS__ = { invoke: (c, a) => { calls.push([c, a]); return Promise.resolve(); } };
  const key = { ok: true, status: 200, json: async () => ({ url: 'https://hub.example/m', topic: 'chat/user/42', token: 'T', expires_at: new Date(Date.now() + 8 * 3600e3).toISOString() }) };
  const body = () => new ReadableStream({ async start(c) { for (const e of events) c.enqueue(enc.encode('data: ' + JSON.stringify(e) + '\n\n')); await new Promise((r) => setTimeout(r, 400)); c.close(); } });
  g.fetch = async (url) => String(url).includes('live-auth') ? key : String(url).includes('/messenger/api/badge') ? { ok: true, status: 200, json: async () => badge ?? { total: 0 } } : { ok: true, status: 200, body: body() };
  (0, eval)(src);
  return { calls, done: new Promise((r) => setTimeout(r, 200)) };
}
const ev = (id, extra = {}) => ({ type: 'unread', channel_id: CH, unread: 1, total: 3, message_id: id, kind: 'channel', mention: false, ...extra });
const notes = (calls) => calls.filter((c) => c[0] === 'notify_message').map((c) => c[1]);
const reports = (calls) => calls.filter((c) => c[0] === 'report_unread' && c[1].silent === true);

// 1 each new message is one pop-up, fixed words only, and the total is reported silent
{ const r = run({ events: [ev(M1), ev(M2, { total: 3 })] }); await r.done;
  assert.deepEqual(notes(r.calls), [{ kind: 'channel', mention: false }, { kind: 'channel', mention: false }], 'two messages, two pop-ups even though the total did not rise');
  assert.equal(reports(r.calls).length, 2); ok('one pop-up per new message, total reported silent'); }
// 2 a replayed event (same id) is ignored
{ const r = run({ events: [ev(M1), ev(M1)] }); await r.done; assert.equal(notes(r.calls).length, 1); ok('a replayed message id is announced once'); }
// 3 focused on that very channel: no pop-up (the number still updates)
{ const r = run({ events: [ev(M1)], path: '/chat/channel/' + CH, focused: true }); await r.done;
  assert.equal(notes(r.calls).length, 0); assert.equal(reports(r.calls).length, 1); ok('reading that channel in front: no pop-up, number still updates'); }
// 4 viewing the channel but the window is NOT in front: pop-up
{ const r = run({ events: [ev(M1)], path: '/chat/channel/' + CH, focused: false }); await r.done; assert.equal(notes(r.calls).length, 1); ok('channel open but window behind: pop-up'); }
// 5 focused but another channel: pop-up
{ const r = run({ events: [ev(M1, { channel_id: CH2 })], path: '/chat/channel/' + CH, focused: true }); await r.done; assert.equal(notes(r.calls).length, 1); ok('another channel in front: pop-up'); }
// 6 minimised/hidden window counts as not viewing
{ const r = run({ events: [ev(M1)], path: '/chat/channel/' + CH, focused: true, hidden: true }); await r.done; assert.equal(notes(r.calls).length, 1); ok('hidden window: pop-up'); }
// 7 kind and mention pass through, anything else becomes the plain channel words; nothing else is sent
{ const r = run({ events: [ev(M1, { kind: 'dm' }), ev(M2, { kind: 'thread', mention: true }), ev('0192f8a0-0000-7000-8000-0000000000b3', { kind: '<script>', mention: 'yes', text: 'secret', sender: 'Jane' })] }); await r.done;
  assert.deepEqual(notes(r.calls), [{ kind: 'dm', mention: false }, { kind: 'thread', mention: true }, { kind: 'channel', mention: false }]);
  for (const n of notes(r.calls)) assert.deepEqual(Object.keys(n).sort(), ['kind', 'mention']); ok('fixed words only: kind and mention, nothing from the event text'); }
// 8 a bad message id (not a uuid) is not a per-message event: old rule, no pop-up command
{ const r = run({ events: [ev('not-a-uuid')] }); await r.done; assert.equal(notes(r.calls).length, 0); assert.ok(r.calls.some((c) => c[0] === 'report_unread' && c[1].silent === undefined)); ok('bad id falls back to the plain total report'); }
// 9 an event with no message_id is the old rise-only path (not silent, no pop-up command)
{ const r = run({ events: [{ type: 'unread', channel_id: CH, unread: 1, total: 5 }] }); await r.done; assert.equal(notes(r.calls).length, 0); assert.ok(r.calls.some((c) => c[0] === 'report_unread' && c[1].count === 5 && c[1].silent === undefined)); ok('no message_id: old rule unchanged'); }
// 10 the remembered ids are bounded (200): the oldest is forgotten
{ const many = Array.from({ length: 205 }, (_, i) => ev('0192f8a0-0000-7000-8000-' + String(i).padStart(12, '0'))); const r = run({ events: [...many, ev('0192f8a0-0000-7000-8000-000000000000')] }); await new Promise((x) => setTimeout(x, 350));
  assert.equal(notes(r.calls).length, 206, '205 new + the first one again after it was forgotten'); ok('seen-list is bounded'); }
console.log(passed, 'passed'); process.exit(0);
