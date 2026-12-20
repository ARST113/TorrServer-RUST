// Profiles: each is one server with its own token and choices. Kept in
// storage.local (never synced: it holds tokens), closed to content scripts.

export const ACTIONS = ['add', 'play', 'temporary'];
export const EVERY_SITE = ['http://*/*', 'https://*/*'];
export const COLORS = ['#db4025', '#1f7ae0', '#2e9d5b', '#8b5cf6', '#c27803', '#0e8f9e'];

export function newProfile(profiles = []) {
  return {
    id: crypto.randomUUID(),
    name: '',
    color: COLORS[profiles.length % COLORS.length],
    server: 'http://127.0.0.1:7373',
    token: '',
    category: 'none',
    magnet: 'off',
    player: 'browser',
    tidy: false,
  };
}

export async function load() {
  const { profiles = [], active } = await chrome.storage.local.get(['profiles', 'active']);
  return { profiles, active: profiles.some((profile) => profile.id === active) ? active : profiles[0]?.id };
}

export async function profile(id) {
  const { profiles, active } = await load();
  return profiles.find((one) => one.id === (id ?? active));
}

/** A profile's name as shown: its own, else its server's host. */
export const label = (one) => one.name || new URL(one.server).host;
