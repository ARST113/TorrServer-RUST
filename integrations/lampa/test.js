/*
 * Checks that seedpipe.js puts no torrent or server text into Lampa's markup
 * as markup. Runs the plugin against a stand-in for Lampa and jQuery whose
 * templates substitute as Lampa's do (String.replace on the raw HTML), with a
 * torrent whose names are hostile.
 *
 *     node integrations/lampa/test.js
 *
 * Plain Node, no packages.
 */
'use strict';

var assert = require('assert');
var fs = require('fs');
var path = require('path');
var vm = require('vm');

var SOURCE = fs.readFileSync(path.join(__dirname, 'seedpipe.js'), 'utf8');
var HOSTILE = '<img src=x onerror=alert(1)>$&';
/** The hostile name as markup that shows it: escaped, `$&` included (else it repeats the placeholder). */
var SHOWN = '&lt;img src=x onerror=alert(1)&gt;&#36;&amp;';

// ----------------------------------------------------------- the stand-in

/** Lampa's templates the plugin uses, as Lampa ships them. */
var TEMPLATES = {
    torrent_file: '<div class="torrent-file selector">\n    <div class="torrent-file__title">{title}<span class="exe">.{exe}</span></div>\n    <div class="torrent-file__size">{size}</div>\n</div>',
    error: '<div class="error">\n    <div class="error__ico"></div>\n    <div class="error__body">\n        <div class="error__title">{title}</div>\n        <div class="error__text">{text}</div>\n    </div>\n</div>',
    selectbox_item: '<div class="selectbox-item selector">\n    <div class="selectbox-item__title">{title}</div>\n    <div class="selectbox-item__subtitle">{subtitle}</div>\n</div>',
    modal_loading: '<div class="modal-loading"></div>'
};

/** Every string that became markup, and every one shown as text. */
var markup = [];
var text = [];
/** The file list's rows, to select one. */
var rows = [];
var player = {};
var menuOpen = null;
var testButton = null;
var testField = null;
var prebufferParam = null;
/** What Lampa's loading screen was given as its text, in order. */
var loadingText = [];
// A number saved by an older plugin, which loading turns into its new key.
var store = { seedpipe_url: 'http://tv:7373', seedpipe_token: 'token', seedpipe_prebuffer: '10' };
var routes = {};

function element(html) {
    var el = {
        html: html || '',
        length: 0,
        handlers: {},
        append: function () { return el; },
        on: function (event, fn) { el.handlers[event] = fn; return el; },
        attr: function () { return el; },
        toggleClass: function () { return el; },
        find: function () { return element(); },
        first: function () { return el; },
        before: function () { return el; },
        text: function (value) {
            if (value === undefined) return '';
            text.push(value);
            return el;
        }
    };
    return el;
}

/** Lampa.Template.get: values replaced into the raw HTML, as Lampa does. */
function template(name, vars) {
    var tpl = TEMPLATES[name];
    for (var n in vars) tpl = tpl.replace(new RegExp('{' + n + '}', 'g'), vars[n]);
    markup.push(tpl);
    var el = element(tpl);
    if (name === 'torrent_file') rows.push(el);
    return el;
}

/** Lampa.Select: the title as text, each item through a template. */
function select(params) {
    text.push(params.title);
    params.items.forEach(function (item) {
        item.title = String(item.title || '');
        item.title = item.title.charAt(0).toUpperCase() + item.title.slice(1);
        template('selectbox_item', item);
    });
    select.last = params;
}

function $(selector) {
    return element(typeof selector === 'string' && selector.charAt(0) === '<' ? selector : '');
}

$.ajax = function (options) {
    if (options.headers) assert.strictEqual(options.headers['Accept-Language'], 'zh-Hans');
    var route = routes[options.type + ' ' + options.url.replace(store.seedpipe_url, '')];
    assert.ok(route, 'no route for ' + options.type + ' ' + options.url);
    if (route.status) {
        options.error({
            status: route.status,
            responseText: JSON.stringify(route.problem),
            getResponseHeader: function () { return null; }
        });
    } else {
        options.success(JSON.stringify(route.json), 'success', {});
    }
};

var strings = {};
var Lampa = {
    Lang: {
        selected: function (codes) { return codes.indexOf('zh') >= 0; },
        add: function (table) {
            var locales = ['be', 'en', 'fr', 'ru', 'uk', 'zh'];
            for (var key in table) {
                assert.deepStrictEqual(Object.keys(table[key]).sort(), locales, key);
                locales.forEach(function (locale) {
                    assert.ok(table[key][locale].trim(), key + ' ' + locale);
                });
                strings[key] = table[key].en;
            }
        },
        translate: function (key) { return strings[key] || key; }
    },
    Storage: {
        get: function (name, fallback) { return name in store ? store[name] : fallback; },
        field: function (name) { return store[name]; },
        set: function (name, value) { store[name] = value; }
    },
    SettingsApi: {
        addComponent: function () {},
        addParam: function (param) {
            if (param.param.name === 'seedpipe_test') { testButton = param.onChange; testField = param.field; }
            if (param.param.name === 'seedpipe_prebuffer') prebufferParam = param;
        }
    },
    Torrent: { start: function () {}, opened: function () {}, back: function () {} },
    Listener: { follow: function () {} },
    Component: { get: function () { return null; }, add: function () {} },
    Menu: {
        addButton: function (icon, title, onOpen) { menuOpen = onOpen; return element(); },
        render: function () { return element(); }
    },
    Timeline: {
        listener: { follow: function () {} },
        view: function (hash) { return { hash: hash, time: 0, percent: 0, duration: 0 }; },
        link: function () { return null; },
        update: function () {},
        render: function () { return element(); }
    },
    Player: {
        listener: { follow: function () {} },
        play: function (data) { player.data = data; text.push(data.title); },
        playlist: function (list) { player.playlist = list; },
        callback: function () {},
        runas: function () {}
    },
    Utils: {
        hash: function (value) { return String(value); },
        bytesToSize: function (bytes) { return bytes + ' B'; }
    },
    Template: { get: template },
    Modal: {
        open: function (params) { text.push(params.title); },
        update: function () {},
        close: function () {},
        title: function (title) { text.push(title); }
    },
    Select: { show: select },
    Noty: { show: function (message) { markup.push(message); } },
    Controller: { enabled: function () { return { name: 'content' }; }, toggle: function () {} },
    Platform: { is: function () { return false; } },
    Loading: {
        start: function (onBack, message, params) {
            if (params) text.push(params.media.title);
            loadingText.push(message);
        },
        stop: function () {},
        setText: function (message) { loadingText.push(message); },
        setProgress: function () {}
    },
    Favorite: { add: function () {} },
    Activity: { active: function () { return {}; } },
    Router: { call: function () {} },
    Background: { change: function () {} }
};

