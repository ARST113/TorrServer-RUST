// Menus, magnet clicks and the work behind them. State lives in chrome.storage:
// Chrome stops this worker whenever it is idle.
import { Failure, addTorrent, call, hasAccess, play, playlist, prebuffered } from './api.js';
import { loadLanguage, t } from './i18n.js';
import { ACTIONS, EVERY_SITE, label, load, newProfile, profile as profileOf } from './settings.js';
import { cleanDetails, isTorrentFile, linkIn, magnetHash, normalHash, sitePattern } from './torrent.js';

const MAX_FILE = 16 * 1024 * 1024;
/** What the browser plays, as the console decides it (web_ui/views.rs, `browser_playable`). */
const BROWSER_PLAYS = /\.(mp4|m4v|webm|ogv|ogg|oga|opus|mp3|m4a|aac|flac|wav)$/i;

// ---------------------------------------------------------------- set-up

// Tokens are in storage.local: keep it from scripts that run in pages.
chrome.storage.local.setAccessLevel({ accessLevel: 'TRUSTED_CONTEXTS' });

chrome.runtime.onInstalled.addListener(async ({ reason }) => {
  if (reason === 'install' && !(await load()).profiles.length) {
    const first = newProfile();
    await chrome.storage.local.set({ profiles: [first], active: first.id });
    chrome.runtime.openOptionsPage();
  }
  await refresh();
});
chrome.runtime.onStartup.addListener(refresh);
chrome.permissions.onAdded.addListener(async () => {
  refresh();
  // "Allow and try again" in the popup, and no other grant, goes again. Here, as the prompt may close the popup.
  const { last, allowing } = await chrome.storage.session.get(['last', 'allowing']);
  if (!allowing || !last?.retry || !(await chrome.permissions.contains({ origins: last.retry.sites }))) return;
  await chrome.storage.session.remove(['last', 'allowing']);
  if (last.retry.jobs.length > 1) batch(last.retry.jobs);
  else run(last.retry.jobs[0]);
});
chrome.permissions.onRemoved.addListener(refresh);
// Register event listeners synchronously, including on a cold worker start.
let languageReady = loadLanguage();
chrome.storage.onChanged.addListener((changes, area) => {
  if (area !== 'local') return;
  if (changes.language) languageReady = languageReady.then(loadLanguage, loadLanguage);
  if (changes.language || changes.profiles || changes.active) refresh();
});

let refreshing = Promise.resolve();

/** Bring the menu, the icon and the magnet catcher in line with the settings, one run at a time. */
function refresh() {
  refreshing = refreshing.then(apply, apply);
  return refreshing;
}

async function apply() {
  await languageReady;
  const { profiles, active } = await load();
  await chrome.contextMenus.removeAll();
  const contexts = ['link', 'selection'];
  for (const action of ACTIONS) {
    chrome.contextMenus.create({ id: action, title: t(`action_${action}`), contexts });
    if (profiles.length < 2) continue;
    for (const one of profiles) {
      chrome.contextMenus.create({ id: `${action}:${one.id}`, parentId: action, title: label(one).replaceAll('&', '&&'), contexts });
    }
  }
  const current = profiles.find((one) => one.id === active);
  await chrome.action.setTitle({ title: current ? `Seedpipe: ${label(current)}` : 'Seedpipe' });
  await chrome.action.setBadgeText({ text: profiles.length > 1 ? ' ' : '' });
  if (current) await chrome.action.setBadgeBackgroundColor({ color: current.color });
  await catchMagnets(current?.magnet !== undefined && current.magnet !== 'off');
}

async function catchMagnets(wanted) {
  const on = wanted && (await chrome.permissions.contains({ origins: EVERY_SITE }));
  const registered = (await chrome.scripting.getRegisteredContentScripts({ ids: ['magnets'] })).length > 0;
  if (on === registered) return;
  if (!on) {
    await chrome.scripting.unregisterContentScripts({ ids: ['magnets'] });
    return;
  }
  await chrome.scripting.registerContentScripts([
    { id: 'magnets', js: ['catch.js'], matches: EVERY_SITE, allFrames: true, runAt: 'document_start' },
  ]);
  // Pages already open; a tab that takes no scripts is skipped.
  for (const tab of await chrome.tabs.query({ url: EVERY_SITE })) {
    chrome.scripting.executeScript({ target: { tabId: tab.id, allFrames: true }, files: ['catch.js'] }).catch(() => {});
  }
}

