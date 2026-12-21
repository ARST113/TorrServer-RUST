# Browser extension

**English** · [Русский](browser-extension.ru.md)

The Seedpipe extension for Chrome sends magnet links and `.torrent` files from any page to your seedpipe server and plays them. It needs Chrome 140 or newer; other Chromium browsers have not been tested.

The extension follows Chrome by default. In **Settings → Extension language**, choose English, Russian, Ukrainian, Belarusian, French or Simplified Chinese. The choice applies to every profile in this browser. The web console has its own language menu.

You need a seedpipe server with a token, and about five minutes.

## 1. Start the server with a token

Without a token, seedpipe takes no changes from a browser. Choose your own and keep it: in step 3 the extension asks the server for it, or you type it.

- **This computer:**

  ```bash
  SEEDPIPE_TOKEN=your-token seedpipe serve --web-ui
  ```

  The address is `http://127.0.0.1:7373`.
- **Another computer or a NAS:** let your network reach it.

  ```bash
  SEEDPIPE_TOKEN=your-token seedpipe serve --web-ui --lan-control --listen 0.0.0.0:7373
  ```

  seedpipe prints the address when it starts, such as `http://192.168.1.50:7373`.
- **The Android TV app:** turn on **Settings > Phone and service > Control from network**. The **Phone** screen shows the address and the token.

`--cors-origin` and **Web apps** are not needed. Over plain HTTP the token travels unencrypted, so use it only on a network you trust.

## 2. Add the extension to Chrome

1. Download `seedpipe-browser-X.Y.Z.zip` from the [latest release](https://github.com/lieranderl/seedpipe/releases/latest) and unpack it into a folder you will keep: Chrome runs the extension from there. Releases up to 1.3.0 do not have the ZIP; take the folder `integrations/browser/extension` of the repository instead.
2. Open `chrome://extensions` and turn on **Developer mode** at the top right.
3. Choose **Load unpacked** and pick the folder with `manifest.json` in it. The extension's settings open in a new tab.
4. To keep the icon in sight, choose the puzzle icon in Chrome's toolbar and pin **Seedpipe**.

## 3. Connect it to the server

1. In the extension's settings, enter **Server address** from step 1. To open the settings later, choose the Seedpipe icon, then **Settings**.
2. Press **Connect** next to **Management token** and allow Chrome's request for access to the server. The settings show a two-digit number: select **Allow** where Seedpipe shows the same number, in the TV app or the web console, or run `seedpipe access NUMBER`. You should see **Connected. The token is saved.** A server that takes no access requests (an older one) says so: type the token from step 1 instead and press **Save and check**.
   Then set the other choices and press **Save and check**. You should see **Saved. The server is connected.**
3. To watch in the browser, open the server's address with `/ui` at the end, such as `http://127.0.0.1:7373/ui`, and sign in with the same token. To use VLC or another player instead, set **Play in** to the system player and save.
4. Try it: right-click a magnet link and choose **Add and play**. [WebTorrent's free torrents](https://webtorrent.io/free-torrents) has films anyone may share.

## Update or remove

Chrome does not update the extension by itself. Replace the files in the same folder with a newer ZIP's, then press **Reload** on the extension's card in `chrome://extensions`. Your settings belong to the folder: from another folder the extension starts with none.

**Remove** on the same card deletes the extension and its settings. Torrents stay on the server.

## Use

Right-click a magnet link, a link to a `.torrent` file, or a selected magnet link or info hash:

| Command | What happens |
|---|---|
| **Add to Seedpipe** | The torrent goes to the library. |
| **Add and play** | It is added and opens where you stopped, else at the episode after the last one you watched, else at the first episode or the film: the server picks it as the TV app and the web console do. In the system player, VLC continues from the saved time; other players may start that file from the beginning. |
| **Play without keeping** | It plays, and seedpipe removes it 5 minutes after nothing streams it. Servers up to 1.3 keep it. |

- **Magnet clicks.** In the settings, choose what a click on a magnet link does. Chrome then asks for access to all sites. Hold Ctrl or Cmd to skip it for one click. With it off in every profile, the extension gives that access back.
- **The browser or your player.** Playing opens the web console (`--web-ui`; sign in there once), or downloads a playlist for your media player. For the player, choose **Always open files of this type** for the first `seedpipe.m3u` in Chrome's downloads.
- **Files that need a sign-in.** `.torrent` files are downloaded with your session on that site. If the file is on another address, the popup offers to allow that site and try again.
- **Titles and posters** come from the page when it is about one torrent. On a list of torrents, seedpipe uses the torrent's own name.
- **The popup** shows whether the server answers, adds a pasted link, and lists the page's magnet and `.torrent` links so you can add several at once.
- **Profiles** hold separate servers, tokens, categories and choices. With more than one, each command has a submenu, and the icon shows the active profile's colour.

## New releases

**Check for new releases** in the popup opens the page each torrent was added from and compares its magnet link. This works when the page has exactly one magnet link. **Update** adds the new release, carries over watched marks and positions by file name, and only then removes the old torrent. If some progress has no file to go to, it asks before removing anything. The new torrent takes the page's title.

## When something fails

| Message | What to do |
|---|---|
| Nothing answers | Check the address and that seedpipe is running. |
| The server refused the token | Copy the token again, or press **Connect**. |
| Access was not allowed in Seedpipe | Press **Connect** again, and select **Allow** only where Seedpipe shows the same number. |
| Nobody allowed access in Seedpipe in time | A request waits five minutes. Press **Connect** again. |
| This server takes no access requests | Type its token. |
| This server runs without a token | Start it with `SEEDPIPE_TOKEN`. |
| This server has no web console | Start it with `--web-ui`, or choose the system player. |

What the extension stores and sends is in the [privacy policy](../PRIVACY.md#the-browser-extension).