var sandbox = {
    Lampa: Lampa,
    $: $,
    setTimeout: setTimeout,
    clearTimeout: clearTimeout,
    document: { currentScript: null },
    localStorage: { getItem: function () { return null; }, setItem: function () {} },
    appready: true
};
sandbox.window = sandbox;
sandbox.location = { protocol: 'file:', host: '', pathname: '/' };
vm.runInNewContext(SOURCE, sandbox, { filename: 'seedpipe.js' });

// Lampa lists choices in key order: Auto first, then Off and the fixed ones.
assert.deepStrictEqual(Object.keys(prebufferParam.param.values), ['auto', 'off', '5s', '10s', '15s', '20s', '30s', '45s', '60s']);
assert.strictEqual(prebufferParam.param.default, 'auto');
assert.strictEqual(prebufferParam.param.values.auto, 'Auto');
assert.ok(/^How much video to load/.test(prebufferParam.field.description), prebufferParam.field.description);
assert.strictEqual(store.seedpipe_prebuffer, '10s');
delete store.seedpipe_prebuffer;
console.log('ok - buffer before play: Auto first and the default, an older saved number kept');

// ------------------------------------------------------------- the checks

var checks = 0;

/** Run `steps`, then: no tag in what became markup or was shown as text. */
function check(name, steps) {
    markup = [];
    text = [];
    steps();
    assert.ok(markup.length, name + ': nothing rendered');
    markup.forEach(function (html) {
        assert.ok(!/<(img|svg|script|iframe)\b/i.test(html), name + ': a live tag in ' + html);
    });
    text.forEach(function (shown) {
        assert.ok(String(shown).indexOf('<') < 0, name + ': a tag in text ' + shown);
    });
    checks++;
    console.log('ok - ' + name);
}

routes['GET /api/v1/torrents?sort=added&order=desc&limit=200'] = {
    json: [{ info_hash: 'aa', title: HOSTILE, size_bytes: 1 }]
};
routes['GET /api/v1/torrents/aa/files'] = {
    json: [
        {
            index: 0, path: ['Show', HOSTILE + '.mkv'], bytes: 1, stream: '/stream/aa/0?k=v',
            subtitles: [{ label: HOSTILE, url: '/subtitles/aa/0/0' }]
        },
        { index: 1, path: ['Show', 'Ocean\'s.Eleven.mkv'], bytes: 2, stream: '/stream/aa/1?k=v' }
    ]
};
routes['POST /api/v1/play'] = {
    json: { url: 'http://tv:7373/stream/aa/0?k=v', playlist: 'http://tv:7373/playlist/aa?k=v', prebuffer: null }
};
routes['POST /api/v1/torrents'] = {
    status: 502, problem: { type: 'urn:seedpipe:problem:torrent-fetch-failed', detail: HOSTILE }
};

check('torrent list (Lampa without pages)', function () {
    menuOpen();
    assert.ok(markup[0].indexOf('selectbox-item__title">' + SHOWN + '<') >= 0, markup[0]);
});

check('file list', function () {
    select.last.onSelect(select.last.items[0]);
    assert.strictEqual(rows.length, 2);
    assert.ok(rows[0].html.indexOf('torrent-file__title">' + SHOWN + '<') >= 0, rows[0].html);
    assert.ok(rows[1].html.indexOf('Ocean&#39;s Eleven') >= 0, rows[1].html);
});

check('player, and its playlist and subtitle menus', function () {
    rows[0].handlers['hover:enter']();
    assert.ok(player.data, 'nothing played');
    assert.strictEqual(player.data.title, '$&');
    assert.strictEqual(player.playlist[1].title, 'Ocean\'s Eleven');
    // Lampa's player lists both through its Select.
    select({ title: 'Playlist', items: player.playlist });
    select({
        title: 'Subtitles',
        items: player.data.subtitles.map(function (sub, p) { return { title: (p + 1) + ' / ' + sub.label }; })
    });
});

check('media details escape embedded track names', function () {
    routes['GET /api/v1/torrents/aa/files/0/info'] = {
        json: { container: 'matroska', tracks: [{ kind: 'audio', codec: 'A_AAC', language: 'rus', name: HOSTILE }] }
    };
    rows[0].handlers['hover:long']();
    select.last.onSelect(select.last.items.find(function (item) { return item.details; }));
    assert.ok(markup.some(function (html) { return html.indexOf('A_AAC · rus · ' + SHOWN) >= 0; }));
});

check('preparing a selected file does not start the player', function () {
    routes['POST /api/v1/torrents/aa/files/0/prebuffer'] = { json: { ready: true } };
    var previous = player.data;
    var ajax = $.ajax;
    var sent;
    $.ajax = function (options) {
        if (options.url.indexOf('/prebuffer') >= 0) sent = JSON.parse(options.data);
        ajax(options);
    };
    var timer = sandbox.setTimeout;
    sandbox.setTimeout = function () {};
    rows[0].handlers['hover:long']();
    select.last.onSelect(select.last.items.find(function (item) { return item.prepare; }));
    assert.strictEqual(player.data, previous);
    assert.deepStrictEqual(sent, { start_bytes: 0, seconds: 'auto' });
    sandbox.setTimeout = timer;
    $.ajax = ajax;
});

