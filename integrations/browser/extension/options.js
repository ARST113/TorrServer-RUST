import { Failure, call } from './api.js';
import { loadLanguage, t, translate } from './i18n.js';
import { COLORS, EVERY_SITE, label, load, newProfile } from './settings.js';
import { serverOrigin, sitePattern } from './torrent.js';

const $ = (id) => document.getElementById(id);
const form = $('form');
$('language').value = await loadLanguage();
translate();

let { profiles, active } = await load();
if (!profiles.length) {
  profiles = [newProfile()];
  active = profiles[0].id;
}
let shown = profiles.find((one) => one.id === active);

for (const color of COLORS) {
  const radio = Object.assign(document.createElement('input'), { type: 'radio', name: 'color', value: color });
  radio.setAttribute('aria-label', color);
  const dot = document.createElement('i');
  dot.style.setProperty('--c', color);
  const choice = document.createElement('label');
  choice.append(radio, dot);
  $('colors').append(choice);
}

function say(text, kind = '') {
  $('said').textContent = text;
  $('said').className = kind;
}

/** Save the profiles. The active one may have changed in the popup since this page opened. */
async function store() {
  const { active: now } = await chrome.storage.local.get('active');
  active = profiles.some((one) => one.id === now) ? now : profiles[0].id;
  await chrome.storage.local.set({ profiles, active });
}

/** No profile catches magnet clicks: give the access to every site back, and keep the servers'. Chrome does not ask again for what it had granted. */
async function leaveSites() {
  if (!(await chrome.permissions.contains({ origins: EVERY_SITE }))) return;
  await chrome.permissions.remove({ origins: EVERY_SITE }).catch(() => {});
  await chrome.permissions.request({ origins: profiles.map((one) => sitePattern(one.server)) }).catch(() => {});
}

/** The access/claim answers are polled this often, as the API asks. */
const CLAIM_EVERY_MS = 2000;
// How long the server holds back a second question from this device (Retry-After of access-request-waiting).
const ASK_AGAIN_MS = 10_000;
/** Bumped to drop an access request in flight: another profile shown, or Connect pressed again. */
let asking = 0;

function stopAsking() {
  asking += 1;
  $('asking').hidden = true;
  $('connect').disabled = false;
}

/**
 * Connect: ask the server for its token, so that nobody types it (docs/http-api.md). The user
 * selects Allow where Seedpipe shows the same number; the token is then saved in this profile.
 * A server without access requests (none set, or older) answers 404: its token is typed instead.
 */
async function connect() {
  const server = serverOrigin(form.server.value);
  form.server.setCustomValidity(server ? '' : t('errorAddress'));
  if (!form.server.reportValidity()) return;
  stopAsking();
  const mine = asking;
  const profile = shown;
  // Asked first: Chrome shows the prompt only straight after the click.
  if (!(await chrome.permissions.request({ origins: [sitePattern(server)] }).catch(() => false))) {
    say(t('savedNotAllowed'), 'bad');
    return;
  }
  $('connect').disabled = true;
  say(t('connecting'));
  const anonymous = { server, token: '' };
  try {
    let asked;
    for (;;) {
      try {
        asked = (await call(anonymous, '/api/v1/access/ask', { method: 'POST', json: { name: 'Browser extension' } })).data;
        break;
      } catch (error) {
        // This device's last question still waits, unanswered: ask afresh once it may, as Lampa does.
        if (error.code !== 'access-request-waiting') throw error;
        await new Promise((done) => setTimeout(done, ASK_AGAIN_MS));
        if (mine !== asking) return;
      }
    }
    if (mine !== asking) return;
    if (!asked?.secret) throw new Failure(t('errorStatus', 201));
    $('code').textContent = asked.code;
    $('asking').hidden = false;
    say('');
    for (;;) {
      await new Promise((done) => setTimeout(done, CLAIM_EVERY_MS));
      if (mine !== asking) return;
      let answer;
      try {
        answer = (await call(anonymous, '/api/v1/access/claim', { method: 'POST', json: { secret: asked.secret } })).data;
      } catch (error) {
        if (error.status === 404) throw new Failure(t('accessExpired'));
        throw error;
      }
      if (mine !== asking) return;
      if (answer?.status === 'pending') continue;
      if (answer?.status !== 'allowed' || !answer.token) throw new Failure(t('accessDenied'));
      Object.assign(profile, { server, token: answer.token });
      await store();
      stopAsking();
      if (profile === shown) {
        form.server.value = server;
        form.token.value = answer.token;
      }
      say(t('connectedToken'), 'good');
      return;
    }
  } catch (error) {
    if (mine !== asking) return;
    stopAsking();
    if (error.status === 404) {
      say(t('noAccessRequests'), 'bad');
      form.token.focus();
    } else {
      say(error.message, 'bad');
    }
  }
}

