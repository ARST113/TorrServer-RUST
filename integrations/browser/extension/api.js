// The Seedpipe server's REST API (docs/http-api.md).
import { language, t } from './i18n.js';
import { magnetHash, normalHash, playlistFrom, sitePattern, startFile } from './torrent.js';

/** Chrome stops a service worker whose fetch has no answer after 30 s. */
const TIMEOUT_MS = 28_000;
/** The server gives up on a magnet's metadata after 60 s. */
const METADATA_MS = 75_000;

export class Failure extends Error {
  constructor(message, { code, status } = {}) {
    super(message);
    this.code = code;
    this.status = status;
  }
}

export const hasAccess = (url) => chrome.permissions.contains({ origins: [sitePattern(url)] });

/** Call `path` on a profile's server; its JSON answer, or a Failure that says what to do. */
export async function call(profile, path, { method = 'GET', json, body, headers = {} } = {}) {
  if (!(await hasAccess(profile.server))) throw new Failure(t('errorNoAccess', profile.server), { code: 'no-access' });
  let response;
  try {
    response = await fetch(profile.server + path, {
      method,
      headers: {
        'Accept-Language': language,
        ...(profile.token && { Authorization: `Bearer ${profile.token}` }),
        ...(json && { 'Content-Type': 'application/json' }),
        ...headers,
      },
      body: json ? JSON.stringify(json) : body,
      cache: 'no-store',
      credentials: 'omit',
      signal: AbortSignal.timeout(TIMEOUT_MS),
    });
  } catch {
    throw new Failure(t('errorUnreachable', profile.server), { code: 'unreachable' });
  }
  if (response.ok) return { status: response.status, data: response.status === 204 ? null : await response.json().catch(() => null) };
  const problem = await response.json().catch(() => ({}));
  const code = /^urn:seedpipe:problem:(.+)$/.exec(problem.type)?.[1];
  let message = problem.detail || t('errorStatus', response.status);
  if (response.status === 401) message = t(profile.token ? 'errorToken' : 'errorNeedsToken');
  if (code === 'cross-site-request') message = t('errorOpenServer');
  throw new Failure(message, { code, status: response.status });
}

/**
 * Add a link, or the bytes of a .torrent file. Returns the server's summary.
 * A magnet's metadata can take a minute: short waits, retried, keep the
 * service worker alive and let `waiting` show how many peers were found.
 */
export async function addTorrent(profile, { link, file, details = {}, temporary = false }, waiting = () => {}) {
  const fields = { ...details, ...(profile.category !== 'none' && { category: profile.category }) };
  if (file) return addFile(profile, file, fields, temporary);
  const hash = magnetHash(link) ?? normalHash(link);
  const deadline = Date.now() + METADATA_MS;
  let waited = false;
  for (;;) {
    try {
      const { status, data } = await call(profile, '/api/v1/torrents', {
        method: 'POST',
        json: { link, ...fields, wait_seconds: 5, ...(temporary && { temporary }) },
      });
      // A wait of ours may have registered it between two calls.
      return { ...data, created: status === 201 || waited };
    } catch (error) {
      if (error.code !== 'torrent-unavailable' || Date.now() > deadline) throw error;
      waited = true;
      const job = hash && (await call(profile, `/api/v1/adds/${hash}`).catch(() => null));
      waiting(job?.data?.peers_found ?? 0);
      await new Promise((done) => setTimeout(done, 500));
    }
  }
}

async function addFile(profile, file, fields, temporary) {
  const send = async (extra) => {
    const form = new FormData();
    for (const [name, value] of Object.entries({ ...fields, ...extra })) form.set(name, value);
    form.set('torrent', new Blob([file], { type: 'application/x-bittorrent' }), 'upload.torrent');
    const { status, data } = await call(profile, '/api/v1/torrents', { method: 'POST', body: form });
    return { ...data, created: status === 201 };
  };
  if (!temporary) return send({});
  try {
    return await send({ temporary: 'true' });
  } catch (error) {
    // Servers before 1.4 refuse the field: the torrent is kept there.
    if (error.code !== 'invalid-torrent') throw error;
    return send({});
  }
}

/** Signed links for where a registered torrent is best started (`startFile`), with that file's prebuffer running. */
export async function play(profile, infoHash) {
  const files = (await call(profile, `/api/v1/torrents/${infoHash}/files`)).data;
  const { data } = await call(profile, '/api/v1/play', {
    method: 'POST',
    json: { link: infoHash, file: startFile(files), wait_seconds: 20 },
  });
  return data;
}

/** The playlist from the played file and its resume position on, as text: a player starts with its first entry. */
export async function playlist(profile, played) {
  const { pathname, search } = new URL(played.playlist, profile.server);
  const response = await fetch(profile.server + pathname + search, { credentials: 'omit', cache: 'no-store', signal: AbortSignal.timeout(TIMEOUT_MS) }).catch(() => null);
  if (!response?.ok) throw new Failure(t('errorStatus', response?.status ?? '-'));
  return playlistFrom(await response.text(), played.info_hash, played.file_index, played.resume_position_ms);
}

/** Wait until the prebuffer is ready; a slow swarm plays after 90 s as it is. */
export async function prebuffered(profile, played, progress) {
  const path = `/api/v1/torrents/${played.info_hash}/files/${played.file_index}/prebuffer`;
  const deadline = Date.now() + 90_000;
  let state = played.prebuffer;
  while (state && !state.ready && Date.now() < deadline) {
    progress(state);
    await new Promise((done) => setTimeout(done, 1000));
    state = (await call(profile, path).catch(() => null))?.data;
  }
}
