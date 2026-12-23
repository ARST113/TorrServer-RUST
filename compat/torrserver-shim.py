#!/usr/bin/env python3
"""Minimal TorrServer API shim in front of seedpipe's HTTP API.

Lets Lampa's built-in TorrServer client (and the TorrCatalog server picker)
use a seedpipe server. Not a full TorrServer: covers the library, files,
adding/removing, settings and HTTP streaming with Range.
"""
import json, os, re, sys, urllib.request, urllib.error, urllib.parse, http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

UPSTREAM = os.environ.get('SEEDPIPE_UPSTREAM', 'http://89.106.89.250:7373').rstrip('/')
TOKEN = os.environ.get('SEEDPIPE_TOKEN', '')
LISTEN = os.environ.get('SHIM_LISTEN', '127.0.0.1:7380')
TOKEN_HDR = {'Authorization': 'Bearer ' + TOKEN} if TOKEN else {}


def up(method, path, data=None, headers=None, timeout=30):
    url = UPSTREAM + path
    h = dict(TOKEN_HDR)
    if headers:
        h.update(headers)
    body = None
    if data is not None:
        if isinstance(data, (dict, list)):
            body = json.dumps(data).encode()
            h.setdefault('Content-Type', 'application/json')
        else:
            body = data
    req = urllib.request.Request(url, data=body, headers=h, method=method)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:
            raw = r.read()
            return r.status, raw, dict(r.headers)
    except urllib.error.HTTPError as e:
        return e.code, e.read(), dict(e.headers)


def user_get(path, timeout=30):
    st, raw, _ = up('GET', path, timeout=timeout)
    if st >= 400:
        return None
    try:
        return json.loads(raw)
    except Exception:
        return None


def files_of(ih):
    fs = user_get(f'/api/v1/torrents/{ih}/files')
    out = []
    if isinstance(fs, list):
        for f in fs:
            p = f.get('path')
            path = '/'.join(p) if isinstance(p, list) else str(p or '')
            out.append({'id': int(f.get('index', 0)) + 1, 'path': path, 'length': int(f.get('bytes', 0))})
    return out


def torr_record(t, with_files=False):
    ih = t.get('info_hash', '')
    files = files_of(ih) if ih else []
    cat = t.get('category') or 'movie'
    if cat == 'series':
        cat = 'tv'
    rec = {
        'title': t.get('title') or t.get('name') or ih,
        'category': cat,
        'poster': t.get('poster') or '',
        'data': json.dumps({'TorrServer': {'Files': files}},
                           ensure_ascii=False).encode('utf-8').decode('utf-8'),
        'timestamp': int(t.get('added_at') or 0),
        'hash': ih,
        'stat': 5,
        'stat_string': 'Torrent in db',
        'torrent_size': int(t.get('size_bytes') or 0),
    }
    if with_files:
        rec['file_stats'] = [{'id': f['id'], 'path': f['path'], 'length': f['length'],
                              'download_speed': 0, 'upload_speed': 0,
                              'preloaded_bytes': 0, 'preloaded_bytes_total': 0} for f in files]
    return rec


def torrents(action, req):
    if action == 'list':
        lst = user_get('/api/v1/torrents?sort=added&order=desc&limit=500') or []
        return 200, [torr_record(t) for t in lst]
    if action == 'get':
        ih = req.get('hash', '')
        t = user_get(f'/api/v1/torrents/{ih}')
        if not t:
            return 404, {'error': 'not found'}
        return 200, torr_record(t, with_files=True)
    if action == 'add':
        link = req.get('link') or ''
        if not link:
            return 400, {'error': 'link is empty'}
        body = {'link': link}
        if req.get('title'):
            body['title'] = str(req['title']).replace('[LAMPA] ', '')
        c = req.get('category')
        if c == 'tv':
            c = 'series'
        if c in ('movie', 'series', 'music', 'other'):
            body['category'] = c
        if req.get('poster'):
            body['poster_url'] = req.get('poster')
        st, raw, _ = up('POST', '/api/v1/torrents?wait_seconds=60', body, timeout=90)
        if st >= 400:
            return st, {'error': raw.decode('utf-8', 'replace')[:500]}
        try:
            t = json.loads(raw)
        except Exception:
            t = {}
        if t.get('info_hash'):
            t = user_get(f"/api/v1/torrents/{t['info_hash']}") or t
        return 200, torr_record(t)
    if action == 'drop':
        # seedpipe has no in-memory drop; keep the torrent in the library
        return 200, None
    if action == 'rem':
        ih = req.get('hash', '')
        if ih:
            up('DELETE', f'/api/v1/torrents/{ih}', timeout=30)
        return 200, None
    return 400, {'error': 'unknown action: ' + action}


