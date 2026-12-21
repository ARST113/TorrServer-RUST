// Torrents whose page now offers another release: a series that got an episode.
import { addTorrent, call } from './api.js';
import { loadLanguage, t, translate } from './i18n.js';
import { label, profile as profileOf } from './settings.js';
import { carriedMarks, cleanDetails, magnetHash, sitePattern } from './torrent.js';

const $ = (id) => document.getElementById(id);
/** Pages asked at once, over all sites. Trackers answer bursts with errors. */
const AT_ONCE = 3;
await loadLanguage();
translate();

const profile = await profileOf();
const rows = [];

function setRow(row, text, kind = 'dim') {
  row.said.textContent = text;
  row.said.className = kind;
}

/** The page as a document, in the charset it says it has. */
async function pageOf(url) {
  const response = await fetch(url, { credentials: 'include', cache: 'no-store', signal: AbortSignal.timeout(20_000) });
  if (!response.ok) throw new Error(t('errorStatus', response.status));
  const bytes = await response.arrayBuffer();
  const named = /charset=["']?([\w-]+)/i;
  const charset = named.exec(response.headers.get('content-type'))?.[1] ?? named.exec(new TextDecoder('latin1').decode(bytes.slice(0, 2048)))?.[1];
  let decoder;
  try {
    decoder = new TextDecoder(charset);
  } catch {
    decoder = new TextDecoder();
  }
  return new DOMParser().parseFromString(decoder.decode(bytes), 'text/html');
}

async function check(row) {
  row.update.hidden = true;
  row.magnet = null;
  setRow(row, t('checking'));
  try {
    const doc = await pageOf(row.torrent.description_url);
    const offered = new Map(globalThis.seedpipePage.magnets(doc).map((link) => [magnetHash(link), link]).filter(([hash]) => hash));
    if (offered.has(row.torrent.info_hash)) return setRow(row, t('upToDate'), 'good');
    if (offered.size !== 1) return setRow(row, t(offered.size ? 'manyMagnets' : 'noMagnet'));
    [row.magnet] = offered.values();
    const { title } = globalThis.seedpipePage.details(row.magnet, doc, row.torrent.description_url, row.torrent.description_url);
    row.title = cleanDetails({ title }).title;
    row.update.hidden = false;
    return setRow(row, t('updateFound', row.title ?? ''), 'good');
  } catch (error) {
    return setRow(row, t('pageFailed', error.name === 'Error' ? error.message : ''), 'bad');
  }
}

/** Add the new release, carry the marks over, then remove the old one: a failure leaves the old torrent in place. */
async function update(row) {
  const { torrent } = row;
  row.update.disabled = true;
  setRow(row, t('updating'));
  const filesOf = async (hash) => (await call(profile, `/api/v1/torrents/${hash}/files`)).data;
  try {
    const { title, original_title, poster_url, description_url, category } = torrent;
    const details = Object.fromEntries(Object.entries({ title: row.title ?? title, original_title, poster_url, description_url }).filter(([, value]) => value));
    const added = await addTorrent({ ...profile, category }, { link: row.magnet, details }, (peers) => setRow(row, `${t('findingDetails')} ${t('peersFound', peers)}`));
    const { marks, lost } = carriedMarks(await filesOf(torrent.info_hash), await filesOf(added.info_hash));
    for (const mark of marks) {
      const file = `/api/v1/torrents/${added.info_hash}/files/${mark.index}`;
      if (mark.watched) await call(profile, `${file}/watched`, { method: 'PUT' });
      else await call(profile, `${file}/resume`, { method: 'PUT', json: { position_ms: mark.position_ms, duration_ms: mark.duration_ms } });
    }
    if (lost.length && !confirm(t('updateLoses', added.title || added.name, lost.join(', ')))) {
      row.update.hidden = true;
      row.magnet = null;
      setRow(row, t('updatedBoth'), 'good');
      return;
    }
    await call(profile, `/api/v1/torrents/${torrent.info_hash}`, { method: 'DELETE' });
    row.torrent = added;
    row.name.textContent = added.title || added.name;
    row.update.hidden = true;
    row.magnet = null;
    setRow(row, t('updated'), 'good');
  } catch (error) {
    setRow(row, t('updateFailed', error.message), 'bad');
  } finally {
    row.update.disabled = false;
  }
}

async function each(todo, work) {
  const queue = [...todo];
  await Promise.all(
    Array.from({ length: AT_ONCE }, async () => {
      while (queue.length) await work(queue.shift());
    }),
  );
}

const ready = () => rows.filter((row) => row.magnet);
const showAll = () => {
  $('all').hidden = ready().length < 2;
};

$('check').onclick = async () => {
  const origins = [...new Set(rows.map((row) => sitePattern(row.torrent.description_url)))];
  if (!(await chrome.permissions.request({ origins }).catch(() => false))) {
    $('said').textContent = t('updatesNotAllowed');
    return;
  }
  $('check').disabled = true;
  $('said').textContent = t('checking');
  await each(rows, check);
  $('said').textContent = t('updatesFound', ready().length);
  $('check').disabled = false;
  showAll();
};
$('all').onclick = async () => {
  if (!confirm(t('updateAllConfirm', ready().length))) return;
  $('all').disabled = true;
  for (const row of ready()) await update(row);
  $('all').disabled = false;
  showAll();
};

try {
  const { data } = await call(profile, '/api/v1/torrents?sort=added&order=desc');
  for (const torrent of data.filter((one) => /^https?:/.test(one.description_url ?? '') && !one.temporary)) {
    const row = { torrent };
    row.name = Object.assign(document.createElement('div'), { className: 'name', textContent: torrent.title || torrent.name });
    row.said = document.createElement('div');
    const site = Object.assign(document.createElement('a'), { href: torrent.description_url, target: '_blank', rel: 'noreferrer', textContent: new URL(torrent.description_url).host });
    row.update = Object.assign(document.createElement('button'), { hidden: true, textContent: t('update') });
    row.update.onclick = async () => {
      if (confirm(t('updateConfirm', torrent.title || torrent.name, row.title ?? (torrent.title || torrent.name)))) await update(row);
      showAll();
    };
    setRow(row, '');
    const text = Object.assign(document.createElement('div'), { className: 'grow' });
    text.append(row.name, site, row.said);
    const item = document.createElement('li');
    item.append(text, row.update);
    $('list').append(item);
    rows.push(row);
  }
  $('said').textContent = rows.length ? label(profile) : t('updatesNone');
  $('check').disabled = !rows.length;
} catch (error) {
  $('said').textContent = error.message;
  $('said').className = 'bad';
}