// ------------------------------------------------------------- what starts it

chrome.contextMenus.onClicked.addListener((info, tab) => {
  const [action, profileId] = String(info.menuItemId).split(':');
  const link = info.linkUrl ?? linkIn(info.selectionText ?? '');
  run({ action, profileId, link, tabId: tab?.id, frameId: info.frameId ?? 0 });
});

chrome.runtime.onMessage.addListener((message, sender, reply) => {
  if (sender.id !== chrome.runtime.id) return false;
  if (message.type === 'magnet') {
    profileOf().then((one) => {
      const caught = Boolean(one && one.magnet !== 'off' && magnetHash(message.link));
      reply(caught);
      if (caught) run({ action: one.magnet, profileId: one.id, link: message.link, tabId: sender.tab.id, frameId: sender.frameId, documentId: sender.documentId });
    });
    return true;
  }
  // The rest comes from the extension's own pages only.
  if (!sender.url?.startsWith(chrome.runtime.getURL(''))) return false;
  if (message.type === 'run') run(message.job).then(reply);
  else if (message.type === 'batch') batch(message.jobs).then(reply);
  else return false;
  return true;
});

async function batch(jobs) {
  await languageReady;
  // One server for all, even if the user switches profiles meanwhile.
  const profileId = (await profileOf())?.id;
  const failed = [];
  for (const [at, job] of jobs.entries()) {
    const result = await run({ profileId, ...job }, { at: at + 1, of: jobs.length });
    if (!result.ok) failed.push(result);
  }
  const text = t('batchDone', jobs.length - failed.length, jobs.length);
  const retries = failed.flatMap((one) => one.retry ?? []);
  const result = failed.length ? { ok: false, text: `${text} ${(retries.length ? failed.find((one) => one.retry) : failed[0]).text}` } : { ok: true, text };
  if (retries.length) result.retry = { sites: [...new Set(retries.flatMap((one) => one.sites))], jobs: retries.flatMap((one) => one.jobs) };
  await chrome.storage.session.set({ last: result });
  await inPage(jobs[0], 'toast', { text, note: result.retry ? t('allowInPopup') : failed[0]?.text, state: failed.length ? 'failed' : 'done' });
  return result;
}

// ---------------------------------------------------------------- the work

/**
 * Call one of page.js's functions in the job's tab; undefined where scripts
 * cannot run. `frame` means the frame of the link, and once its document is
 * known only that one: the tab may have gone on to another page.
 */
async function inPage(job, name, argument, frame = false) {
  if (job.tabId === undefined) return undefined;
  const target = { tabId: job.tabId, ...(frame && job.documentId ? { documentIds: [job.documentId] } : { frameIds: [frame ? job.frameId ?? 0 : 0] }) };
  try {
    await chrome.scripting.executeScript({ target, files: ['page.js'] });
    const [answer] = await chrome.scripting.executeScript({
      target,
      func: (called, args) => globalThis.seedpipePage[called](...args),
      args: [name, Array.isArray(argument) ? argument : [argument]],
    });
    if (frame) job.documentId ??= answer?.documentId;
    return answer?.result ?? undefined;
  } catch {
    return undefined;
  }
}

/**
 * Do `job`: {action, link, profileId?, tabId?, frameId?, documentId?, details?}.
 * The result, {ok, text, retry?}, is also kept for the popup; `retry` is
 * {sites, jobs}: jobs to do again once the user allows those sites.
 */
async function run(asked, progress) {
  await languageReady;
  const job = { ...asked };
  const say = (text, more = {}) => inPage(job, 'toast', { text: progress ? `${progress.at}/${progress.of} · ${text}` : text, ...more });
  let result;
  try {
    const profile = await profileOf(job.profileId);
    if (!profile) throw new Failure(t('errorNoProfile'));
    job.profileId = profile.id;
    if (!job.link) throw new Failure(t('errorNotTorrent'));
    result = { ok: true, text: await work(profile, job, say) };
  } catch (error) {
    result = { ok: false, text: error instanceof Failure ? error.message : t('errorUnexpected', error?.message ?? error) };
    if (error.site) result.retry = { sites: [error.site], jobs: [job] };
  }
  await chrome.storage.session.set({ last: result });
  if (!progress || !result.ok) await say(result.text, { state: result.ok ? 'done' : 'failed', note: result.retry ? t('allowInPopup') : '' });
  return result;
}