function players() {
  $('player-hint').textContent = t(form.player.value === 'system' ? 'playerSystemHint' : 'playerBrowserHint');
  $('tidy').hidden = form.player.value !== 'system';
}

function show(one) {
  stopAsking();
  shown = one;
  for (const name of ['server', 'token', 'magnet', 'player', 'category', 'name', 'color']) form.elements[name].value = one[name];
  form.tidy.checked = one.tidy;
  form.server.setCustomValidity('');
  $('remove').disabled = profiles.length < 2;
  players();
  const buttons = profiles.map((each) => {
    const button = document.createElement('button');
    button.type = 'button';
    button.setAttribute('aria-pressed', String(each === shown));
    const dot = Object.assign(document.createElement('span'), { className: 'dot' });
    dot.style.setProperty('--c', each.color);
    button.append(dot, label(each));
    button.onclick = () => {
      say('');
      show(each);
    };
    return button;
  });
  const more = Object.assign(document.createElement('button'), { type: 'button', textContent: t('addProfile') });
  more.dataset.t = 'addProfile';
  more.onclick = () => {
    say('');
    const fresh = newProfile(profiles);
    profiles.push(fresh);
    show(fresh);
  };
  $('profiles').replaceChildren(...buttons, more);
}

// Changing language must not reset unsaved profile edits or request site access.
$('language').onchange = async () => {
  const select = $('language');
  select.disabled = true;
  try {
    await chrome.storage.local.set({ language: select.value });
    await loadLanguage();
    translate();
    players();
    form.server.setCustomValidity('');
    say('');
  } finally {
    select.disabled = false;
  }
};

form.player.onchange = players;
$('connect').onclick = connect;
form.server.oninput = () => form.server.setCustomValidity('');
form.onsubmit = async (event) => {
  event.preventDefault();
  const server = serverOrigin(form.server.value);
  form.server.setCustomValidity(server ? '' : t('errorAddress'));
  if (!form.reportValidity()) return;
  const edited = shown;
  Object.assign(edited, {
    server,
    token: form.token.value.trim(),
    magnet: form.magnet.value,
    player: form.player.value,
    category: form.category.value,
    name: form.elements.name.value.trim(),
    color: form.color.value,
    tidy: form.tidy.checked,
  });
  // Asked first: Chrome shows the prompt only straight after the click.
  const granted = await chrome.permissions
    .request({
      origins: [sitePattern(server), ...(edited.magnet === 'off' ? [] : EVERY_SITE)],
      permissions: edited.player === 'system' ? ['downloads'] : [],
    })
    .catch(() => false);
  await store();
  if (granted && !profiles.some((one) => one.magnet !== 'off')) await leaveSites();
  show(edited);
  if (!granted) {
    say(t('savedNotAllowed'), 'bad');
    return;
  }
  say(t('connecting'));
  try {
    await call(edited, '/api/v1/status');
    say(edited.token ? t('savedConnected') : t('savedNoToken'), edited.token ? 'good' : 'bad');
  } catch (error) {
    say(t('savedFailed', error.message), 'bad');
  }
};
$('remove').onclick = async () => {
  if (!confirm(t('removeConfirm', label(shown)))) return;
  profiles = profiles.filter((one) => one !== shown);
  await store();
  show(profiles[0]);
  say(t('profileRemoved'));
};
show(shown);