(function () {
    var ajax = $.ajax;
    var sent = {};
    $.ajax = function (options) {
        if (options.data) sent[options.url.replace(store.seedpipe_url, '')] = JSON.parse(options.data);
        ajax(options);
    };
    var play = function (choice) {
        if (choice === undefined) delete store.seedpipe_prebuffer;
        else store.seedpipe_prebuffer = choice;
        rows[0].handlers['hover:enter']();
        return sent['/api/v1/play'].prebuffer_seconds;
    };
    assert.strictEqual(play(undefined), 'auto');
    assert.strictEqual(play('20s'), 20);
    assert.strictEqual(play('off'), 0);
    // Prepare with Off still warms a buffer: Auto's, as the other apps do.
    var timer = sandbox.setTimeout;
    sandbox.setTimeout = function () {};
    rows[0].handlers['hover:long']();
    select.last.onSelect(select.last.items.find(function (item) { return item.prepare; }));
    assert.strictEqual(sent['/api/v1/torrents/aa/files/0/prebuffer'].seconds, 'auto');
    sandbox.setTimeout = timer;
    delete store.seedpipe_prebuffer;
    $.ajax = ajax;
    checks++;
    console.log('ok - play sends Auto by default, a fixed choice as seconds, Off as 0');
}());

(function () {
    /** Lampa's Torserver.owns() for the "Other torrent server" setting (lampa-source #439). */
    var owns = function (link) {
        var clean = function (u) { return String(u).trim().replace(/^https?:\/\//i, ''); };
        var other = clean(store.torrent_server_other || '').replace(/\/+$/, '').toLowerCase();
        return Boolean(other) && clean(link).toLowerCase().indexOf(other + '/') === 0;
    };
    /** Plays the first file with Lampa's setting at `other` and what the plugin wrote last at `ours`. */
    var play = function (other, ours) {
        if (other === undefined) delete store.torrent_server_other;
        else store.torrent_server_other = other;
        if (ours === undefined) delete store.seedpipe_server_other;
        else store.seedpipe_server_other = ours;
        player.data = null;
        rows[0].handlers['hover:enter']();
        assert.ok(player.data, 'nothing played');
        return store.torrent_server_other;
    };

    // Empty: filled with the stream's origin, which Lampa then counts as a torrent.
    assert.strictEqual(play(undefined, undefined), 'http://tv:7373');
    assert.strictEqual(store.seedpipe_server_other, 'http://tv:7373');
    assert.ok(owns(player.data.url), player.data.url);
    player.playlist.forEach(function (entry) { assert.ok(owns(entry.url), entry.url); });
    assert.ok(player.data.subtitles.every(function (sub) { return owns(sub.url); }));
    // Cleared by the user: filled again.
    assert.strictEqual(play('', 'http://tv:7373'), 'http://tv:7373');
    // The address the plugin wrote before (the server moved to another port): updated.
    assert.strictEqual(play('http://tv:7374', 'http://tv:7374'), 'http://tv:7373');
    assert.strictEqual(store.seedpipe_server_other, 'http://tv:7373');
    // An address the user typed: kept, whether another server or this one written differently.
    assert.strictEqual(play('http://nas:8091', 'http://tv:7374'), 'http://nas:8091');
    assert.strictEqual(store.seedpipe_server_other, 'http://tv:7374');
    assert.strictEqual(play('http://nas:8091', undefined), 'http://nas:8091');
    assert.strictEqual(play('TV:7373/', undefined), 'TV:7373/');
    assert.strictEqual(store.seedpipe_server_other, undefined);
    assert.ok(owns(player.data.url));

    // A server that names no host: its stream URL is root-relative, so the setting is its address, path included.
    var route = routes['POST /api/v1/play'];
    var url = store.seedpipe_url;
    store.seedpipe_url = 'http://proxy.lan/seedpipe';
    routes['POST /api/v1/play'] = { json: { url: '/stream/aa/0?k=v', playlist: '/playlist/aa?k=v', prebuffer: null } };
    assert.strictEqual(play('http://tv:7373', 'http://tv:7373'), 'http://proxy.lan/seedpipe');
    assert.strictEqual(player.data.url, 'http://proxy.lan/seedpipe/stream/aa/0?k=v');
    assert.ok(owns(player.data.url));
    routes['POST /api/v1/play'] = route;
    store.seedpipe_url = url;
    delete store.torrent_server_other;
    delete store.seedpipe_server_other;
    checks++;
    console.log('ok - playback fills Lampa\'s "Other torrent server" with its own address, never one the user typed');
}());

(function () {
    var playRoute = routes['POST /api/v1/play'];
    var session = '/api/v1/torrents/aa/files/0/prebuffer/s1';
    routes['POST /api/v1/play'] = {
        json: {
            url: 'http://tv:7373/stream/aa/0?k=v', playlist: 'http://tv:7373/playlist/aa?k=v',
            prebuffer: { session_id: 's1', ready: false, auto: true, seconds: null, percent: 0 }
        }
    };
    routes['GET /api/v1/torrents/aa'] = { json: { peers: 1 } };
    routes['GET ' + session] = { json: { ready: false, auto: true, seconds: 12.4, percent: 50, ready_bytes: 1 } };
    var timer = sandbox.setTimeout;
    var next = null;
    sandbox.setTimeout = function (fn, ms) { if (ms === 1000) next = fn; };
    player.data = null;
    loadingText = [];
    rows[0].handlers['hover:enter']();
    assert.strictEqual(loadingText[loadingText.length - 1], 'Auto: measuring');
    next();
    assert.strictEqual(loadingText[loadingText.length - 1], 'Auto: 12 s');
    var shown = loadingText.length;
    next();
    assert.strictEqual(loadingText.length, shown, 'the same choice set again');
    routes['GET ' + session].json.ready = true;
    next();
    assert.ok(player.data, 'nothing played once ready');
    sandbox.setTimeout = timer;
    routes['POST /api/v1/play'] = playRoute;
    checks++;
    console.log('ok - buffering with Auto shows its choice, or that it is measuring');
}());

check('continue a manually selected release after confirming its cut', function () {
    var files = routes['GET /api/v1/torrents/aa/files'];
    var add = routes['POST /api/v1/torrents'];
    routes['POST /api/v1/torrents'] = { json: { info_hash: 'aa' } };
    routes['GET /api/v1/torrents/aa/files'] = { json: [{ index: 0, path: ['Film.mkv'], bytes: 120000 }] };
    routes['GET /api/v1/torrents/aa/files/0/info'] = { json: { duration_ms: 6000000 } };
    store.seedpipe_movie_positions = [{ key: 'http://tv:7373|tmdb|42', hash: 'bb', time: 47 * 60 + 12, duration: 6000 }];
    var calls = [];
    var ajax = $.ajax;
    $.ajax = function (options) {
        if (options.url.indexOf('/api/v1/play') >= 0) calls.push(JSON.parse(options.data));
        ajax(options);
    };
    Lampa.Torrent.start({ InfoHash: 'aa' }, { id: 42, title: 'Film' });
    var row = rows[rows.length - 1];
    row.handlers['hover:long']();
    select.last.onSelect(select.last.items[0]);
    assert.match(select.last.items[0].title, /00:47:12/);
    select.last.onSelect(select.last.items[0]);
    assert.strictEqual(calls[0].start_bytes, 56640);
    assert.strictEqual(player.data.timeline.time, 2832);
    routes['GET /api/v1/torrents/aa/files/0/info'].json.duration_ms = 6300000;
    row.handlers['hover:long']();
    select.last.onSelect(select.last.items[0]);
    assert.strictEqual(calls.length, 1);
    assert.ok(markup.includes('This release has a different duration'));
    $.ajax = ajax;
    routes['GET /api/v1/torrents/aa/files'] = files;
    routes['POST /api/v1/torrents'] = add;
});

(function () {
    var files = routes['GET /api/v1/torrents/aa/files'];
    var add = routes['POST /api/v1/torrents'];
    routes['POST /api/v1/torrents'] = { json: { info_hash: 'aa' } };
    routes['GET /api/v1/torrents/aa/files'] = { json: [{ index: 0, path: ['Film.mkv'], bytes: 1 }] };
    var ajax = $.ajax;
    var sent = {};
    $.ajax = function (options) {
        if (options.data) sent[options.url.replace(store.seedpipe_url, '')] = JSON.parse(options.data);
        ajax(options);
    };
    var watch = function () {
        sent = {};
        Lampa.Torrent.start({ InfoHash: 'aa' }, { id: 7, title: 'Film' });
        rows[rows.length - 1].handlers['hover:enter']();
        return [sent['/api/v1/torrents'].temporary, sent['/api/v1/play'].temporary];
    };
    assert.deepStrictEqual(watch(), [undefined, undefined]);
    store.seedpipe_keep = false;
    assert.deepStrictEqual(watch(), [true, true]);
    sent = {};
    Lampa.Torrent.start({ MagnetUri: 'magnet:?xt=urn:btih:aa&tr=udp://t' }, { id: 7, title: 'Film' });
    rows[rows.length - 1].handlers['hover:enter']();
    assert.strictEqual(sent['/api/v1/play'].link, 'magnet:?xt=urn:btih:aa&tr=udp://t');
    // A .torrent URL: fetched again only once the temporary torrent is gone.
    var calls = [];
    var record = $.ajax;
    $.ajax = function (options) {
        calls.push(options.type + ' ' + options.url.replace(store.seedpipe_url, ''));
        record(options);
    };
    routes['GET /api/v1/torrents/aa'] = { json: { info_hash: 'aa' } };
    Lampa.Torrent.start({ Link: 'http://indexer/dl/1' }, { id: 7, title: 'Film' });
    calls = [];
    rows[rows.length - 1].handlers['hover:enter']();
    assert.deepStrictEqual(calls, ['GET /api/v1/torrents/aa', 'POST /api/v1/play']);
    routes['GET /api/v1/torrents/aa'] = { status: 404, problem: { type: 'urn:seedpipe:problem:not-found' } };
    calls = [];
    sent = {};
    rows[rows.length - 1].handlers['hover:enter']();
    assert.deepStrictEqual(calls, ['GET /api/v1/torrents/aa', 'POST /api/v1/torrents', 'POST /api/v1/play']);
    assert.strictEqual(sent['/api/v1/torrents'].link, 'http://indexer/dl/1');
    assert.strictEqual(sent['/api/v1/torrents'].temporary, true);
    assert.strictEqual(sent['/api/v1/play'].link, 'aa');
    $.ajax = record;
    delete routes['GET /api/v1/torrents/aa'];
    delete store.seedpipe_keep;
    $.ajax = ajax;
    routes['GET /api/v1/torrents/aa/files'] = files;
    routes['POST /api/v1/torrents'] = add;
    checks++;
    console.log('ok - with Keep torrents off, the add and the play are temporary, and a removed one comes back from its link');
}());

check('error from the server', function () {
    Lampa.Torrent.start({ MagnetUri: 'magnet:?xt=urn:btih:bb' }, { title: HOSTILE });
    var shown = markup[markup.length - 1];
    assert.ok(shown.indexOf('error__text">') >= 0 && shown.indexOf(SHOWN) >= 0, shown);
});

check('notices', function () {
    routes['GET /api/v1/torrents?limit=1'] = { status: 500, problem: { detail: HOSTILE } };
    testButton();
    assert.strictEqual(markup[0], SHOWN);
    routes['GET /api/v1/torrents?limit=1'] = { json: [] };
    store.seedpipe_url = 'http://tv:7373/' + HOSTILE;
    testButton();
    assert.ok(markup[1].indexOf(SHOWN) >= 0, markup[1]);
    store.seedpipe_url = 'http://tv:7373';
});

// ------------------------------------------------- the source's call sites

/**
 * Walk `code` from `from`, past string literals, calling `visit(c, i, depth)`
 * for each other character until it returns true; the index it stopped at.
 */
function walk(code, from, visit) {
    var depth = 0;
    for (var i = from; i < code.length; i++) {
        var c = code.charAt(i);
        if (c === '\'' || c === '"') {
            for (i++; i < code.length && code.charAt(i) !== c; i++) if (code.charAt(i) === '\\') i++;
            continue;
        }
        if (c === ')' || c === '}' || c === ']') depth--;
        if (visit(c, i, depth)) return i;
        if (c === '(' || c === '{' || c === '[') depth++;
    }
    return code.length;
}

/** The argument list of each call to `call` in `source`. */
function callArguments(source, call) {
    var found = [];
    var at = source.indexOf(call);
    while (at >= 0) {
        var start = at + call.length;
        var end = walk(source, start, function (c, i, depth) { return depth < 0; });
        found.push(source.slice(start, end));
        at = source.indexOf(call, end);
    }
    return found;
}

/** `list` split at `separator` outside brackets and strings. */
function topLevel(list, separator) {
    var parts = [];
    var from = 0;
    walk(list, 0, function (c, i, depth) {
        if (c === separator && depth === 0) {
            parts.push(list.slice(from, i).trim());
            from = i + 1;
        }
        return false;
    });
    parts.push(list.slice(from).trim());
    return parts;
}

// Every Template.get value and Noty.show message is escaped or a translated
// constant: a guard for call sites the checks above do not reach.
var CONSTANT = /^t\('\w+'\)$/;
var ESCAPED = /^escapeHtml\(/;
var sites = 0;
callArguments(SOURCE, 'Lampa.Template.get(').forEach(function (args) {
    sites++;
    var vars = topLevel(args, ',')[1];
    if (!vars) return;
    topLevel(vars.replace(/^\{|\}$/g, ''), ',').forEach(function (prop) {
        var value = prop.slice(prop.indexOf(':') + 1).trim();
        assert.ok(ESCAPED.test(value), 'Template.get value not escaped: ' + prop);
    });
});
callArguments(SOURCE, 'Lampa.Noty.show(').forEach(function (args) {
    sites++;
    var message = topLevel(args, ',')[0];
    assert.ok(CONSTANT.test(message) || ESCAPED.test(message), 'Noty.show message not escaped: ' + message);
});
assert.ok(sites >= 10, 'call sites not found: ' + sites);
checks++;
console.log('ok - every Template.get value and Noty.show message (' + sites + ' calls) is escaped or constant');

// A call that gets no answer is retried, then explained by whether the server
// answers at all: not running, or running but closed to this page.
(function () {
    var ajax = $.ajax;
    var timer = sandbox.setTimeout;
    var waits;
    var attempts;
    var answers;
    sandbox.setTimeout = function (fn, ms) {
        // The probe's own time limit must not fire here; retries run at once.
        if (ms === 4000) return;
        if (ms >= 1000) waits.push(ms);
        fn();
    };
    $.ajax = function (options) {
        attempts++;
        var answer = answers.shift();
        if (answer === 'pass') return ajax(options);
        options.error({ status: 0, statusText: answer || 'error', responseText: '', getResponseHeader: function () { return null; } });
    };
    var start = function (list, probe) {
        waits = [];
        attempts = 0;
        answers = list;
        markup.length = 0;
        sandbox.fetch = probe && function (url, options) {
            assert.strictEqual(url, 'http://tv:7373/seedpipe.js');
            assert.strictEqual(options.mode, 'no-cors');
            return { then: function (ok, bad) { (probe === 'answers' ? ok : bad)(); } };
        };
        Lampa.Torrent.start({ InfoHash: 'aa' }, { id: 42, title: 'Film' });
    };
    var shown = function () { return markup.join('\n'); };

    check('no answer: retried three times, then "not running" when nothing listens', function () {
        start([], 'refuses');
        assert.strictEqual(attempts, 4);
        assert.deepStrictEqual(waits, [1000, 2000, 3000]);
        assert.ok(shown().indexOf('Seedpipe is not running') >= 0, shown());
    });
    check('no answer, but the server answers a no-cors request: "does not let this page"', function () {
        start([], 'answers');
        assert.ok(shown().indexOf('does not let this page use it') >= 0, shown());
    });
    check('no answer and no fetch to tell why: the general text', function () {
        start([], null);
        assert.ok(shown().indexOf('Seedpipe cannot be reached') >= 0, shown());
    });
    check('an https page and a plain-http server elsewhere: the general text, no probe', function () {
        sandbox.location.protocol = 'https:';
        start([], 'refuses');
        sandbox.location.protocol = 'file:';
        assert.ok(shown().indexOf('Seedpipe cannot be reached') >= 0, shown());
    });
    check('a timeout is not retried', function () {
        start(['timeout'], 'refuses');
        assert.strictEqual(attempts, 1);
        assert.ok(shown().indexOf('Seedpipe cannot be reached') >= 0, shown());
    });
    check('the service comes back during the retries: no error', function () {
        var add = routes['POST /api/v1/torrents'];
        routes['POST /api/v1/torrents'] = { json: { info_hash: 'aa' } };
        start(['error', 'pass', 'pass', 'pass', 'pass'], 'refuses');
        routes['POST /api/v1/torrents'] = add;
        assert.deepStrictEqual(waits, [1000]);
        assert.ok(shown().indexOf('class="error"') < 0, shown());
        assert.ok(shown().indexOf('torrent-file') >= 0, shown());
    });
    $.ajax = ajax;
    sandbox.setTimeout = timer;
    delete sandbox.fetch;
}());

// A local Android playback may wake the engine. Only the API gets the torrent and token.
(function () {
    var ajax = $.ajax, timer = sandbox.setTimeout, platform = Lampa.Platform.is, modal = Lampa.Modal.open;
    var base = store.seedpipe_url, add = routes['POST /api/v1/torrents'];
    var pending, back, calls, probes, failures;
    var local = 'http://127.0.0.1:7373';
    Lampa.Platform.is = function (name) { return name === 'android'; };
    Lampa.Modal.open = function (params) { back = params.onBack; modal(params); };
    sandbox.AndroidJS = { openBrowser: function (url) { calls.push(url); } };
    sandbox.setTimeout = function (fn, ms) { if (ms) pending.push(fn); else fn(); };
    routes['POST /api/v1/torrents'] = { json: { info_hash: 'aa' } };
    $.ajax = function (options) {
        if (options.type === 'HEAD') {
            probes++;
            assert.strictEqual(options.url, local + '/seedpipe.js');
            assert.strictEqual(options.cache, false);
            assert.ok(!options.headers && !options.data);
            if (probes <= failures) return options.error({ status: 0, statusText: 'error' });
            return options.success();
        }
        if (options.type === 'POST') calls.push(JSON.parse(options.data).link);
        ajax(options);
    };
    function start(down, url) {
        calls = [];
        pending = [];
        probes = 0;
        failures = down;
        store.seedpipe_url = url || local;
        Lampa.Torrent.start({ InfoHash: 'aa' }, { title: 'Film' });
    }
    check('cold start: wake once, wait for the service, then add once and list files', function () {
        start(2);
        assert.deepStrictEqual(calls, ['seedpipe://start']);
        pending.shift()();
        assert.deepStrictEqual(calls, ['seedpipe://start']);
        pending.shift()();
        assert.deepStrictEqual(calls, ['seedpipe://start', 'aa']);
        assert.ok(markup.join('').includes('torrent-file'));
    });
    check('Back during startup cancels the add', function () {
        start(1);
        back();
        pending.shift()();
        assert.deepStrictEqual(calls, ['seedpipe://start']);
        assert.strictEqual(probes, 1);
    });
    check('a new selection replaces the one waiting for startup', function () {
        start(1);
        Lampa.Torrent.start({ InfoHash: 'bb' }, { title: 'Another film' });
        pending.shift()();
        assert.deepStrictEqual(calls, ['seedpipe://start', 'bb']);
    });
    check('unavailable app: bounded wait and a manual start hint', function () {
        start(Infinity);
        while (pending.length && probes < 100) pending.shift()();
        assert.deepStrictEqual(calls, ['seedpipe://start']);
        assert.ok(markup.join('').includes('Seedpipe is not running'));
    });
    check('a running server, remote address or absent bridge never launches an app', function () {
        start(0);
        assert.deepStrictEqual(calls, ['aa']);
        start(1, base);
        assert.strictEqual(probes, 0);
        assert.deepStrictEqual(calls, ['aa']);
        delete sandbox.AndroidJS;
        start(1);
        assert.strictEqual(probes, 0);
        assert.deepStrictEqual(calls, ['aa']);
    });
    check('an Android client that refuses the link gives a manual start hint', function () {
        sandbox.AndroidJS = { openBrowser: function () { throw new Error('unsupported'); } };
        start(1);
        assert.deepStrictEqual(calls, []);
        assert.ok(markup.join('').includes('Seedpipe is not running'));
        delete sandbox.AndroidJS;
    });
    store.seedpipe_url = base;
    routes['POST /api/v1/torrents'] = add;
    $.ajax = ajax;
    sandbox.setTimeout = timer;
    Lampa.Platform.is = platform;
    Lampa.Modal.open = modal;
}());

// No token: ask Seedpipe for access, show its number, collect the token, then go on.
(function () {
    var timer = sandbox.setTimeout, ajax = $.ajax, platform = Lampa.Platform.is, modal = Lampa.Modal.open;
    var add = routes['POST /api/v1/torrents'], url = store.seedpipe_url;
    var ask = 'POST /api/v1/access/ask', claim = 'POST /api/v1/access/claim';
    var asked = { json: { secret: 's3cret', code: '42', expires_in_secs: 300 } };
    var pending, back, sent;
    // Only the wait before the next look at the answer.
    sandbox.setTimeout = function (fn, ms) { if (ms === 2000) pending.push(fn); };
    Lampa.Modal.open = function (params) { back = params.onBack; modal(params); };
    $.ajax = function (options) {
        sent.push(options.type + ' ' + options.url.replace(store.seedpipe_url, '') +
            (options.headers && options.headers.Authorization ? ' +token' : ''));
        ajax(options);
    };
    function reset(saved) {
        pending = [];
        sent = [];
        store.seedpipe_token = saved;
        routes[ask] = asked;
        routes[claim] = { json: { status: 'pending' } };
        routes['POST /api/v1/torrents'] = { json: { info_hash: 'aa' } };
    }
    function begin(saved) {
        reset(saved);
        Lampa.Torrent.start({ InfoHash: 'aa' }, { title: 'Film' });
    }
    check('no token: ask, show the number, and play on once allowed', function () {
        begin('');
        assert.deepStrictEqual(sent, [ask]);
        assert.ok(text.indexOf('42') >= 0, text.join());
        pending.shift()();
        assert.strictEqual(pending.length, 1, 'still waiting');
        routes[claim] = { json: { status: 'allowed', token: 'given' } };
        pending.shift()();
        assert.strictEqual(store.seedpipe_token, 'given');
        assert.deepStrictEqual(sent.slice(-2), ['POST /api/v1/torrents +token', 'GET /api/v1/torrents/aa/files +token']);
        assert.ok(markup.join('').includes('torrent-file'));
    });
    check('a refusal or an expired request is told, and nothing is saved', function () {
        [[{ json: { status: 'denied' } }, 'not allowed'], [{ status: 404, problem: {} }, 'in time']].forEach(function (end) {
            begin('');
            routes[claim] = end[0];
            pending.shift()();
            assert.strictEqual(store.seedpipe_token, '');
            assert.ok(markup[markup.length - 1].includes(end[1]), markup[markup.length - 1]);
            assert.strictEqual(pending.length, 0);
        });
    });
    check('asking again while the last question waits: wait, then ask afresh', function () {
        var later = [], wait = sandbox.setTimeout;
        sandbox.setTimeout = function (fn, ms) { if (ms === 10000) later.push(fn); else wait(fn, ms); };
        reset('');
        routes[ask] = { status: 429, problem: { type: 'urn:seedpipe:problem:access-request-waiting', detail: 'wait' } };
        Lampa.Torrent.start({ InfoHash: 'aa' }, { title: 'Film' });
        assert.deepStrictEqual(sent, [ask]);
        assert.strictEqual(later.length, 1, 'no error, a second ask is due');
        routes[ask] = asked;
        later.shift()();
        assert.deepStrictEqual(sent, [ask, ask]);
        assert.ok(text.indexOf('42') >= 0, text.join());
        sandbox.setTimeout = wait;
    });
    check('Back stops waiting', function () {
        markup.push('');
        begin('');
        back();
        pending.shift()();
        assert.deepStrictEqual(sent, [ask]);
    });
    check('a refused token asks once, then the error shows', function () {
        begin('old');
        routes['POST /api/v1/torrents'] = { status: 401, problem: {} };
        sent = [];
        Lampa.Torrent.start({ InfoHash: 'aa' }, { title: 'Film' });
        assert.deepStrictEqual(sent, ['POST /api/v1/torrents +token', ask + ' +token']);
        routes[claim] = { json: { status: 'allowed', token: 'new' } };
        pending.pop()();
        assert.strictEqual(store.seedpipe_token, 'new');
        assert.strictEqual(sent.filter(function (call) { return call.indexOf(ask) === 0; }).length, 1);
        assert.ok(markup[markup.length - 1].includes('refused the token'));
    });
    check('Settings > Connect asks too, then says it is connected', function () {
        reset('');
        testButton();
        routes[claim] = { json: { status: 'allowed', token: 'given' } };
        pending.shift()();
        assert.deepStrictEqual(sent.slice(-1), ['GET /api/v1/torrents?limit=1 +token']);
        assert.ok(markup[markup.length - 1].includes('Connected'));
    });
    check('on the same Android TV the question opens over Lampa, after asking', function () {
        store.seedpipe_url = 'http://127.0.0.1:7373';
        routes['HEAD /seedpipe.js'] = { json: null };
        var opened = [];
        Lampa.Platform.is = function (name) { return name === 'android'; };
        sandbox.AndroidJS = { openBrowser: function (link) { opened.push([link, sent[sent.length - 1]]); } };
        begin('');
        assert.ok(sent[0].indexOf('HEAD ') === 0);
        assert.deepStrictEqual(opened, [['seedpipe://connect', ask]]);
        markup.push('');
        delete sandbox.AndroidJS;
        Lampa.Platform.is = platform;
        store.seedpipe_url = url;
    });
    check('cold start without a token: the link that also asks', function () {
        reset('');
        store.seedpipe_url = 'http://127.0.0.1:7373';
        var opened = [], down = true;
        var plain = $.ajax;
        $.ajax = function (options) {
            if (options.type === 'HEAD' && down) return options.error({ status: 0, statusText: 'error' });
            plain(options);
        };
        var wait = sandbox.setTimeout, probes = [];
        sandbox.setTimeout = function (fn, ms) { if (ms === 500) probes.push(fn); else wait(fn, ms); };
        Lampa.Platform.is = function (name) { return name === 'android'; };
        sandbox.AndroidJS = { openBrowser: function (link) { opened.push(link); } };
        Lampa.Torrent.start({ InfoHash: 'aa' }, { title: 'Film' });
        assert.deepStrictEqual(opened, ['seedpipe://connect']);
        assert.deepStrictEqual(sent, [], 'nothing asked of a stopped engine');
        down = false;
        probes.shift()();
        assert.deepStrictEqual(sent.slice(-1), [ask]);
        assert.deepStrictEqual(opened, ['seedpipe://connect', 'seedpipe://connect'], 'now with a request to show');
        markup.push('');
        delete sandbox.AndroidJS;
        Lampa.Platform.is = platform;
        store.seedpipe_url = url;
        sandbox.setTimeout = wait;
        $.ajax = plain;
    });
    check('a server that takes no requests is used without a token', function () {
        reset('');
        routes[ask] = { status: 404, problem: {} };
        Lampa.Torrent.start({ InfoHash: 'aa' }, { title: 'Film' });
        Lampa.Torrent.start({ InfoHash: 'aa' }, { title: 'Film' });
        assert.strictEqual(sent.filter(function (call) { return call === ask; }).length, 1);
        assert.ok(markup.join('').includes('torrent-file'));
    });
    check('a server that takes no requests but wants a token: type it, not Connect', function () {
        reset('');
        routes[ask] = { status: 404, problem: {} };
        routes['POST /api/v1/torrents'] = { status: 401, problem: {} };
        markup.length = 0;
        Lampa.Torrent.start({ InfoHash: 'aa' }, { title: 'Film' });
        assert.ok(markup.join('').includes('takes no access requests'), markup.join(''));
    });
    store.seedpipe_token = 'token';
    routes['POST /api/v1/torrents'] = add;
    $.ajax = ajax;
    sandbox.setTimeout = timer;
    Lampa.Modal.open = modal;
}());

// The Torrents page without a token. Lampa starts a page right after creating it, and that
// closes whatever modal is open: the question must come after it.
(function () {
    var ajax = $.ajax, modal = Lampa.Modal.open, close = Lampa.Modal.close, active = Lampa.Activity.active;
    var ask = 'POST /api/v1/access/ask', list = 'GET /api/v1/torrents?sort=added&order=desc&limit=500';
    var url = store.seedpipe_url, open = null, later = [], result = null, handlers = null;
    var pages = {};
    var saved = { Maker: Lampa.Maker, add: Lampa.Component.add };
    Lampa.Modal.open = function (params) { open = params; modal(params); };
    Lampa.Modal.close = function () { open = null; };
    Lampa.Component.add = function (name, page) { pages[name] = page; };
    Lampa.Maker = {
        make: function () { return { use: function (h) { if (h.onCreate) handlers = h; } }; },
        module: function () { return { only: function () {} }; }
    };
    routes['GET /api/v1/resume'] = { json: [] };
    var fresh = {};
    for (var key in sandbox) fresh[key] = sandbox[key];
    fresh.window = fresh;
    fresh.seedpipe_plugin_ready = false;
    fresh.setTimeout = function (fn, ms) { later.push([fn, ms]); };
    vm.runInNewContext(SOURCE, fresh, { filename: 'seedpipe.js' });
    function visit(where) {
        later = [];
        result = null;
        open = null;
        var object = { activity: {} };
        Lampa.Activity.active = function () { return where === 'left' ? { activity: {} } : object; };
        pages.seedpipe(object);
        handlers.onCreate.call({
            build: function (data) { result = data.results.length; },
            empty: function () { result = 0; }
        });
        if (open) open.onBack();
        later.splice(0).forEach(function (timer) { if (!timer[1]) timer[0](); });
    }
    check('the Torrents page asks once Lampa has started it, then lists', function () {
        store.seedpipe_url = 'http://tv:7373';
        store.seedpipe_token = '';
        routes[list] = { json: [{ info_hash: 'aa', title: 'Film' }] };
        routes[ask] = { json: { secret: 's', code: '77', expires_in_secs: 300 } };
        visit();
        assert.ok(open, 'the question stays open');
        assert.ok(text.indexOf('77') >= 0);
        routes['POST /api/v1/access/claim'] = { json: { status: 'allowed', token: 'given' } };
        later.shift()[0]();
        assert.strictEqual(open, null);
        assert.strictEqual(result, 1);
    });
    check('a page the user left asks nothing; a server without a token just lists', function () {
        store.seedpipe_token = '';
        visit('left');
        assert.strictEqual(open, null);
        routes[ask] = { status: 404, problem: {} };
        visit();
        assert.strictEqual(result, 1);
        visit();
        assert.strictEqual(result, 1);
        markup.push('');
    });
    store.seedpipe_token = 'token';
    store.seedpipe_url = url;
    $.ajax = ajax;
    Lampa.Modal.open = modal;
    Lampa.Modal.close = close;
    Lampa.Activity.active = active;
    Lampa.Maker = saved.Maker;
    if (!saved.Maker) delete Lampa.Maker;
    Lampa.Component.add = saved.add;
}());

// Posters: no account email sent, and a page whose cards Lampa loads itself.
(function () {
    var add = routes['POST /api/v1/torrents'];
    routes['POST /api/v1/torrents'] = { json: { info_hash: 'aa' } };
    var ajax = $.ajax;
    var sent = [];
    $.ajax = function (options) {
        if (options.type === 'POST' && /\/torrents$/.test(options.url)) sent.push(JSON.parse(options.data).poster_url);
        ajax(options);
    };
    var image = 'https://imagetmdb.com/t/p/w500/a-B_1.jpg';
    [image + '?email=me%40example.test', image + '?w=1&email=', image, './img/img_broken.svg'].forEach(function (img) {
        Lampa.Torrent.start({ InfoHash: 'aa' }, { id: 7, title: 'Film', img: img });
    });
    assert.deepStrictEqual(sent, [image, image + '?w=1', image, undefined]);
    $.ajax = ajax;
    routes['POST /api/v1/torrents'] = add;

    var posters = {
        'https://image.tmdb.org/t/p/w500/a-B_1.jpg': '/a-B_1.jpg',
        'https://imagetmdb.com/t/p/original/b.png?email=': '/b.png',
        'http://lampa.byskaz.ru/tmdb/img/t/p/w300/c.jpg': '/c.jpg',
        'https://example.test/poster.jpg': undefined
    };
    routes['GET /api/v1/resume'] = { json: [] };
    routes['GET /api/v1/torrents?sort=added&order=desc&limit=500'] = {
        json: Object.keys(posters).map(function (url, i) { return { info_hash: 'h' + i, title: 'Film', poster_url: url }; })
    };
    var pages = {};
    var built = null;
    var lampa = {
        Maker: {
            make: function () {
                return { use: function (hooks) { hooks.onCreate.call({ build: function (data) { built = data.results; }, empty: function () {} }); } };
            },
            module: function () { return { only: function () { return 0; } }; }
        },
        Component: { get: function () { return null; }, add: function (name, page) { pages[name] = page; } }
    };
    var again = Object.assign({}, sandbox, { seedpipe_plugin_ready: false, Lampa: Object.assign({}, Lampa, lampa) });
    again.window = again;
    vm.runInNewContext(SOURCE, again, { filename: 'seedpipe.js' });
    pages.seedpipe({});
    // Copied: the plugin's arrays come from its own context.
    assert.deepStrictEqual(Array.from(built, function (card) { return card.poster_path; }), Object.values(posters));
    assert.strictEqual(built[0].movie.poster_path, '/a-B_1.jpg');
    checks++;
    console.log('ok - posters: no email sent, TMDB ones load through Lampa');
}());

// The raw source holds a placeholder that seedpipe's build fills in; run as
// is, the plugin calls itself "dev" rather than show the placeholder.
assert.ok(/var VERSION = '@SEEDPIPE_VERSION@';/.test(SOURCE), 'version placeholder missing');
assert.strictEqual(testField && testField.description, 'seedpipe dev');
checks++;
console.log('ok - version placeholder, shown as dev when unfilled');

console.log(checks + ' checks passed');
