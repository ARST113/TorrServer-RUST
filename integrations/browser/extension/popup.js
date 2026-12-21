import { call } from './api.js';
import { loadLanguage, t, translate } from './i18n.js';
import { label, load } from './settings.js';
import { linkIn } from './torrent.js';

const $ = (id) => document.getElementById(id);
await loadLanguage();
translate();

const { profiles, active } = await load();
const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
const current = () => profiles.find((one) => one.id === $('profile').value);

if (!profiles.length) {
  chrome.runtime.openOptionsPage();
  window.close();
}
for (const one of profiles) $('profile').add(new Option(label(one), one.id, false, one.id === active));

async function showStatus() {
  const one = current();
  if (!one) return;
  $('status').className = 'dim';
  $('status').textContent = t('connecting');
  try {
    await call(one, '/api/v1/status');
    if (one !== current()) return;
    $('status').className = 'good';
    $('status').textContent = t('connected');
  } catch (error) {
    if (one !== current()) return;
    $('status').className = 'bad';
    $('status').textContent = error.message;
  }
}

async function showLast() {
  const { last } = await chrome.storage.session.get('last');
  $('last').hidden = !last;
  if (!last) return;
  $('last-text').textContent = last.text;
  $('last-text').className = last.ok ? '' : 'bad';
  $('allow').hidden = !last.retry;
  if (!last.retry) return;
  $('allow').textContent = t('allowAndRetry', last.retry.sites.map((site) => new URL(site.slice(0, -1)).hostname).join(', '));
  // The worker goes again when the permission arrives: the prompt may close
  // this popup. Not awaited, or the click would no longer count for the prompt.
  $('allow').onclick = async () => {
    chrome.storage.session.set({ allowing: true });
    const allowed = await chrome.permissions.request({ origins: last.retry.sites }).catch(() => false);
    if (!allowed) chrome.storage.session.remove('allowing');
  };
}

async function send(message) {
  $('last').hidden = false;
  $('last-text').className = '';
  $('last-text').textContent = t('sending', label(current()));
  $('allow').hidden = true;
  await chrome.runtime.sendMessage(message);
  // The same result twice changes nothing in storage, so no event says so.
  showLast();
}

$('profile').onchange = async () => {
  await chrome.storage.local.set({ active: $('profile').value });
  showStatus();
};
$('console').onclick = () => chrome.tabs.create({ url: `${current().server}/ui` });
$('options').onclick = () => chrome.runtime.openOptionsPage();
$('updates').onclick = () => chrome.tabs.create({ url: chrome.runtime.getURL('updates.html') });
$('paste').onsubmit = (event) => {
  event.preventDefault();
  const link = linkIn($('link').value);
  $('link').setCustomValidity(link ? '' : t('errorNotTorrent'));
  // Not from this page: no details of it, and nothing shown on it.
  if ($('link').reportValidity()) send({ type: 'run', job: { action: 'add', link, details: {}, profileId: current().id } });
};
$('link').oninput = () => $('link').setCustomValidity('');
chrome.storage.session.onChanged.addListener(showLast);

async function showLinks() {
  const target = { tabId: tab.id };
  await chrome.scripting.executeScript({ target, files: ['page.js'] });
  const [{ result: found, documentId }] = await chrome.scripting.executeScript({ target, func: () => globalThis.seedpipePage.links() });
  if (!found?.length) return;
  $('page').hidden = false;
  $('page-title').textContent = t('linksOnPage', found.length);
  for (const { link, name } of found) {
    const box = Object.assign(document.createElement('input'), { type: 'checkbox', value: link });
    const text = Object.assign(document.createElement('span'), { className: 'name', textContent: name });
    const row = document.createElement('label');
    row.append(box, text);
    const item = document.createElement('li');
    item.append(row);
    $('links').append(item);
  }
  const boxes = [...$('links').querySelectorAll('input')];
  const chosen = () => boxes.filter((box) => box.checked);
  const changed = () => {
    $('add-links').disabled = !chosen().length;
  };
  $('links').onchange = changed;
  $('all').onclick = () => {
    const on = chosen().length < boxes.length;
    for (const box of boxes) box.checked = on;
    changed();
  };
  $('add-links').onclick = () => send({ type: 'batch', jobs: chosen().map((box) => ({ action: 'add', link: box.value, tabId: tab.id, documentId, profileId: current().id })) });
  changed();
}

showStatus();
showLast();
// Chrome's own pages and the store take no scripts.
showLinks().catch(() => {});
