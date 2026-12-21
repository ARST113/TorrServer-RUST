# Seedpipe for Chrome

**Install and set up:** [English](../../docs/browser-extension.md) ·
[Русский](../../docs/browser-extension.ru.md)

A Chrome extension (Manifest V3) that sends magnet links and `.torrent` files
to a seedpipe server, using only seedpipe's own `/api/v1`.

## Development

How to publish it is in [STORE.md](STORE.md).

Plain JavaScript modules: no packages, no bundler, nothing minified. To try a
change, open `chrome://extensions`, turn on **Developer mode**, choose **Load
unpacked** and pick `integrations/browser/extension`.

| File | What it does |
|---|---|
| `background.js` | Menus, magnet clicks, and the work: download, add, play |
| `api.js` | The server's API, and what each failure means to the user |
| `torrent.js` | What a link or file is; no browser API, tested in Node |
| `page.js` | Runs in a page after the user acts: details, downloads, the notice |
| `catch.js` | Registered on every site only while a profile catches magnet clicks |
| `popup.*`, `options.*`, `updates.*` | The extension's own pages |

Rules to keep:

- Pages are hostile. Text reaches a page or an extension page only through
  `textContent`, and a magnet click counts only when a person made it.
- No site list. Titles, posters and updates come from what any page offers.
- Ask for a permission when the feature that needs it is turned on. The token
  stays in `storage.local`, which page scripts cannot read.
- `pack.sh` sets the version from `Cargo.toml`; the one in `manifest.json` only
  marks a copy loaded from the source.

`node integrations/browser/test.js` checks links, addresses, marks, the
manifest and all language catalogs. Chrome handles the native catalogs under
`_locales/`. The extension also loads Belarusian from `locales/be.json`
because Chrome does not list it as a native extension locale. `integrations/browser/pack.sh` writes the ZIP that
each release attaches.
