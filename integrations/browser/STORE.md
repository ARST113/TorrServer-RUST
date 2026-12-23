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
2. Fill in the tabs from the texts below. The screenshots (one to five, 1280x800
   or 640x400) and the small promo tile (440x280) are in [store](store).
3. On **Distribution**, choose **Unlisted** for a first round with testers.
4. **Submit for review**. It usually takes a few days, sometimes weeks; a new
   developer and access to all sites make it longer.

For an update, upload a later stable release's ZIP.

## Store listing

**Category:** Tools. **Languages:** English, Russian, Ukrainian, Belarusian, French and Simplified Chinese.

Show only freely licensed films (such as Blender's) in screenshots, never a
torrent site or a commercial title: the store forbids promoting unauthorized
access to copyrighted media.

### English

```text
Send magnet links and .torrent files from any page to the Seedpipe server you run yourself, on this computer, a NAS or an Android TV box.

• Right-click a link: add it, add and play, or play without keeping it
• Optionally, a click on a magnet link does what you choose
• Add several torrents of a page at once, or paste a link or info hash
• Play in the browser or in your media player
• Titles and posters come along from the page
• Find new releases of torrents you added, and keep what you watched
• Profiles for several servers

You need a running Seedpipe server: https://github.com/lieranderl/seedpipe. The extension has no search and no catalog, contains no content, and sends nothing to its developers. Only use it with content you have the right to access.
```

### Russian

```text
Отправляйте magnet-ссылки и файлы .torrent с любой страницы на собственный сервер Seedpipe: на этом компьютере, NAS или приставке Android TV.

• Щёлкните ссылку правой кнопкой: добавить, добавить и воспроизвести или воспроизвести, не сохраняя
• По желанию клик по magnet-ссылке сразу выполняет выбранное действие
• Добавляйте несколько торрентов со страницы сразу или вставьте ссылку либо инфохеш
• Смотрите в браузере или в своём медиаплеере
• Название и постер берутся со страницы
• Проверяйте обновления добавленных раздач, не теряя отметок о просмотренном
• Профили для нескольких серверов

Нужен работающий сервер Seedpipe: https://github.com/lieranderl/seedpipe. В расширении нет поиска и каталога, оно не содержит контента и ничего не отправляет разработчикам. Используйте его только с контентом, на доступ к которому у вас есть право.
```

### Ukrainian

```text
Надсилайте magnet-посилання та файли .torrent з будь-якої сторінки на власний сервер Seedpipe: на цьому комп’ютері, NAS або приставці Android TV.

• Клацніть посилання правою кнопкою: додати, додати й відтворити або відтворити без збереження
• За бажанням натискання magnet-посилання одразу виконує вибрану дію
• Додавайте кілька торентів зі сторінки одночасно або вставте посилання чи інфохеш
• Дивіться в браузері або у своєму медіаплеєрі
• Назва й постер беруться зі сторінки
• Перевіряйте наявність нових версій доданих роздач, не втрачаючи позначок про переглянуте
• Профілі для кількох серверів

Потрібен запущений сервер Seedpipe: https://github.com/lieranderl/seedpipe. Розширення не має пошуку й каталогу, не містить контенту та нічого не надсилає розробникам. Використовуйте його лише з контентом, на доступ до якого маєте право.
```

### Chinese (Simplified)

```text
将任意网页上的磁力链接和 .torrent 文件发送到您自己运行的 Seedpipe 服务器，服务器可以是本机、NAS 或 Android TV 盒子。

• 右键点击链接：添加、添加并播放，或播放但不保存
• 可选：点击磁力链接时直接执行您选择的操作
• 一次添加网页上的多个种子，或粘贴链接、种子哈希值
• 在浏览器或您的媒体播放器中播放
• 自动从网页获取标题和海报
• 检查已添加种子的新版本，并保留观看记录
• 支持多台服务器的配置

您需要一台正在运行的 Seedpipe 服务器：https://github.com/lieranderl/seedpipe。本扩展不提供搜索或目录，不包含任何内容，也不会向开发者发送任何数据。请仅用于您有权访问的内容。
```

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
