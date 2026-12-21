/*
 * Checks the Seedpipe browser extension without a browser:
 *
 *     node integrations/browser/test.js
 *
 * Plain Node, no packages. What needs Chrome is in README.md.
 */
import assert from 'node:assert/strict';
import { readFileSync, readdirSync, existsSync } from 'node:fs';
import { carriedMarks, cleanDetails, isTorrentFile, linkIn, magnetHash, normalHash, playlistFrom, serverOrigin, sitePattern, startFile } from './extension/torrent.js';

const root = new URL('./extension/', import.meta.url);
const read = (name) => readFileSync(new URL(name, root), 'utf8');
const bytes = (text) => new TextEncoder().encode(text);
const HASH = '0123456789abcdef0123456789abcdef01234567';

// Links. The base32 form is the same hash (RFC 4648).
assert.equal(normalHash('AERUKZ4JVPG66AJDIVTYTK6N54ASGRLH'), HASH);
assert.equal(magnetHash(`magnet:?dn=a&xt=urn:btih:${HASH.toUpperCase()}`), HASH);
assert.equal(magnetHash('magnet:?xt=urn:btmh:1220aa'), null);
assert.equal(magnetHash(`https://a.example/?xt=urn:btih:${HASH}`), null);
assert.equal(linkIn(`see ${HASH}, it is good`), HASH);
assert.equal(linkIn(`x magnet:?xt=urn:btih:${HASH}&dn=b y`), `magnet:?xt=urn:btih:${HASH}&dn=b`);
assert.equal(linkIn(' https://a.example/f.torrent '), 'https://a.example/f.torrent');
assert.equal(linkIn(`${HASH}00`), null, 'a longer digest is not an info hash');
assert.equal(linkIn('javascript:alert(1)'), null);

// Files: a sign-in page is not a torrent.
assert.ok(isTorrentFile(bytes('d8:announce3:abc4:infod6:lengthi1eee')));
assert.ok(!isTorrentFile(bytes('<!doctype html><p>4:infod')));
assert.ok(!isTorrentFile(new Uint8Array()));

// Addresses.
assert.equal(serverOrigin('192.168.1.50:7373'), 'http://192.168.1.50:7373');
assert.equal(serverOrigin('https://tv.example/ui/'), 'https://tv.example');
assert.equal(serverOrigin('http://me:secret@tv.example'), null);
assert.equal(serverOrigin('ftp://tv.example'), null);
assert.equal(serverOrigin(''), null);
assert.equal(sitePattern('http://127.0.0.1:7373'), 'http://127.0.0.1/*');

// Details are cut to the server's limits (api.rs, `normalize_details`).
const long = cleanDetails({ title: `a\u0000\n b${'я'.repeat(400)}` }).title;
assert.ok(long.startsWith('a bя') && bytes(long).length <= 512 && !long.includes('\uFFFD'));
assert.deepEqual(cleanDetails({ title: ' ', poster_url: 'data:image/png,x', description_url: 'https://u:p@a.example/' }), {});
assert.deepEqual(cleanDetails({ description_url: 'https://a.example/t?id=1#c' }), { description_url: 'https://a.example/t?id=1' });

// Marks follow a file by path, then by a name only it has. Progress that cannot move is named, and newer progress stays.
const file = (index, path, more = {}) => ({ index, path: path.split('/'), bytes: 900, watched: false, ...more });
assert.deepEqual(
  carriedMarks(
    [
      file(0, 'Old/e1.mkv', { watched: true }),
      file(1, 'Old/e2.mkv', { resume_offset: 4, resume_position_ms: 5, resume_duration_ms: 9 }),
      file(2, 'Old/e3.mkv', { resume_offset: 4, resume_position_ms: 5, resume_estimated: true, duration_ms: 8 }),
      file(3, 'a/x.mkv', { watched: true }),
      file(4, 'b/x.mkv'),
      file(5, 'Old/e4.mkv', { resume_offset: 4 }),
      file(6, 'Old/e5.mkv', { resume_offset: 4, resume_position_ms: 5 }),
    ],
    [file(1, 'Old/e1.mkv'), file(2, 'New/e2.mkv'), file(3, 'New/e3.mkv'), file(4, 'c/x.mkv'), file(5, 'Old/e4.mkv'), file(6, 'Old/e5.mkv', { resume_offset: 40 })],
  ),
  {
    marks: [
      { index: 1, watched: true },
      { index: 2, position_ms: 5, duration_ms: 9 },
      { index: 3, position_ms: 5, duration_ms: 8 },
    ],
    lost: ['x.mkv', 'e4.mkv'],
  },
);

// Playing starts where the user is, not at the largest episode; a sample never wins.
const season = [file(0, 'S/e10.mkv', { bytes: 999 }), file(1, 'S/e2.mkv'), file(2, 'S/e1.mkv'), file(3, 'S/a-sample.mkv', { bytes: 9 }), file(4, 'S/a.nfo')];
assert.equal(startFile(season), 2);
assert.equal(startFile(season.map((one) => ({ ...one, watched: one.index === 2 }))), 1);
assert.equal(startFile(season.map((one) => (one.index === 0 ? { ...one, resume_at: 7 } : one))), 0);
assert.equal(startFile([file(0, 'a.nfo')]), undefined);
const m3u = `#EXTM3U\n#EXTINF:-1,one\nhttp://h/stream/${HASH}/1?p=1\n#EXTINF:-1,two\n#EXTVLCOPT:x\nhttp://h/stream/${HASH}/11?p=1\n`;
assert.equal(playlistFrom(m3u, HASH, 11), `#EXTM3U\n#EXTINF:-1,two\n#EXTVLCOPT:x\nhttp://h/stream/${HASH}/11?p=1\n`);
assert.equal(playlistFrom(m3u, HASH, 1), m3u);
assert.equal(playlistFrom(m3u, HASH, 2, 5000), m3u);
assert.equal(playlistFrom(m3u, HASH, 1, 61_900), m3u.replace('one\n', 'one\n#EXTVLCOPT:start-time=61\n'));
assert.equal(playlistFrom(m3u, HASH, 11, 999), playlistFrom(m3u, HASH, 11));