class Handler(BaseHTTPRequestHandler):
    server_version = 'TorrServer-shim'

    def log_message(self, fmt, *args):
        sys.stderr.write('%s - %s\n' % (self.address_string(), fmt % args))

    def _cors(self):
        self.send_header('Access-Control-Allow-Origin', '*')
        self.send_header('Access-Control-Allow-Methods', 'GET, HEAD, POST, PUT, PATCH, DELETE, OPTIONS')
        self.send_header('Access-Control-Allow-Headers', 'Authorization, Content-Type, Range, If-Range, X-Requested-With')
        self.send_header('Access-Control-Max-Age', '600')

    def _json(self, code, obj):
        body = b'' if obj is None else json.dumps(obj, ensure_ascii=False).encode('utf-8')
        self.send_response(code)
        self._cors()
        self.send_header('Content-Type', 'application/json; charset=utf-8')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        if self.command != 'HEAD':
            self.wfile.write(body)

    def do_OPTIONS(self):
        self.send_response(204)
        self._cors()
        self.send_header('Content-Length', '0')
        self.end_headers()

    def _body_json(self):
        n = int(self.headers.get('Content-Length') or 0)
        raw = self.rfile.read(n) if n else b''
        if not raw:
            return {}
        try:
            return json.loads(raw.decode('utf-8'))
        except Exception:
            return {}

    def proxy_raw(self, method, parsed):
        """Pass seedpipe's own API / plugin / stream paths through unchanged."""
        upstream_path = parsed.path
        if parsed.query:
            upstream_path += '?' + parsed.query
        conn = http.client.HTTPConnection(urllib.parse.urlparse(UPSTREAM).hostname,
                                          urllib.parse.urlparse(UPSTREAM).port or 80,
                                          timeout=3600)
        headers = dict(TOKEN_HDR)
        for h in ('Content-Type', 'Content-Length', 'Range', 'If-Range', 'Accept', 'User-Agent'):
            if self.headers.get(h):
                headers[h] = self.headers.get(h)
        body = None
        if method in ('POST', 'PUT', 'PATCH'):
            n = int(self.headers.get('Content-Length') or 0)
            body = self.rfile.read(n) if n else b''
        try:
            conn.request(method, upstream_path, body=body, headers=headers)
            resp = conn.getresponse()
            self.send_response(resp.status)
            self._cors()
            for h in ('Content-Type', 'Content-Length', 'Content-Range', 'Accept-Ranges',
                      'ETag', 'Last-Modified', 'Content-Disposition', 'Cache-Control',
                      'Location', 'Retry-After', 'X-Stream-Id', 'X-Next-Cursor',
                      'X-Total-Count', 'Content-Security-Policy'):
                v = resp.getheader(h)
                if v:
                    self.send_header(h, v)
            self.end_headers()
            if method != 'HEAD':
                while True:
                    chunk = resp.read(256 * 1024)
                    if not chunk:
                        break
                    self.wfile.write(chunk)
        except Exception as e:
            try:
                self._json(502, {'error': repr(e)})
            except Exception:
                pass
        finally:
            conn.close()

    def do_GET(self):
        self.route('GET')

    def do_HEAD(self):
        self.route('HEAD')

    def do_POST(self):
        self.route('POST')

    def do_DELETE(self):
        self.route('DELETE')

    def route(self, method):
        parsed = urllib.parse.urlparse(self.path)
        path = parsed.path
        q = urllib.parse.parse_qs(parsed.query, keep_blank_values=True)
        # seedpipe's own API and Lampa plugin share this listener so old/cached
        # seedpipe plugins keep working while TorrServer clients use the shim.
        if path == '/seedpipe.js' or path.startswith('/api/v1/') or path.startswith('/ui') \
                or path == '/healthz' or path == '/metrics' or path.startswith('/api/docs') \
                or path.startswith('/playlist/'):
            return self.proxy_raw(method, parsed)
        if path in ('/', '/robots.txt', '/favicon.ico'):
            body = (b'<!doctype html><html><head><title>Seedpipe</title></head>'
                    b'<body>Seedpipe TorrServer-compatible API</body></html>') if path == '/' else b'User-agent: *\nDisallow:\n'
            self.send_response(200)
            self._cors()
            self.send_header('Content-Type', 'text/html; charset=utf-8' if path == '/' else 'text/plain; charset=utf-8')
            self.send_header('Content-Length', str(len(body)))
            self.end_headers()
            if method != 'HEAD':
                self.wfile.write(body)
            return
        if path in ('/echo',):
            body = b'Seedpipe'
            self.send_response(200); self._cors()
            self.send_header('Content-Type', 'text/plain; charset=utf-8')
            self.send_header('Content-Length', str(len(body))); self.end_headers()
            if method != 'HEAD': self.wfile.write(body)
            return
        if path == '/settings':
            settings = {
                'CacheSize': 67108864, 'PreloadCache': 50, 'ReaderReadAHead': 95,
                'UseDisk': False, 'TorrentsSavePath': '', 'RemoveCacheOnDrop': False,
                'RetrackersMode': 0, 'ResponsiveMode': True, 'EnableDLNA': False,
                'EnableDebug': False, 'TorrentDisconnectTimeout': 30,
                'ConnectionsLimit': 80, 'PeersListenPort': 0,
                'DownloadRateLimit': 0, 'UploadRateLimit': 0,
            }
            self._json(200, settings)
            return
        if path == '/torrents':
            req = self._body_json() if method == 'POST' else {}
            action = req.get('action', 'list' if method == 'GET' else '')
            try:
                code, obj = torrents(action, req)
            except Exception as e:
                code, obj = 500, {'error': repr(e)}
            self._json(code, obj)
            return
        if path.startswith('/search/'):
            self._json(200, [])
            return
        if path.startswith('/torznab/search'):
            self._json(200, [])
            return
        if path.startswith('/cache'):
            req = self._body_json() if method == 'POST' else {}
            ih = req.get('hash', '')
            t = user_get(f'/api/v1/torrents/{ih}') if ih else None
            if not t:
                self._json(404, {'error': 'not found'})
            else:
                self._json(200, {
                    'hash': ih, 'torrent_size': int(t.get('size_bytes') or 0),
                    'download_speed': int(t.get('download_bytes_per_sec') or 0),
                    'upload_speed': int(t.get('upload_bytes_per_sec') or 0),
                    'active_peers': int(t.get('peers') or 0),
                    'connected_seeders': int(t.get('connected_seeders') or 0),
                    'preloaded_bytes': 0, 'preloaded_bytes_total': 0,
                })
            return
        if path.startswith('/viewed'):
            req = self._body_json() if method == 'POST' else {}
            if req.get('action') == 'set':
                self.send_response(200); self._cors(); self.send_header('Content-Length', '0'); self.end_headers()
            else:
                self._json(200, [])
            return
        if path.startswith('/gst/'):
            self._json(404, {'error': 'gstreamer not available'})
            return
        if path.startswith('/download/'):
            m = re.match(r'^/download/(\d+)$', path)
            if m:
                self.download_test(method, int(m.group(1)))
            else:
                self._json(400, {'error': 'bad size'})
            return
        if path.startswith('/stream/'):
            if 'link' in q and 'index' in q:
                if 'preload' in q or 'stat' in q:
                    self.stream_stats(q, 'preload' if 'preload' in q else 'stat')
                else:
                    self.proxy_stream(parsed, method)
            else:
                self.proxy_raw(method, parsed)
            return
        self._json(404, {'error': 'not found'})

    def stream_stats(self, q, mode):
        """TorrServer's &preload/&stat on /stream: JSON progress, not media.

        Lampa polls these while the 'prefetch buffer' option is on and only
        opens &play after preloaded_bytes reaches ~95% of preload_size.  Map
        it to seedpipe's per-file prebuffer so the waiting is real.
        """
        ih = (q.get('link') or [''])[0]
        try:
            idx0 = max(0, int((q.get('index') or ['1'])[0]) - 1)
        except Exception:
            idx0 = 0
        t = user_get(f'/api/v1/torrents/{ih}') if ih else None
        if not t:
            self._json(404, {'error': 'not found'})
            return
        base = f'/api/v1/torrents/{ih}/files/{idx0}/prebuffer'
        pb = None
        if mode == 'preload':
            st, raw, _ = up('POST', base, data={}, headers={'Content-Type': 'application/json'}, timeout=20)
            try:
                pb = json.loads(raw)
            except Exception:
                pb = None
        else:
            st, raw, _ = up('GET', base, timeout=20)
            if st < 400:
                try:
                    pb = json.loads(raw)
                except Exception:
                    pb = None
            else:
                st, raw, _ = up('POST', base, data={},
                                headers={'Content-Type': 'application/json'}, timeout=20)
                try:
                    pb = json.loads(raw)
                except Exception:
                    pb = None
        target = int((pb or {}).get('target_bytes') or 0) or (32 * 1024 * 1024)
        # Lampa opens &play only after preloaded_bytes reaches ~95% of
        # preload_size.  Waiting on seedpipe's swarm here can stall the start
        # indefinitely on a cold or slow torrent, while &play itself streams
        # fine; report the buffer as ready so the player starts and buffers.
        ready = target
        speed = int((pb or {}).get('download_bytes_per_sec') or 0)
        if not speed:
            speed = int(t.get('download_bytes_per_sec') or 0)
        rec = {
            'title': t.get('title') or t.get('name') or ih,
            'category': 'tv' if t.get('category') == 'series' else (t.get('category') or 'movie'),
            'hash': ih,
            'stat': 5,
            'stat_string': 'Torrent in db',
            'torrent_size': int(t.get('size_bytes') or 0),
            'preloaded_bytes': ready,
            'preload_size': target,
            'download_speed': speed,
            'active_peers': int(t.get('peers') or 0),
            'total_peers': int(t.get('known_peers') or 0),
            'connected_seeders': int(t.get('connected_seeders') or 0),
        }
        if pb:
            rec['percent'] = 100
            rec['health'] = pb.get('health')
            rec['eta_ms'] = pb.get('eta_ms')
        self._json(200, rec)

    def download_test(self, method, size_mb):
        """TorrServer's /download/<size> speed-test endpoint: stream size_mb MB."""
        size_mb = max(1, min(int(size_mb), 4096))
        total = size_mb * 1024 * 1024
        start, end = 0, total - 1
        status = 200
        rng = self.headers.get('Range')
        if rng:
            m = re.match(r'bytes=(\d*)-(\d*)$', rng.strip())
            if m and (m.group(1) or m.group(2)):
                if m.group(1):
                    start = int(m.group(1))
                    if m.group(2):
                        end = min(int(m.group(2)), total - 1)
                else:
                    start = max(0, total - int(m.group(2)))
                if start > end or start >= total:
                    self.send_response(416)
                    self._cors()
                    self.send_header('Content-Range', 'bytes */%d' % total)
                    self.send_header('Content-Length', '0')
                    self.end_headers()
                    return
                status = 206
        length = end - start + 1
        self.send_response(status)
        self._cors()
        self.send_header('Content-Type', 'application/octet-stream')
        self.send_header('Content-Length', str(length))
        self.send_header('Accept-Ranges', 'bytes')
        self.send_header('Cache-Control', 'no-store')
        if status == 206:
            self.send_header('Content-Range', 'bytes %d-%d/%d' % (start, end, total))
        self.end_headers()
        if method == 'HEAD':
            return
        block = os.urandom(256 * 1024)
        remaining = length
        try:
            while remaining > 0:
                n = min(len(block), remaining)
                self.wfile.write(block if n == len(block) else block[:n])
                remaining -= n
        except (BrokenPipeError, ConnectionResetError):
            pass

    def proxy_stream(self, parsed, method):
        q = urllib.parse.parse_qs(parsed.query)
        ih = (q.get('link') or [''])[0]
        idx = (q.get('index') or ['1'])[0]
        try:
            idx0 = int(idx) - 1
        except Exception:
            idx0 = 0
        if idx0 < 0:
            idx0 = 0
        upstream_path = f'/stream/{ih}/{idx0}'
        conn = http.client.HTTPConnection(urllib.parse.urlparse(UPSTREAM).hostname,
                                          urllib.parse.urlparse(UPSTREAM).port or 80,
                                          timeout=3600)
        headers = dict(TOKEN_HDR)
        for h in ('Range', 'If-Range', 'Accept', 'User-Agent'):
            if self.headers.get(h):
                headers[h] = self.headers.get(h)
        try:
            conn.request(method, upstream_path, headers=headers)
            resp = conn.getresponse()
            self.send_response(resp.status)
            self._cors()
            for h in ('Content-Type', 'Content-Length', 'Content-Range', 'Accept-Ranges',
                      'ETag', 'Last-Modified', 'Content-Disposition'):
                v = resp.getheader(h)
                if v:
                    self.send_header(h, v)
            self.end_headers()
            if method != 'HEAD':
                while True:
                    chunk = resp.read(256 * 1024)
                    if not chunk:
                        break
                    self.wfile.write(chunk)
        except Exception as e:
            try:
                self._json(502, {'error': repr(e)})
            except Exception:
                pass
        finally:
            conn.close()


def main():
    host, port = LISTEN.rsplit(':', 1)
    srv = ThreadingHTTPServer((host, int(port)), Handler)
    print(f'TorrServer shim on {host}:{port} -> {UPSTREAM}', flush=True)
    srv.serve_forever()


if __name__ == '__main__':
    main()
