# TorrCatalog integration: ordinary URL and login/password

This is an integration note, **not an edit to a deployed catalogue**.

The connected Lampa source has one exported `Torserver` singleton. `files` uses the ordinary Basic-authenticated API request, while `toPlayUrl` is used by the HTML player, Android bridge, external desktop and Apple/WebOS launchers. The tiny [lampa-simple-basic.js](lampa-simple-basic.js) bridge can be bundled once with the catalogue/integration JavaScript. No credential or new setting belongs in that script. It discovers Seedpipe from a valid, relative `play_url` in the file list and leaves other TorrServers alone. Keep the existing Lampa auth toggle and input fields. If an external integration launches a whole playlist or subtitles **without** calling Torserver.toPlayUrl for those URLs, route those URLs through the same function at launch (not by logging/persisting signed links or changing Basic credentials).

The user's previous catalogue's test entry had no login, and `applyServer` inferred auth solely from `!!server.login` and cleared the global login/password fields. For that one test entry, use a marker such as `manualBasic: true`, preserve the normal root HTTPS URL, and never put actual credentials in the shared script. The following focused adjustment describes the mapping, not a replacement for the catalogue:

```js
// Test entry: ordinary externally published HTTPS origin.
test_germ: {name: 'Тест Герм', url: TEST_GERM_BASE, manualBasic: true}

// In applyServer(), BEFORE overwriting any of the current Torserver fields:
var sameManualEntry = !!server.manualBasic &&
    Lampa.Storage.get('torrserver_catalog') === key &&
    Lampa.Storage.get('torrserver_url') === url;
var hasAuth = !!server.manualBasic || !!server.login;

// Keep the existing URL / internal client / use-link assignments.
// Preserve existing auth logic for the other entries.
Lampa.Storage.set('torrserver_auth', hasAuth, true);
if (server.manualBasic) {
    // Don't carry passwords from a different server into this endpoint.
    // On subsequent startup with the same selected endpoint, retain the
    // ordinary login/password the user already entered in Lampa.
    if (!sameManualEntry) {
        Lampa.Storage.set('torrserver_login', '', true);
        Lampa.Storage.set('torrserver_password', '', true);
    }
} else {
    Lampa.Storage.set('torrserver_login', hasAuth ? server.login : '', true);
    Lampa.Storage.set('torrserver_password', password, true);
}
```

With a catalogue that has only one shared credential slot, changing servers may require re-entry of a manually entered password on return; don't silently reuse another server's credential. Ordinary Lampa URL + Basic settings, without the catalogue overriding them, also work. Per-server credential storage, if needed, belongs in the existing device/profile settings, not public catalogue code.

Keep other catalogue entries and the native Seedpipe API unchanged. Verify the actual installed device after enabling the bridge, including optional preload, seek, switching to another server, and returning from an external player. Device firmware and external player support differ. No physical device or current production deployment was changed as part of this branch.

Verification commands:
```sh
node --test compat/tests/lampa-simple-basic.test.cjs
LAMPA_TORSERVER_SOURCE=/path/to/lampa/src/interaction/torserver.js \
  node --test compat/tests/lampa-simple-basic*.test.cjs
cargo test --locked -p seedpipe-httpd --all-features --no-fail-fast
```

The optional source-contract test executes the real stock Torserver functions from the provided checkout using an HTTP request fixture. Verified source snapshot SHA-256 `7b81adb00e07872532dc8f19510b97f0e953181bf4d8f2c135c4e69bbd979be7` from the connected Lampa source on 2026-12-24. This is a contract test, not a physical TV playback claim.
