# Установка

[English](install.md) · **Русский**

Здесь собраны все способы установить seedpipe. Краткая версия есть в [README](../README.ru.md#установка); после установки переходите к разделу [Быстрый старт](../README.ru.md#быстрый-старт).

| Что у вас есть | Что использовать |
|---|---|
| macOS или Linux с Homebrew | [Homebrew](#homebrew-macos-и-linux) |
| Windows | [Scoop](#scoop-windows) или [архив для Windows](#архив-для-windows) |
| Сервер или NAS | [Docker](#docker) или [архив релиза](#архивы-релизов) |
| Телевизор или приставка с Android TV | [Android TV](#android-tv) |
| Termux или adb на Android | [Командная строка Android](#командная-строка-android-termux-adb) |
| Браузер на компьютере, в котором нужно воспроизводить MKV | [Воспроизведение в браузере на компьютере через HLS](#воспроизведение-в-браузере-на-компьютере-через-hls) |
| Другая платформа или нужны необязательные возможности | [Сборка из исходников](#сборка-из-исходников) и [Возможности сборки](#возможности-сборки) |

## Homebrew (macOS и Linux)

```bash
brew install lieranderl/seedpipe/seedpipe
brew upgrade seedpipe             # позже, чтобы обновить
```

Формула подходит для macOS (универсальная сборка) и Linux на x86_64 и aarch64. `brew services start seedpipe` запускает службу в фоне без ключей: только API, только для этого компьютера и без веб-консоли (чтобы её включить, задайте `"web_ui": true` в [файле конфигурации](guide.ru.md#настройка-и-жизненный-цикл)). `seedpipe service install -- --web-ui` вместо этого запускает службу с теми ключами, которые вы укажете; см. [Запуск в фоне](#запуск-в-фоне).

## Scoop (Windows)

```powershell
scoop bucket add seedpipe https://github.com/lieranderl/scoop-seedpipe
scoop install seedpipe
scoop update seedpipe             # позже, чтобы обновить
```

Манифест подходит для x86_64 и ARM64. Чтобы служба работала в Windows в фоне, используйте программу-обёртку для системных служб, например NSSM; см. [Запуск в фоне](guide.ru.md#запуск-в-фоне).

## Воспроизведение в браузере на компьютере через HLS

MP4 и WebM веб-консоль воспроизводит напрямую. Чтобы воспроизводить в браузере на компьютере ещё и поддерживаемые файлы MKV, установите пакет HLS вместо обычного. В нём та же служба, которая устанавливается под именем `seedpipe-hls`, и обработчик `seedpipe-hls-worker`, который перепаковывает MKV для браузера. Вместе с пакетом устанавливается GStreamer, нужный обработчику. Обычный пакет `seedpipe` дополнительно ставить не нужно.

`seedpipe-hls` использует ту же конфигурацию, тот же каталог состояния и тот же порт (7373), что и `seedpipe`, поэтому открывает вашу существующую библиотеку. Одновременно запускайте только одну службу: если обычная работает в фоне как системная служба, сначала остановите её (`brew services stop seedpipe`). Через `brew services` пакет HLS запустить нельзя. Чтобы служба из него работала в фоне, установите её как службу своего пользователя (агент launchd в macOS, пользовательский юнит systemd в Linux) с нужными ключами:

```bash
seedpipe-hls service install -- --web-ui --web-hls
```

1. Установите пакет.

   macOS или Linux, через Homebrew:

   ```bash
   brew install lieranderl/seedpipe/seedpipe-hls
   ```

   Windows, через Scoop (GStreamer берётся из репозитория Extras; после установки откройте новое окно терминала):

   ```powershell
   scoop bucket add seedpipe https://github.com/lieranderl/scoop-seedpipe
   scoop bucket add extras
   scoop install seedpipe/seedpipe-hls
   ```

2. Проверьте, что обработчик находит GStreamer и его плагины. Если всё на месте, команда ничего не выводит и завершается с кодом 0. При первом запуске после установки или обновления GStreamer просматривает все плагины: это может занять минуту и больше, и могут появиться предупреждения о плагинах, которые Seedpipe не использует:

   ```bash
   seedpipe-hls-worker --check
   ```

3. Запустите службу с веб-консолью и HLS:

   ```bash
   seedpipe-hls serve --web-ui --web-hls
   ```

4. Откройте [http://127.0.0.1:7373/ui](http://127.0.0.1:7373/ui) (входить с токеном нужно, только если вы его задали), откройте торрент, выберите файл MKV и нажмите **Смотреть в браузере**.

Готовой сборке обработчика для Linux нужна glibc 2.39 или новее.

**Установка вручную.** Скачайте архив `-hls` для своей платформы из [последнего релиза](https://github.com/lieranderl/seedpipe/releases/latest). Держите `seedpipe` и `seedpipe-hls-worker` в одном каталоге: служба ищет обработчик рядом с собой, а затем в `PATH`. Установите GStreamer с плагинами base, good, bad и libav: [руководство по обработчику HLS](../packaging/hls/README.ru.md) описывает, как это сделать на каждой платформе. Затем выполните шаги 2–4 из распакованного каталога, используя `./seedpipe-hls-worker` и `./seedpipe` (в Windows — `.\seedpipe-hls-worker.exe` и `.\seedpipe.exe`).

Видео H.264 и HEVC остаётся в исходном качестве; для HEVC ещё нужна поддержка декодера в браузере и системе (в Safari на Mac она есть). Звук AAC передаётся без изменений, а AC-3, E-AC-3 и поддерживаемые варианты DTS преобразуются в стерео AAC. Встроенные субтитры SRT и ASS/SSA показываются как обычный текст. Подробности — в [руководстве по обработчику HLS](../packaging/hls/README.ru.md).

**Веб-приложения.** То же преобразование доступно через API, поэтому веб-приложение может воспроизводить MKV с вашей службы так же, как ссылки `/stream`: оно читает список звуковых дорожек файла, запускает сеанс, опрашивает его и передаёт подписанный URL манифеста в hls.js (токена в URL медиаданных нет). Когда преобразование включено, `GET /api/v1/status` сообщает `"hls": true`; ключ `--web-ui` для этого не обязателен. Для веб-приложения с другого источника (origin), например `https://app.example`, службу нужно запустить с указанием этого источника:

```bash
seedpipe-hls serve --web-hls --cors-origin https://app.example
```

См. [HLS на компьютере](http-api.ru.md#hls-на-компьютере) в справочнике по HTTP API.

## Docker

```bash
export SEEDPIPE_TOKEN="$(openssl rand -hex 16)"; echo "$SEEDPIPE_TOKEN"   # сохраните его: консоль его спросит
docker run -d --name seedpipe --restart unless-stopped \
  -e SEEDPIPE_TOKEN -v seedpipe:/data \
  -p 7373:7373 -p 6881:6881 -p 6881:6881/udp \
  ghcr.io/lieranderl/seedpipe:latest serve --no-upnp --web-ui
```

Затем откройте `http://<host>:7373/ui` и войдите с этим токеном. Чтобы остаться на одном релизе, укажите вместо `latest` его тег (например, `:1.5.1`) и добавьте `--no-update-check`, если консоль не должна сообщать о выходе новой версии.

Для Docker Compose скопируйте [`packaging/docker/compose.yaml`](../packaging/docker/compose.yaml) в отдельный каталог, запишите `SEEDPIPE_TOKEN=...` в файл `.env` рядом с ним и выполните `docker compose up -d`. Образу нужен токен, потому что запросы извне контейнера считаются управлением из сети. Порты, хранение состояния, обновление и `make image` описаны в разделе [Docker](guide.ru.md#docker).

## Android TV

Скачайте `seedpipe-tv-X.Y.Z.apk` из последнего релиза и установите его вручную: скопируйте на телевизор и откройте файловым менеджером либо, включив отладку по сети, выполните на компьютере в той же сети `adb connect <tv-ip>` и `adb install -r seedpipe-tv-X.Y.Z.apk`. Следующие релизы ставятся из самого приложения (**Настройки > О приложении > Проверить обновления**). На Станцию Яндекса ставится `seedpipe-tv-X.Y.Z-yaos.apk` через Я.Диалоги, и обновления к ней ставятся так же ([Станции Яндекса](android-tv.ru.md#станции-яндекса)). Подробности, настройки приложения и самостоятельная сборка APK описаны в руководстве [Android TV](android-tv.ru.md#установка).

## Командная строка Android (Termux, adb)

В архивах для Android лежит отдельный исполняемый файл `seedpipe`, собранный для собственной libc Android. Выберите архив, который соответствует ABI пользовательского пространства устройства (`adb shell getprop ro.product.cpu.abilist`), и запустите файл из Termux или из `adb shell`; см. [Отдельный исполняемый файл](android-tv.ru.md#отдельный-исполняемый-файл).

## Архивы релизов

Готовые сборки доступны начиная с версии 0.1.0. К каждому релизу на [странице релизов](https://github.com/lieranderl/seedpipe/releases) приложены перечисленные ниже файлы, а также `SHA256SUMS` и `THIRD-PARTY-LICENSES.txt`. `X.Y.Z` обозначает версию релиза, например 1.0.0.

| Платформа | Архитектуры | Что скачать |
|---|---|---|
| Linux | x86_64, aarch64, armv7, i686, riscv64 | `seedpipe-X.Y.Z-linux-ARCH.tar.gz`: статический исполняемый файл на musl, без зависимостей |
| macOS | Apple silicon и Intel | `seedpipe-X.Y.Z-macos-universal.tar.gz`: универсальный исполняемый файл |
| Windows | x86_64, ARM64 | `seedpipe-X.Y.Z-windows-x86_64.zip`, `-windows-arm64.zip`: `seedpipe.exe` со встроенной библиотекой времени выполнения C |
| FreeBSD | x86_64 | `seedpipe-X.Y.Z-freebsd-x86_64.tar.gz` |
| HLS на компьютере (необязательно) | macOS (универсальный); Linux x86_64, aarch64; Windows x86_64, ARM64 | `seedpipe-X.Y.Z-NAME-hls.tar.gz` (Windows: `.zip`): `seedpipe` и `seedpipe-hls-worker` для [воспроизведения MKV в браузере](#воспроизведение-в-браузере-на-компьютере-через-hls); нужен GStreamer |
| Android TV | arm64-v8a, armeabi-v7a | `seedpipe-tv-X.Y.Z.apk`: приложение для ТВ со встроенным движком, для обоих ABI; `seedpipe-tv-X.Y.Z-armeabi-v7a.apk`, `-arm64-v8a.apk`: меньше размером, для одного ABI; `seedpipe-tv-X.Y.Z-yaos.apk`: то же для Станций Яндекса |
| Android (командная строка) | arm64-v8a, armeabi-v7a | `seedpipe-X.Y.Z-android-arm64-v8a.tar.gz`, `-android-armeabi-v7a.tar.gz`: отдельный исполняемый файл для Termux или adb |
| Расширение для браузера | Chrome 140 или новее | `seedpipe-browser-X.Y.Z.zip`: [расширение для Chrome](browser-extension.ru.md), распаковать и загрузить; начиная с 1.4.0 |
| Docker | amd64, arm64, arm/v7 | `ghcr.io/lieranderl/seedpipe:X.Y.Z` и `latest` для самого нового стабильного релиза |

В каждом архиве один каталог, `seedpipe-X.Y.Z-NAME/`, с исполняемым файлом, README, LICENSE, NOTICE и THIRD-PARTY-LICENSES.txt; в архиве `-hls` есть ещё `seedpipe-hls-worker` и HLS.md. [Процесс выпуска релизов](release.md) собирает каждый файл, проверяет его размер, считает контрольную сумму и подписывает его там, где настроены ключи; все файлы описаны в разделе [Artefacts](release.md#artefacts) (на английском).

### Архивы для Linux, FreeBSD и macOS

```bash
v=1.5.1   # укажите нужную версию со страницы релизов
base=https://github.com/lieranderl/seedpipe/releases/download/v$v
curl -LO "$base/seedpipe-$v-linux-x86_64.tar.gz" -LO "$base/SHA256SUMS"
sha256sum -c SHA256SUMS --ignore-missing
tar -xzf "seedpipe-$v-linux-x86_64.tar.gz"
sudo install "seedpipe-$v-linux-x86_64/seedpipe" /usr/local/bin/
seedpipe --version
```

Задайте в `v` последнюю версию и замените `linux-x86_64` на имя своей платформы из таблицы. В macOS, где `sha256sum` может не быть, сравните вывод `shasum -a 256 FILE` со строкой этого файла в `SHA256SUMS`. `gh attestation verify FILE --repo lieranderl/seedpipe` (GitHub CLI 2.49 или новее) проверяет ещё и то, что файл собран процессом выпуска релизов этого репозитория; см. [Checking a download](release.md#checking-a-download) (на английском).

### Архив для Windows

Распакуйте zip-архив для Windows и поместите `seedpipe.exe` в каталог из `PATH`; `Get-FileHash seedpipe-X.Y.Z-windows-x86_64.zip` выводит SHA-256, который нужно сравнить с `SHA256SUMS`.

## Сборка из исходников

| Что нужно | Примечания |
|---|---|
| Rust 1.95 или новее | [rustup.rs](https://rustup.rs) |
| Компилятор C | Любой, который находит `cc`; CMake не нужен |
| NASM | Только для Windows x86_64 (или задайте `AWS_LC_SYS_PREBUILT_NASM=1`) |

```bash
git clone https://github.com/lieranderl/seedpipe.git && cd seedpipe
cargo build --locked --release -p seedpipe
# исполняемый файл: target/release/seedpipe (seedpipe.exe в Windows)
```

seedpipe написан на чистом Rust, не считая двух криптографических библиотек на C (ring и aws-lc), поэтому собирается везде, где у Rust есть стандартная библиотека. В [`Makefile`](../Makefile) есть команды для основных видов сборки, включая кросс-сборку для Linux и Android: выполните `make`, чтобы увидеть список целей.

## Возможности сборки

Все сборки релизов содержат возможности по умолчанию: архивы для всех платформ, Homebrew, Scoop, образ Docker и движок в APK для ТВ. Для остальных нужна сборка из исходников.

| Возможность Cargo | По умолчанию | Что добавляет |
|---|---|---|
| `persist` | вкл. | Библиотека, места остановки и настройки сохраняются после перезапуска |
| `web-ui` | вкл. | Веб-консоль по адресу `/ui` и подключение телефона по QR-коду |
| `api-docs` | вкл. | Интерактивный справочник API по адресу `/api/docs` |
| `lampa` | вкл. | Плагин для Lampa по адресу `/seedpipe.js` |
| `dlna` | вкл. | `serve --dlna`: медиасервер DLNA только для чтения для смарт-телевизоров, Kodi и VLC в локальной сети (без этого ключа не работает) |
| `proxy` | выкл. | `--proxy socks5://…`, `--bind-interface`, `--bind-address` |
| `mse` | вкл. | Шифрование протокола BitTorrent, `--encryption` |
| `blocklist` | выкл. | Список блокировки IP для пиров, `--blocklist` |
| `mdns` | выкл. | `serve --mdns` объявляет службу в сети как `HOST.local` (только Unix) |

Кое-что зависит не от сборки, а от платформы:

- **HLS на компьютере** (`--web-hls`) недоступен на Android. Готовый обработчик (worker) есть только в пакетах `-hls` (macOS, Linux x86_64 и aarch64, Windows); на других платформах [соберите его сами](../packaging/hls/README.ru.md).
- **`seedpipe service`** поддерживает Linux (systemd) и macOS (launchd).
- **Запрет перехода компьютера в сон** во время стриминга работает в macOS и Windows.

```bash
cargo build --locked --release -p seedpipe --features proxy,blocklist
cargo build --locked --release -p seedpipe --no-default-features --features persist   # самая компактная сборка службы
```

## Запуск в фоне

`seedpipe service install` создаёт пользовательский юнит systemd в Linux или агент launchd в macOS, а также может вывести общесистемный юнит с изоляцией (sandbox). В Windows запускайте seedpipe через NSSM. См. [Запуск в фоне](guide.ru.md#запуск-в-фоне).

```bash
seedpipe service install -- --web-ui
```
