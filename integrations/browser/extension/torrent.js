// What a link or a file is. No browser API here, so test.js runs it in Node.

const BASE32 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567';

/** A v1 info hash as 40 lowercase hex digits, from hex or base32; null if it is neither. */
export function normalHash(text) {
  if (/^[0-9a-f]{40}$/i.test(text)) return text.toLowerCase();
  if (!/^[a-z2-7]{32}$/i.test(text)) return null;
  let bits = 0;
  let value = 0;
  let hex = '';
  for (const char of text.toUpperCase()) {
    value = (value << 5) | BASE32.indexOf(char);
    bits += 5;
    while (bits >= 4) {
      bits -= 4;
      hex += ((value >> bits) & 15).toString(16);
    }
    value &= (1 << bits) - 1;
  }
  return hex;
}

/** The info hash a magnet link names, or null. */
export function magnetHash(link) {
  if (!/^magnet:\?/i.test(link)) return null;
  for (const topic of new URLSearchParams(link.slice(link.indexOf('?') + 1)).getAll('xt')) {
    const found = /^urn:btih:(.+)$/i.exec(topic);
    const hash = found && normalHash(found[1]);
    if (hash) return hash;
  }
  return null;
}

/** A magnet link or a bare hex info hash in selected or pasted text, or an http(s) link that is all of it. */
export function linkIn(text) {
  const magnet = /magnet:\?[^\s"'<>]+/i.exec(text)?.[0];
  if (magnet && magnetHash(magnet)) return magnet;
  const hash = /(?:^|[^0-9a-z])([0-9a-f]{40})(?![0-9a-z])/i.exec(text)?.[1];
  const whole = text.trim();
  if (/^https?:\/\/\S+$/i.test(whole)) return whole;
  return hash ? hash.toLowerCase() : null;
}

/** Whether `bytes` look like a .torrent file: a bencoded dictionary with an `info` one. */
export function isTorrentFile(bytes) {
  if (bytes[0] !== 0x64) return false;
  const marker = [0x34, 0x3a, 0x69, 0x6e, 0x66, 0x6f, 0x64]; // "4:infod"
  let at = bytes.indexOf(marker[0]);
  while (at >= 0) {
    if (marker.every((byte, i) => bytes[at + i] === byte)) return true;
    at = bytes.indexOf(marker[0], at + 1);
  }
  return false;
}

/** The match pattern that covers a URL's site, as a host permission names it. */
export function sitePattern(url) {
  const { protocol, hostname } = new URL(url);
  return `${protocol}//${hostname}/*`;
}

/** A server address as typed, as an origin; null when it is not one. */
export function serverOrigin(typed) {
  const text = typed.trim();
  try {
    const url = new URL(/^[a-z][a-z0-9+.-]*:\/\//i.test(text) ? text : `http://${text}`);
    return /^https?:$/.test(url.protocol) && url.hostname && !url.username && !url.password ? url.origin : null;
  } catch {
    return null;
  }
}

function webUrl(value) {
  try {
    const url = new URL(value);
    url.hash = '';
    return /^https?:$/.test(url.protocol) && !url.username && !url.password && url.href.length <= 2048 ? url.href : null;
  } catch {
    return null;
  }
}

/** Page details cut to what the server accepts: one bad field must not refuse the torrent. */
export function cleanDetails({ title, poster_url, description_url } = {}) {
  const clean = {};
  let name = String(title ?? '').replace(/[\p{Cc}\s]+/gu, ' ').trim();
  const encoder = new TextEncoder();
  if (encoder.encode(name).length > 512) {
    const cut = encoder.encode(name).subarray(0, 512);
    name = new TextDecoder().decode(cut).replace(/\uFFFD+$/, '').trim();
  }
  if (name) clean.title = name;
  const poster = webUrl(poster_url);
  if (poster) clean.poster_url = poster;
  const page = webUrl(description_url);
  if (page) clean.description_url = page;
  return clean;
}

const VIDEO = /\.(mkv|mp4|m4v|webm|avi|mov|ts|m2ts|mpe?g|wmv|ogv)$/i;
const pathOf = (file) => file.path.join('/');

/**
 * The file to start with: the video stopped part-way last, else the first
 * unwatched one in episode order, leaving out samples and extras (under a third
 * of the largest). Undefined leaves the choice to the server.
 */
export function startFile(files) {
  const videos = files.filter((file) => VIDEO.test(pathOf(file)));
  const stopped = videos.filter((file) => file.resume_at && !file.watched).sort((a, b) => b.resume_at - a.resume_at);
  if (stopped.length) return stopped[0].index;
  const largest = Math.max(...videos.map((file) => file.bytes));
  const episodes = videos.filter((file) => file.bytes * 3 >= largest).sort((a, b) => pathOf(a).localeCompare(pathOf(b), undefined, { numeric: true }));
  return (episodes.find((file) => !file.watched) ?? episodes[0])?.index;
}

/**
 * An M3U playlist without the entries before file `index`, which starts at
 * `resumeMs`; whole when that file is not in it. The start is VLC's option:
 * other players skip the line and start that file from the beginning.
 */
export function playlistFrom(text, infoHash, index, resumeMs = 0) {
  const lines = text.split(/\r?\n/);
  const isEntry = (line) => line && !line.startsWith('#');
  const at = lines.findIndex((line) => isEntry(line) && new RegExp(`/stream/${infoHash}/${index}(?:[?/.]|$)`).test(line));
  if (at < 0) return text;
  const start = Math.floor(resumeMs / 1000);
  const before = lines.slice(0, at).findLastIndex(isEntry);
  const head = before < 0 ? lines.slice(0, at) : ['#EXTM3U', ...lines.slice(before + 1, at)];
  return [...head, ...(start > 0 ? [`#EXTVLCOPT:start-time=${start}`] : []), ...lines.slice(at)].join('\n');
}

/**
 * Watched marks and positions to carry from an old release's files to a new
 * one's, by path, else by a name only one file has. A new file's own progress
 * stays. `lost` names the files whose progress has nowhere to go.
 */
export function carriedMarks(before, after) {
  const base = (file) => file.path[file.path.length - 1];
  const byPath = new Map(after.map((file) => [pathOf(file), file]));
  const only = (files, name) => {
    const same = files.filter((file) => base(file) === name);
    return same.length === 1 ? same[0] : null;
  };
  const marks = [];
  const lost = [];
  for (const file of before) {
    const stopped = file.resume_offset !== undefined || file.resume_position_ms !== undefined;
    if (!file.watched && !stopped) continue;
    const target = byPath.get(pathOf(file)) ?? (only(before, base(file)) && only(after, base(file)));
    if (target && (target.watched || (!file.watched && target.resume_offset !== undefined))) continue;
    if (!target || (!file.watched && file.resume_position_ms === undefined)) lost.push(base(file));
    else if (file.watched) marks.push({ index: target.index, watched: true });
    else marks.push({ index: target.index, position_ms: file.resume_position_ms, duration_ms: file.resume_duration_ms ?? file.duration_ms });
  }
  return { marks, lost };
}