async function work(profile, job, say) {
  const temporary = job.action === 'temporary';
  await say(t('sending', label(profile)));
  // Kept on the job: a retry must not read whatever page is open by then.
  job.details ??= cleanDetails(await inPage(job, 'details', job.link, true));
  const source = await fetched(job);
  let torrent;
  try {
    torrent = await addTorrent(profile, { ...source, details: job.details, temporary }, (peers) => say(t('findingDetails'), { note: t('peersFound', peers) }));
  } catch (error) {
    // Nobody could download the file without the user's session on its site.
    if (source.site && ['torrent-fetch-failed', 'invalid-torrent'].includes(error.code) && !(await hasAccess(job.link))) {
      throw Object.assign(new Failure(t('errorDownload', new URL(job.link).hostname)), { site: source.site });
    }
    throw error;
  }
  const name = torrent.title || torrent.name;
  if (job.action === 'add') return t(torrent.created ? 'added' : 'alreadyThere', name);
  await playIt(profile, torrent, say);
  return temporary && torrent.created && !torrent.temporary ? t('playingKept', name) : t('playing', name);
}

/** What to send: a magnet or hash as it is; a web link's file, downloaded where the user is signed in. */
async function fetched(job) {
  if (magnetHash(job.link) || normalHash(job.link)) return { link: job.link };
  if (!/^https?:/i.test(job.link)) throw new Failure(t('errorNotTorrent'));
  let file = await inPage(job, 'download', [job.link, MAX_FILE], true);
  if (file?.error === 'large') throw new Failure(t('errorLarge'));
  if (file?.base64 === undefined && (await hasAccess(job.link))) {
    try {
      const response = await fetch(job.link, { credentials: 'include', signal: AbortSignal.timeout(25_000) });
      if (response.ok) file = { bytes: new Uint8Array(await response.arrayBuffer()) };
    } catch {
      // The server tries next.
    }
  }
  const bytes = file?.bytes ?? (file?.base64 !== undefined ? Uint8Array.from(atob(file.base64), (char) => char.charCodeAt(0)) : null);
  // No page could fetch it (another site's file): the server tries, as a visitor without the user's session.
  if (!bytes) return { link: job.link, site: sitePattern(job.link) };
  if (bytes.length > MAX_FILE) throw new Failure(t('errorLarge'));
  if (!isTorrentFile(bytes)) throw new Failure(t('errorNotTorrent'));
  return { file: bytes };
}

async function playIt(profile, torrent, say) {
  const hash = torrent.info_hash;
  if (profile.player === 'system' && !chrome.downloads) throw new Failure(t('errorNoDownloads'));
  const played = await play(profile, hash);
  if (profile.player === 'browser') {
    const { data: status } = await call(profile, '/api/v1/status');
    const webUi = await fetch(`${profile.server}/ui`, { credentials: 'omit', signal: AbortSignal.timeout(10_000) }).catch(() => null);
    if (!webUi || webUi.status === 404) throw new Failure(t('errorNoConsole'));
    const watch = BROWSER_PLAYS.test(played.file_name) || (status.hls && /\.mkv$/i.test(played.file_name));
    const query = `?file=${played.file_index}${torrent.file_count > 1 ? '&all=1' : ''}`;
    await chrome.tabs.create({ url: `${profile.server}/ui/torrents/${hash}${watch ? `/watch${query}` : ''}` });
    return;
  }
  await prebuffered(profile, played, (state) =>
    say(t('buffering'), { percent: state.percent, note: t('bufferingNote', (state.download_bytes_per_sec / 1e6).toFixed(1)) }),
  );
  const url = `data:audio/x-mpegurl;charset=utf-8,${encodeURIComponent(await playlist(profile, played))}`;
  const id = await chrome.downloads.download({ url, filename: 'seedpipe.m3u', conflictAction: 'overwrite' });
  if (profile.tidy) tidy(id);
}

/** Take the playlist out of the download history once it is saved. */
async function tidy(id) {
  for (let tries = 0; tries < 40; tries += 1) {
    const [item] = await chrome.downloads.search({ id });
    if (!item) return;
    if (item.state !== 'in_progress') {
      await chrome.downloads.erase({ id });
      return;
    }
    await new Promise((done) => setTimeout(done, 500));
  }
}
