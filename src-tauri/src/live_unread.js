// Live unread number (EVO-BUG-20296, spec docs/specs/messenger/MESSENGER_UNREAD_LIVE_TOPIC.md in EIQ). Runs once per page load inside the messenger page.
// The server pushes {"type":"unread","total":N,...} on the person's own Mercure topic; the number then updates in seconds. Anything wrong (flag off, no
// sign-in, hub unreachable, stream cut) leaves the normal poll in charge: window.__evolve_live_ok is true ONLY while a stream is open.
(function() {
    if (!window.__TAURI_INTERNALS__ || location.hostname !== '__HOST__') return;
    if (/^\/(login|login_check|2fa|forgot|reset|register|logout)([\/?#]|$)/.test(location.pathname)) return;
    if (window.__evolve_live_started) return;
    window.__evolve_live_started = true;
    window.__evolve_live_ok = false;
    var DEAD = 0;

    var STALL_MS = window.__evolve_stall_ms || 90000; // (a test sets window.__evolve_stall_ms) no bytes at all (the hub sends a heartbeat comment every ~40 s) for this long: the connection is dead, drop it and reconnect

    // EVO-BUG-20541: one plain badge fetch, so a push that was missed while no stream was open (the hub closes a stream about every 9 minutes) is picked up at once, not at the next poll.
    async function catchUp() {
        try {
            var r = await fetch('/messenger/api/badge', {credentials: 'include', headers: {'Accept': 'application/json', 'X-Requested-With': 'XMLHttpRequest'}});
            if (!r.ok) return;
            var d = await r.json();
            var n = parseInt(d && d.total, 10);
            if (isFinite(n) && n >= 0) window.__TAURI_INTERNALS__.invoke('report_unread', {count: n});
        } catch (x) {}
    }

    function sleep(ms) { return new Promise(function(r) { setTimeout(r, ms); }); }

    // Parse one SSE chunk stream into events; calls onData(text) for each complete event.
    function makeParser(onData) {
        var buf = '', data = [];
        return function(chunk) {
            buf += chunk;
            var lines = buf.split(/\r\n|\n|\r/);
            buf = lines.pop();
            for (var i = 0; i < lines.length; i++) {
                var l = lines[i];
                if (l === '') { if (data.length) { onData(data.join('\n')); data = []; } }
                else if (l.indexOf('data:') === 0) { data.push(l.slice(5).replace(/^ /, '')); }
            }
        };
    }

    function handle(text) {
        var e;
        try { e = JSON.parse(text); } catch (x) { return; }
        if (!e || e.type !== 'unread') return;
        var t = e.total;
        if (typeof t !== 'number' || !isFinite(t) || t < 0 || Math.floor(t) !== t) return; // no usable total: ignore, the poll covers it
        // EVO-BUG-20541, docs/specs/desktop/MESSENGER_PER_MESSAGE_NOTIFY_SPEC.md: an event that names its message (message_id, sent by the server since 20 Nov) is announced ONE BY ONE, not by a rise of the total.
        // The total is then reported silent (the shell must not also announce the rise) and the pop-up is its own command with fixed words only: no sender, channel or text.
        if (typeof e.message_id === 'string' && /^[0-9a-f-]{36}$/i.test(e.message_id)) {
            window.__TAURI_INTERNALS__.invoke('report_unread', {count: t, silent: true});
            if (seenBefore(e.message_id) || viewing(e.channel_id)) return;
            var kind = e.kind === 'dm' || e.kind === 'thread' ? e.kind : 'channel';
            window.__TAURI_INTERNALS__.invoke('notify_message', {kind: kind, mention: e.mention === true});
            return;
        }
        window.__TAURI_INTERNALS__.invoke('report_unread', {count: t});
    }

    var SEEN = [], SEEN_MAX = 200;
    // true if this message was announced before (a reconnect can replay an event); remembers the id otherwise. A bounded list, oldest forgotten first.
    function seenBefore(id) {
        id = String(id).toLowerCase();
        if (SEEN.indexOf(id) > -1) return true;
        SEEN.push(id);
        if (SEEN.length > SEEN_MAX) SEEN.shift();
        return false;
    }

    // The window is in front AND this page is that channel (/chat/channel/{id}): the person is reading it, so no pop-up.
    function viewing(channelId) {
        if (typeof channelId !== 'string' || !/^[0-9a-f-]{36}$/i.test(channelId)) return false;
        var focused = typeof document !== 'undefined' && typeof document.hasFocus === 'function' && document.hasFocus() && !document.hidden;
        return focused && String(location.pathname).toLowerCase().indexOf('/chat/channel/' + channelId.toLowerCase()) === 0;
    }

    async function getKey() {
        var r = await fetch('/api/v1/desktop/live-auth', {credentials: 'include', headers: {'Accept': 'application/json', 'X-Requested-With': 'XMLHttpRequest'}});
        if (r.status === 404) return {off: true};          // server flag off: ask again much later
        if (r.status === 401 || r.status === 403) return {stop: true}; // signed out: the next page load tries again
        if (!r.ok) return {retry: true};
        var a = await r.json();
        if (!a || typeof a.url !== 'string' || typeof a.token !== 'string' || !/^chat\/user\/\d+$/.test(String(a.topic))) return {retry: true};
        if (a.url.indexOf('https://') !== 0) return {retry: true};
        return {auth: a};
    }

    async function listen(a) {
        var ctl = new AbortController();
        var until = Date.parse(a.expires_at);
        var life = isFinite(until) ? Math.max(60000, until - Date.now() - 5 * 60000) : 4 * 3600 * 1000; // renew the key 5 min before it expires
        var timer = setTimeout(function() { ctl.abort(); }, life);
        try {
            var resp = await fetch(a.url + (a.url.indexOf('?') < 0 ? '?' : '&') + 'topic=' + encodeURIComponent(a.topic), {
                headers: {'Authorization': 'Bearer ' + a.token, 'Accept': 'text/event-stream'}, signal: ctl.signal, cache: 'no-store'
            });
            if (!resp.ok || !resp.body) return false;
            window.__evolve_live_ok = true;
            catchUp(); // the stream is open: anything pushed before this moment was not heard
            var dec = new TextDecoder(), parse = makeParser(handle), rd = resp.body.getReader();
            for (;;) {
                var stall;
                var step = await Promise.race([rd.read(), new Promise(function(res) { stall = setTimeout(function() { res(null); }, STALL_MS); })]);
                clearTimeout(stall);
                if (step === null) { ctl.abort(); return false; } // silent for STALL_MS: dead connection
                if (step.done) break;
                parse(dec.decode(step.value, {stream: true}));
            }
            return true;
        } catch (x) {
            return false;
        } finally {
            clearTimeout(timer);
            window.__evolve_live_ok = false;
            catchUp(); // the stream just ended or was dropped: ask now, the reconnect waits a few seconds
        }
    }

    (async function run() {
        var wait = 5000;
        for (;;) {
            if (DEAD) return;
            var k;
            try { k = await getKey(); } catch (x) { k = {retry: true}; }
            if (k.stop) return;
            if (k.off) { await sleep(30 * 60000); continue; }
            if (k.auth) {
                var t0 = Date.now();
                await listen(k.auth);
                wait = Date.now() - t0 > 60000 ? 5000 : Math.min(wait * 2, 60000); // a stream that lived a minute resets the back-off
            } else {
                wait = Math.min(wait * 2, 60000);
            }
            await sleep(wait);
        }
    })();
})();
