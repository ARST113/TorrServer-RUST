# Publishing to the Chrome Web Store

Optional, and not done yet: each GitHub release attaches the extension as
`seedpipe-browser-X.Y.Z.zip`, which users load unpacked. The store would add
one-click installs and automatic updates. Its copy has another extension ID, so
users who move to it enter their settings again.

## Once

1. Register at the [developer dashboard](https://chrome.google.com/webstore/devconsole)
   with a Google account that has 2-Step Verification: accept the agreement and
   pay the one-time fee. The account's email address cannot be changed later.
2. Set and verify the contact email, and say whether you are a trader.

## First version

1. Upload a release's `seedpipe-browser-X.Y.Z.zip` with **Add new item**.
   The publishing API cannot create an item.
2. Fill in the tabs from the texts below. Screenshots are 1280x800 or 640x400
   (one to five), the small promo tile 440x280.
3. On **Distribution**, choose **Unlisted** for a first round with testers.
4. **Submit for review**. It usually takes a few days, sometimes weeks; a new
   developer and access to all sites make it longer.

For an update, upload a later stable release's ZIP.

## Store listing

**Category:** Tools. **Languages:** English, Russian, Ukrainian, Belarusian, French and Simplified Chinese.

Show only freely licensed films (such as Blender's) in screenshots, never a
torrent site or a commercial title: the store forbids promoting unauthorized
access to copyrighted media.

> Send magnet links and .torrent files from any page to the Seedpipe server you run yourself, on this computer, a NAS or an Android TV box.
>
> • Right-click a link: add it, add and play, or play without keeping it
> • Optionally, a click on a magnet link does what you choose
> • Add several torrents of a page at once, or paste a link or info hash
> • Play in the browser or in your media player
> • Titles and posters come along from the page
> • Find new releases of torrents you added, and keep what you watched
> • Profiles for several servers
>
> You need a running Seedpipe server: https://github.com/lieranderl/seedpipe. The extension has no search and no catalog, contains no content, and sends nothing to its developers. Only use it with content you have the right to access.

## Privacy tab

**Single purpose:** Send torrent links the user chooses to the user's own Seedpipe server, and play them from it.

| Permission | Justification |
|---|---|
| `contextMenus` | The commands on a link or selected text. |
| `activeTab` | Reads the title, poster and torrent links of the page where the user runs a command or opens the popup. |
| `scripting` | Runs that reading and shows the result on the page; registers the magnet click handler when the user turns it on. |
| `storage` | Keeps the server profiles and the chosen extension language on this computer. |
| `downloads` (optional) | Saves the playlist that opens in the user's media player. Asked for only when the user chooses the system player. |
| Host access (optional) | The address of the user's server, which can be any address; a site whose `.torrent` file needs the user's session; the pages checked for new releases. All sites only when the user turns on magnet clicks, as a magnet link can be on any page. |

**Remote code:** No.

**Data use:** Authentication information (the token of the user's server) and
website content with the page's address (title, poster address and link of a
torrent the user adds). They go only to the server the user entered. Certify
the three Limited Use statements.

**Privacy policy:** https://github.com/lieranderl/seedpipe/blob/main/PRIVACY.md#the-browser-extension

**Test instructions:** A reviewer needs a server. Give these steps:
`docker run -p 7373:7373 -e SEEDPIPE_TOKEN=review-token ghcr.io/lieranderl/seedpipe serve --no-upnp --web-ui`,
then enter `http://127.0.0.1:7373` and `review-token` in the settings, and sign
in to the console at `http://127.0.0.1:7373/ui` once with the same token.
