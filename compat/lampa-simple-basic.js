/*
 * Seedpipe media-link adapter for the stock Lampa TorrServer client.
 *
 * No credentials, UI or network calls of its own. Lampa still performs its
 * normal Basic-authenticated /torrents request. The adapter only remembers the
 * per-file play_url returned by Seedpipe and replaces the final player URL.
 * TorrServer itself and optional preloading retain their existing behavior.
 */
(function () {
    'use strict';
    if (typeof Lampa === 'undefined' || typeof URL !== 'function' || typeof Map !== 'function') return;

    var MAX = 4096;
    var hashPattern = /^[0-9a-f]{40}$/i;
    var tokenPattern = /^(\d+)\.(\d+)\.[0-9a-f]{64}$/;

    function authEnabled() {
        var flag = Lampa.Storage.field('torrserver_auth');
        return flag === true || flag === 'true';
    }

    function base(tor) {
        try {
            var u = new URL(tor.url());
            if (u.username || u.password || u.search || u.hash) return null;
            // HTTP is only accepted for actual loopback. Do not copy a
            // capability to a plaintext public or LAN destination.
            if (u.protocol !== 'https:' && !(u.protocol === 'http:' &&
                (u.hostname === '127.0.0.1' || u.hostname === '[::1]' || u.hostname === 'localhost'))) return null;
            return u.origin + u.pathname.replace(/\/+$/, '');
        } catch (_) { return null; }
    }

    function validId(id) {
        var raw = String(id);
        return /^[1-9]\d{0,9}$/.test(raw) && Number(raw) <= 4294967295;
    }

    function fileKey(endpoint, hash, id) {
        return endpoint + '\n' + hash.toLowerCase() + '\n' + id;
    }

    function inspectLink(endpoint, hash, id, relative) {
        if (typeof relative !== 'string' || relative.length > 512) return null;
        var path = 'play/' + hash.toLowerCase() + '/' + id + '?playback=';
        if (relative.slice(0, path.length) !== path) return null;
        var token = tokenPattern.exec(relative.slice(path.length));
        if (!token || Number(token[2]) !== Number(id) - 1) return null;
        var expires = Number(token[1]) * 1000;
        if (!Number.isSafeInteger(expires) || expires <= Date.now()) return null;
        return { url: endpoint + '/' + relative, expires: expires };
    }

    function target(endpoint, url) {
        if (typeof url !== 'string') return null;
        try {
            var u = new URL(url);
            if (u.username || u.password || u.hash) return null;
            var server = new URL(endpoint + '/');
            var root = server.pathname;
            if (u.origin !== server.origin ||
                !(u.pathname === root + 'stream' || u.pathname.indexOf(root + 'stream/') === 0)) return null;
            var p = u.searchParams;
            var flags = p.getAll('play').concat(p.getAll('preload'),p.getAll('stat'));
            if (p.getAll('link').length !== 1 || p.getAll('index').length !== 1 ||
                flags.length !== 1 || flags[0] !== '' || p.has('stat')) return null;
            var hash = p.get('link'), id = p.get('index');
            return hashPattern.test(hash || '') && validId(id) ? [hash,id] : null;
        } catch (_) { return null; }
    }

    function install() {
        var tor = Lampa.Torserver;
        if (!tor || !Lampa.Storage || typeof tor.url !== 'function' ||
            typeof tor.files !== 'function' || typeof tor.toPlayUrl !== 'function') return false;
        if (tor.__seedpipeSimpleBasic) return true;
        Object.defineProperty(tor, '__seedpipeSimpleBasic', { value: true });
        var cache = new Map();
        var originalFiles = tor.files;
        var originalToPlayUrl = tor.toPlayUrl;
        var generation = 0;
        var activeContext;

        function invalidate() {
            cache.clear();
            generation++;
        }

        function profile() {
            var account = Lampa.Account && Lampa.Account.Permit;
            var selected = account && account.profile;
            return selected && selected.id != null ? String(selected.id) : '';
        }

        function context() {
            var endpoint = base(tor);
            var active = authEnabled();
            var identity = JSON.stringify([endpoint, active, profile()]);
            if (identity !== activeContext) {
                activeContext = identity;
                invalidate();
            }
            return { endpoint: endpoint, active: active, generation: generation };
        }

        function isIdentitySetting(name) {
            return name === 'account' || name === 'account_use' ||
                /^(torrserver_(auth|login|password|url|url_two|use_link))$/.test(String(name));
        }

        // Lampa's own settings emit a change event. TorrCatalog also uses
        // Storage.set(..., true), which deliberately suppresses that event.
        // Observe just the setting's name, never read or retain its value.
        var storage = Lampa.Storage;
        if (typeof storage.set === 'function') {
            var originalSet = storage.set;
            storage.set = function (name) {
                if (isIdentitySetting(name)) invalidate();
                return originalSet.apply(this, arguments);
            };
        }
        if (storage.listener && typeof storage.listener.follow === 'function') {
            storage.listener.follow('change', function (event) {
                if (event && isIdentitySetting(event.name)) invalidate();
            });
            storage.listener.follow('clear', invalidate);
        }
        if (Lampa.Account && Lampa.Account.listener &&
            typeof Lampa.Account.listener.follow === 'function') {
            Lampa.Account.listener.follow('profile_select', invalidate);
            Lampa.Account.listener.follow('profile_check', invalidate);
        }

        function take(endpoint, hash, id) {
            var k = fileKey(endpoint, hash, id), item = cache.get(k);
            if (!item) return null;
            if (Date.now() >= item.expires) {
                cache.delete(k);
                return null;
            }
            return item.url;
        }

        function remember(request, expected, response) {
            if (!response || !Array.isArray(response.file_stats)) return;
            var now = context();
            var endpoint = request.endpoint;
            var matching = !!endpoint && request.active && now.active &&
                request.generation === now.generation &&
                typeof expected === 'string' && hashPattern.test(expected) &&
                typeof response.hash === 'string' && response.hash.toLowerCase() === expected.toLowerCase();
            if (matching) {
                var prefix = endpoint + '\n' + expected.toLowerCase() + '\n';
                cache.forEach(function (value, key) {
                    if (key.indexOf(prefix) === 0 || Date.now() >= value.expires) cache.delete(key);
                });
            }
            response.file_stats.forEach(function (file) {
                if (!file || !Object.prototype.hasOwnProperty.call(file, 'play_url')) return;
                var relative = file.play_url;
                // Stock Lampa logs/persists file objects. Remove only the
                // Seedpipe additions from those objects; keep a capability
                // in the bounded private map and don't read/store credentials.
                // Strip even stale responses: an in-flight call from a prior
                // profile must not hand its media credentials to the new one.
                delete file.play_url;
                delete file.playback_url;
                if (!matching || !validId(file.id)) return;
                var item = inspectLink(endpoint, expected, file.id, relative);
                if (!item) return;
                cache.set(fileKey(endpoint, expected, file.id), item);
                if (cache.size > MAX) cache.delete(cache.keys().next().value);
            });
        }

        tor.files = function (hash, success) {
            if (typeof success !== 'function') return originalFiles.apply(this, arguments);
            var request = context();
            var argv = Array.prototype.slice.call(arguments);
            argv[1] = function (response) {
                // Capture against the request's original server, never the
                // server selected later while this asynchronous request ran.
                remember(request, hash, response);
                return success.apply(this, arguments);
            };
            return originalFiles.apply(this, argv);
        };

        tor.toPlayUrl = function (url) {
            var played = originalToPlayUrl.apply(this, arguments);
            var current = context();
            var endpoint = current.endpoint;
            if (!current.active || !endpoint) return played;
            var file = target(endpoint, url);
            if (!file) return played;
            return take(endpoint, file[0], file[1]) || played;
        };

        return true;
    }

    if (!install() && Lampa.Listener && typeof Lampa.Listener.follow === 'function') {
        Lampa.Listener.follow('app', function (event) {
            if (event.type === 'ready') install();
        });
    }
})();