// The manifest asks for little up front, and every file it or a page names exists.
const manifest = JSON.parse(read('manifest.json'));
assert.deepEqual(manifest.permissions, ['activeTab', 'contextMenus', 'scripting', 'storage']);
assert.equal(manifest.host_permissions, undefined);
assert.equal(manifest.content_scripts, undefined);
const files = readdirSync(root, { recursive: true }).filter((name) => /\.\w+$/.test(name));
const pages = files.filter((name) => name.endsWith('.html'));
const scripts = files.filter((name) => name.endsWith('.js'));
for (const name of [...Object.values(manifest.icons), ...Object.values(manifest.action.default_icon), manifest.options_page, manifest.action.default_popup, manifest.background.service_worker]) {
  assert.ok(existsSync(new URL(name, root)), name);
}

// No markup is built from text, and no code comes from elsewhere.
for (const name of scripts) assert.doesNotMatch(read(name), /innerHTML|outerHTML|insertAdjacentHTML|document\.write|\beval\(|new Function/, name);
for (const name of pages) assert.doesNotMatch(read(name), /(?:src|href)="https?:/, name);

// Each shipped catalog must have the same keys and substitutions as English.
const en = JSON.parse(read('_locales/en/messages.json'));
const values = (text) => [...new Set(text.match(/\$\d+/g))].sort();
const locales = readdirSync(new URL('_locales/', root), { withFileTypes: true })
  .filter((entry) => entry.isDirectory()).map((entry) => entry.name);
assert.deepEqual(locales.sort(), ['en', 'fr', 'ru', 'uk', 'zh_CN']);
// Belarusian is a packaged override, outside the set accepted by Chrome.
locales.push('be');
for (const locale of locales) {
  const tag = locale === 'zh_CN' ? 'zh-Hans' : locale;
  assert.ok(read('options.html').includes(`value="${tag}" lang="${tag}"`), locale);
  const messages = JSON.parse(read(locale === 'be' ? 'locales/be.json' : `_locales/${locale}/messages.json`));
  assert.deepEqual(Object.keys(messages).sort(), Object.keys(en).sort(), locale);
  for (const [key, { message }] of Object.entries(messages)) {
    assert.ok(message.trim(), `${locale}: ${key}`);
    assert.deepEqual(values(message), values(en[key].message), `${locale}: ${key}`);
  }
  assert.ok(messages.description.message.length <= 132, locale);
}
const source = [...scripts, ...pages, 'manifest.json'].map(read).join('\n');
const used = new Set([...source.matchAll(/(?:\bt\(|\? |: |data-t(?:-\w+)?=|__MSG_)['"]?([a-z]\w+?)(?:['"]|__)/g)].map(([, key]) => key));
for (const action of ['add', 'play', 'temporary']) used.add(`action_${action}`);
for (const key of Object.keys(en)) assert.ok(used.has(key), `${key} is not used`);
for (const [, key] of source.matchAll(/(?:\bt\(|data-t(?:-\w+)?=)['"](\w+)['"]/g)) assert.ok(en[key], `${key} has no text`);

// The popup and worker share a language preference. Chrome still localizes
// the manifest, while a manual selection must use only bundled catalogs.
const { loadLanguage, t } = await import('./extension/i18n.js');
const { call } = await import('./extension/api.js');
let saved = '';
let browser = 'uk-UA';
globalThis.chrome = {
  storage: { local: { get: async () => ({ language: saved }) } },
  i18n: { getUILanguage: () => browser, getMessage: () => 'from Chrome' },
  runtime: { getURL: (file) => file },
  permissions: { contains: async () => true },
};
const originalFetch = globalThis.fetch;
let sent;
try {
  globalThis.fetch = async (url, options) => {
    if (url === 'http://localhost/api/v1/status') {
      sent = options.headers['Accept-Language'];
      return { ok: true, status: 204 };
    }
    return { json: async () => JSON.parse(read(url)) };
  };
  assert.equal(await loadLanguage(), '');
  assert.equal(t('settings'), 'from Chrome');
  for (const [locale, title] of [['uk', 'Налаштування'], ['be', 'Налады'], ['en', 'Settings'], ['ru', 'Настройки'], ['fr', 'Paramètres'], ['zh-Hans', '设置']]) {
    saved = locale;
    assert.equal(await loadLanguage(), locale);
    assert.equal(t('settings'), title);
    assert.ok(t('updateConfirm', '$2 & $&', 'release').includes('$2 & $&'));
    assert.ok(t('updateConfirm', 'old', 'release').includes('release'));
    await call({ server: 'http://localhost' }, '/api/v1/status');
    assert.equal(sent, locale);
  }
  saved = '../invalid';
  assert.equal(await loadLanguage(), '');
  assert.equal(t('settings'), 'from Chrome');
  browser = 'be-BY';
  await loadLanguage();
  assert.equal(t('settings'), 'Налады');
  browser = 'zh-CN';
  await loadLanguage();
  assert.equal(t('settings'), '设置');
  browser = 'zh-TW';
  await loadLanguage();
  assert.equal(t('settings'), 'from Chrome');
} finally {
  globalThis.fetch = originalFetch;
  delete globalThis.chrome;
}

console.log('browser extension: ok');
