package io.seedpipe.tv;

import java.util.HashMap;
import java.util.Locale;
import java.util.Map;

/**
 * The app's words in the device's language. The English text stays in the code and is the key;
 * {@link #RU} holds the Russian, used when the device language is Russian. The web console and
 * the API's error details follow the same choice through Accept-Language
 * ({@link #acceptLanguage}). Plain Java and a plain table rather than Android string resources,
 * so the JVM tests (android/tv/test.sh) check it and the classes they cover.
 */
final class I18n {
    private I18n() {}

    /** Russian at start-up when the device language is; the tests switch it. */
    static boolean russian = "ru".equals(Locale.getDefault().getLanguage());

    private static Map<String, String> table;

    /** {@code en} in the app's language: {@code en} itself when there is no translation. */
    static String t(String en) {
        if (!russian) return en;
        String ru = russianTable().get(en);
        return ru == null ? en : ru;
    }

    /** {@link #t} of each. */
    static String[] all(String... en) {
        String[] out = new String[en.length];
        for (int i = 0; i < en.length; i++) out[i] = t(en[i]);
        return out;
    }

    /** {@link String#format} of the translated pattern; a translation may reorder (%1$s) or drop arguments. */
    static String f(String en, Object... args) {
        return String.format(Locale.ROOT, t(en), args);
    }

    /**
     * {@code n} with its noun, as {@code plural(3, "%d torrent", "%d torrents")}. The Russian for
     * {@code one} holds the three forms "one|few|many" (1 торрент, 2 торрента, 5 торрентов).
     */
    static String plural(long n, String one, String other) {
        if (russian) {
            String[] forms = t(one).split("\\|");
            if (forms.length == 3) return String.format(Locale.ROOT, forms[russianForm(n)], n);
        }
        return String.format(Locale.ROOT, n == 1 ? one : other, n);
    }

    /** 0 for 1, 21, 101…; 1 for 2–4, 22–24…; 2 for the rest (0, 5–20, 25…). */
    static int russianForm(long n) {
        long abs = Math.abs(n), ten = abs % 10, hundred = abs % 100;
        if (ten == 1 && hundred != 11) return 0;
        if (ten >= 2 && ten <= 4 && (hundred < 12 || hundred > 14)) return 1;
        return 2;
    }

    /** The Accept-Language header for the app's requests, so the server answers in the same language. */
    static String acceptLanguage() {
        return russian ? "ru, en;q=0.5" : "en";
    }

    private static synchronized Map<String, String> russianTable() {
        if (table == null) {
            var built = new HashMap<String, String>(RU.length);
            for (int i = 0; i + 1 < RU.length; i += 2) built.put(RU[i], RU[i + 1]);
            table = built;
        }
        return table;
    }

    /**
     * English, Russian, English, Russian… Units (MiB, s) stay Latin, as in the web console.
     * Keep in step with the web console's words (crates/httpd/src/i18n/ru.rs).
     */
    static final String[] RU = {
        // Library
        "Home", "Главная",
        "Movies", "Фильмы",
        "Series", "Сериалы",
        "Music", "Музыка",
        "Other", "Другое",
        "Uncategorized", "Без категории",
        "Movie", "Фильм",
        "Video", "Видео",
        "Streaming", "Идёт поток",
        "Ready", "Готов",
        "Slow", "Медленно",
        "Asleep", "Спит",
        "Stored", "Сохранён",
        "Streaming now", "Сейчас в потоке",
        "Ready to play", "Готов к просмотру",
        "Slow connection", "Медленное соединение",
        "Asleep · wakes on play", "Спит · проснётся при запуске",
        "Stored · loads on play", "Сохранён · загрузится при запуске",
        "Starting…", "Запуск…",
        "Hold OK or press Menu for more", "Удерживайте OK или нажмите Меню, чтобы увидеть больше",
        "Touch and hold for more", "Нажмите и удерживайте, чтобы увидеть больше",
        "Continue watching", "Продолжить просмотр",
        "Add", "Добавить",
        "Phone", "Телефон",
        "Settings", "Настройки",
        "Search", "Поиск",
        "Search: %s", "Поиск: %s",
        "Search torrents", "Поиск торрентов",
        "Title, torrent name or info hash", "Название, имя торрента или инфо-хеш",
        "Clear", "Очистить",
        "Speak", "Голосом",
        "Cancel", "Отмена",
        "Retry", "Повторить",
        "Not running", "Не запущен",
        "Seedpipe isn't running", "Seedpipe не запущен",
        "No torrents yet", "Торрентов пока нет",
        "Add one here or scan the Phone code to add from your phone",
        "Добавьте торрент здесь или отсканируйте код из раздела «Телефон», чтобы добавить его с телефона",
        "No movies yet", "Фильмов пока нет",
        "No series yet", "Сериалов пока нет",
        "No music yet", "Музыки пока нет",
        "No other yet", "Других торрентов пока нет",
        "Torrents you add in this category appear here.", "Здесь появятся торренты, добавленные в эту категорию.",
        "Nothing matches “%s”", "Ничего не найдено по запросу «%s»",
        "Try another search or clear it to see all torrents.", "Попробуйте другой запрос или очистите поиск, чтобы увидеть все торренты.",
        "Try another search or clear it to see all movies.", "Попробуйте другой запрос или очистите поиск, чтобы увидеть все фильмы.",
        "Try another search or clear it to see all series.", "Попробуйте другой запрос или очистите поиск, чтобы увидеть все сериалы.",
        "Try another search or clear it to see all music.", "Попробуйте другой запрос или очистите поиск, чтобы увидеть всю музыку.",
        "Try another search or clear it to see all other.", "Попробуйте другой запрос или очистите поиск, чтобы увидеть всё остальное.",
        "Clear search", "Очистить поиск",
        "install an app that plays audio", "установите приложение для воспроизведения аудио",
        "Speed OK", "Скорость в норме",
        "Marginal speed", "Скорость на пределе",
        "%d torrent", "%d торрент|%d торрента|%d торрентов",
        "%d peer", "%d пир|%d пира|%d пиров",
        "%d seeder", "%d сид|%d сида|%d сидов",
        "%d%% watched", "Просмотрено %d%%",
        "resume at %s", "продолжить с %s",
        "started", "начато",
        "Resume from %s", "Продолжить с %s",
        "Play from the start", "Смотреть с начала",
        "Open details", "Открыть подробности",
        "Forget where it stopped", "Забыть место остановки",
        "Forgetting…", "Забываем…",
        "Untitled", "Без названия",

        // Adding
        "This magnet link has no torrent in it.", "В этой magnet-ссылке нет торрента.",
        "“%s”", "«%s»",
        "a magnet link", "magnet-ссылку",
        "a .torrent file", "файл .torrent",
        "Add torrent?", "Добавить торрент?",
        "Another app asked Seedpipe to add %s. Adding it starts downloading it and sharing it from this TV.",
        "Другое приложение просит Seedpipe добавить %s. После добавления торрент начнёт скачиваться и раздаваться с этого телевизора.",
        "Add torrent", "Добавить торрент",
        "Magnet link or info hash", "Magnet-ссылка или инфо-хеш",
        "Open .torrent file", "Открыть файл .torrent",
        "Add magnet", "Добавить magnet-ссылку",
        "Enter a magnet link or info hash", "Введите magnet-ссылку или инфо-хеш",
        "Adding torrent…", "Добавляем торрент…",
        "Could not read the selected file", "Не удалось прочитать выбранный файл",
        "This TV has no compatible file picker. You can add a magnet link.",
        "На этом телевизоре нет подходящего выбора файлов. Можно добавить magnet-ссылку.",
        "What is “%s”?", "Что такое «%s»?",
        "Skip", "Пропустить",

        // Service and requests
        "That video is no longer in the library.", "Этого видео больше нет в библиотеке.",
        "Manage from your phone", "Управление с телефона",
        "Could not start the Seedpipe service.", "Не удалось запустить службу Seedpipe.",
        "Loading torrent library…", "Загружаем библиотеку торрентов…",
        "Seedpipe is still starting. Select Retry to try again.", "Seedpipe ещё запускается. Выберите «Повторить», чтобы попробовать снова.",
        "Could not restart the Seedpipe service.", "Не удалось перезапустить службу Seedpipe.",
        "Seedpipe is stopped.", "Seedpipe остановлен.",
        "The engine stopped after a failed restart. Select Retry to start it again.",
        "Движок остановился после неудачного перезапуска. Выберите «Повторить», чтобы запустить его снова.",
        "This torrent was removed from the library.", "Этот торрент удалён из библиотеки.",
        "Seedpipe is stopped. Select Retry first.", "Seedpipe остановлен. Сначала выберите «Повторить».",
        "Loading settings…", "Загружаем настройки…",
        "Seedpipe is still starting. Try again in a moment.", "Seedpipe ещё запускается. Попробуйте чуть позже.",
        "Seedpipe is stopped. Go back to Home and select Retry.", "Seedpipe остановлен. Вернитесь на главную и выберите «Повторить».",
        "Back to cancel", "Назад — отмена",
        "Cancelled.", "Отменено.",
        "Seedpipe request failed.", "Запрос к Seedpipe не удался.",
        "Seedpipe returned HTTP %d", "Seedpipe вернул HTTP %d",
        "The torrent or response is too large", "Торрент или ответ слишком большой",
        "Ready to stream on this TV", "Готов к потоковому просмотру на этом телевизоре",
        "Connection too slow for smooth playback", "Соединение слишком медленное для плавного просмотра",
        "Seedpipe service", "Служба Seedpipe",
        "Android did not let Seedpipe start in the background. Select Retry.",
        "Android не разрешил Seedpipe запуститься в фоне. Выберите «Повторить».",
        "Could not start Seedpipe", "Не удалось запустить Seedpipe",
        "Stop", "Остановить",

        // Details
        "Loading files…", "Загружаем файлы…",
        "Up next", "Далее",
        "Play %s", "Смотреть %s",
        "Not now", "Не сейчас",
        "Size", "Размер",
        "Seeders", "Сиды",
        "%d connected", "%d подключено",
        "State", "Состояние",
        "Poster for %s", "Постер: %s",
        "%d video file", "%d видеофайл|%d видеофайла|%d видеофайлов",
        "Resume", "Продолжить",
        "Play next", "Смотреть следующую",
        "Play episode 1", "Смотреть 1-ю серию",
        "Play all", "Смотреть все",
        "Play", "Смотреть",
        "Send magnet to phone", "Magnet на телефон",
        "Edit", "Изменить",
        "Remove", "Удалить",
        "Temporary · removed when idle", "Временный · удалится при простое",
        "Keep", "Оставить",
        "Keeping torrent…", "Оставляем торрент…",
        "Install an app that plays audio to play this music.", "Установите приложение для воспроизведения аудио, чтобы слушать эту музыку.",
        "This torrent has no supported video files.", "В этом торренте нет поддерживаемых видеофайлов.",
        "Files", "Файлы",
        "%d other file hidden", "%d другой файл скрыт|%d других файла скрыто|%d других файлов скрыто",
        "%d non-video file hidden", "%d файл не видео скрыт|%d файла не видео скрыто|%d файлов не видео скрыто",
        "file %d", "файл %d",
        "Edit “%s”", "Изменить «%s»",
        "Category: %s", "Категория: %s",
        "Title: %s", "Название: %s",
        "Category", "Категория",
        "Title (empty: the torrent's name)", "Название (пусто — имя торрента)",
        "Title", "Название",
        "Save", "Сохранить",
        "Too long", "Слишком длинно",
        "Saving…", "Сохраняем…",
        "Remove “%s”?", "Удалить «%s»?",
        "It leaves the Seedpipe library on this TV.", "Он будет убран из библиотеки Seedpipe на этом телевизоре.",
        "Removing torrent…", "Удаляем торрент…",
        "Audio", "Аудио",
        "Subtitles", "Субтитры",
        "Loading…", "Загрузка…",
        "Hold OK for file actions", "Зажмите OK для действий с файлом",
        "Touch and hold for file actions", "Нажмите и удерживайте для действий с файлом",
        "Media details", "Что внутри файла",
        "Prepare for playback", "Подготовить к просмотру",
        "Continue from another release", "Продолжить с позиции другой раздачи",
        "Reading media details…", "Читаю данные о файле…",
        "Embedded track details unavailable", "Данные о встроенных дорожках недоступны",
        "External subtitle", "Внешние субтитры",
        "Preparing for playback…", "Подготовка к просмотру…",
        "Still waiting for data", "Ожидание данных",
        "No saved positions in other releases", "Нет сохранённых позиций в других раздачах",
        "Choose the previous release of this film", "Выберите предыдущую раздачу этого фильма",
        "This release has a different duration", "У этой раздачи другая длительность",
        "Confirm this is the same cut of the film.", "Подтвердите, что это та же монтажная версия фильма.",
        "Mark as unwatched", "Отметить как непросмотренное",
        "Stopped at %s of %s", "Остановлено на %s из %s",
        "Stopped at %s", "Остановлено на %s",
        "Watched", "Просмотрено",
        "Watched to about %d%%", "Просмотрено примерно на %d%%",

        // Playback
        "Preparing to resume at %s…", "Готовимся продолжить с %s…",
        "Preparing stream…", "Готовим поток…",
        "No installed app can play this. Install a player such as VLC, then try again.",
        "Ни одно установленное приложение не может это воспроизвести. Установите плеер, например VLC, и попробуйте снова.",
        "Play with", "Чем открыть",
        "Always", "Всегда",
        "%s now opens videos. Change it in Settings.", "Теперь видео открывает %s. Это можно изменить в настройках.",
        "Just once", "Только сейчас",
        "Could not open %s.", "Не удалось открыть %s.",
        "Resuming at %s", "Продолжение с %s",
        "Getting ready", "Подготовка",
        "Buffering progress", "Ход буферизации",
        "Play when ready", "Смотреть, когда будет готово",
        "Opens automatically at 100%", "Откроется автоматически на 100%",
        "Play now", "Смотреть сейчас",
        "Close", "Закрыть",
        "Opens in your player automatically at 100%.", "Откроется в плеере автоматически на 100%.",
        "about %d s left", "осталось около %d с",
        "%s of %s", "%s из %s",
        "needs %s/s", "нужно %s/с",
        "memory holds %d s of %d s", "в памяти %d с из %d с",
        "Connection is slower than the video needs. Expect pauses.", "Соединение медленнее, чем нужно видео. Возможны паузы.",
        "Connection is slower than the video needs (%s/s of %s/s). Expect pauses.",
        "Соединение медленнее, чем нужно видео (%s/с из %s/с). Возможны паузы.",
        "Buffering failed.", "Буферизация не удалась.",
        "Select Play now to start anyway.", "Выберите «Смотреть сейчас», чтобы всё равно начать.",
        "Saved your place at %s.", "Место сохранено: %s.",

        // Streaming statistics
        "Streaming statistics", "Статистика потока",
        "Download", "Загрузка",
        "Video needs", "Нужно видео",
        "Buffered ahead", "В буфере",
        "Peers", "Пиры",
        "Sending to you", "Отдают вам",
        "Finding peers", "Поиск пиров",
        "Downloaded", "Скачано",
        "Health", "Состояние",
        "%d of %d", "%d из %d",
        "%d dialing", "%d подключается",
        "%d known", "%d",
        "%d known, %d dialing", "%d, попыток %d",
        "Failed connections", "Неудачи",
        "no answer", "нет ответа",
        "refused", "отказ",
        "hung up", "обрыв",
        "unreachable", "недоступны",
        "idle", "ожидание",
        "Not streaming", "Нет потока",
        "%.0f s · %s", "%.0f с · %s",
        // Units: Android writes the sizes in Russian (кБ, МБ), so the seconds match
        "%s/s", "%s/с",
        "s", "с",
        "Smooth", "Плавно",
        "Marginal", "На пределе",
        "Too slow", "Слишком медленно",
        "Measuring…", "Измеряем…",

        // Phone panel
        "Done", "Готово",
        "The web console is off", "Веб-консоль выключена",
        "On this TV, open Settings and go to Phone and service.", "На этом телевизоре откройте «Настройки» и перейдите в раздел «Телефон и служба».",
        "Set Web console to On. Seedpipe restarts for a few seconds.", "Включите «Веб-консоль». Seedpipe перезапустится на несколько секунд.",
        "Select Phone again for the code to scan.", "Снова выберите «Телефон», чтобы получить код для сканирования.",
        "Making a sign-in code…", "Создаём код входа…",
        "QR code that opens and signs in to the web console", "QR-код, открывающий веб-консоль со входом",
        "Scan to add torrents and edit your library", "Отсканируйте, чтобы добавлять торренты и править библиотеку",
        "Manage your library from another device", "Управляйте библиотекой с другого устройства",
        "Open your phone camera and point it at the code.", "Откройте камеру телефона и наведите её на код.",
        "It signs one phone in, within %d minute. For another phone, select New code.",
        "Код впускает один телефон в течение %d минуты. Для другого телефона выберите «Новый код».|"
                + "Код впускает один телефон в течение %d минут. Для другого телефона выберите «Новый код».|"
                + "Код впускает один телефон в течение %d минут. Для другого телефона выберите «Новый код».",
        "New torrents appear on this TV right away.", "Новые торренты сразу появятся на этом телевизоре.",
        "Or type this address on any device on the network", "Или введите этот адрес на любом устройстве в сети",
        "Console address on this TV", "Адрес консоли на этом телевизоре",
        "Then enter this one-time code", "Затем введите этот одноразовый код",
        "This TV is not connected to a network, so other devices cannot reach it.",
        "Этот телевизор не подключён к сети, поэтому другие устройства не могут к нему подключиться.",
        "No sign-in code could be made. Select New code to try again.", "Не удалось создать код входа. Выберите «Новый код», чтобы попробовать снова.",
        "New code", "Новый код",
        "Lampa plugin on this TV", "Плагин для Lampa на этом телевизоре",
        "Lampa plugin on another device", "Плагин для Lampa на другом устройстве",
        "Management token", "Токен управления",
        "API for other devices (Control from network is on)", "API для других устройств (управление из сети включено)",
        "QR code with the magnet link for %s", "QR-код с magnet-ссылкой для %s",
        "Send to your phone", "Отправить на телефон",
        "Scan to copy this magnet link", "Отсканируйте, чтобы скопировать magnet-ссылку",
        "This magnet link is too long for a QR code", "Эта magnet-ссылка слишком длинная для QR-кода",
        "Copy the link, or open it in a torrent app.", "Скопируйте ссылку или откройте её в торрент-приложении.",

        // Settings
        "Playback", "Воспроизведение",
        "Video player", "Видеоплеер",
        "Which app opens videos. Ask every time shows a list when you press Play.",
        "Каким приложением открывать видео. «Спрашивать каждый раз» показывает список при нажатии «Смотреть».",
        "Buffer before play", "Буфер перед просмотром",
        "How much video to load before the player opens. Auto waits just long enough for your connection: a few seconds when it is fast, longer when it is slow. Off starts at once but may pause early.",
        "Сколько видео загрузить до открытия плеера. «Авто» ждёт ровно столько, сколько нужно вашему соединению: несколько секунд на быстром, дольше на медленном. «Выкл.» запускает сразу, но возможны паузы в начале.",
        "Auto: %d s", "Авто: %d с",
        "Auto: measuring", "Авто: измерение",
        "Off", "Выкл.",
        "On", "Вкл.",
        "Off · start at once", "Выкл. · запускать сразу",
        "(default)", "(по умолчанию)",
        "Streaming engine", "Потоковый движок",
        "These apply when the engine restarts. Playback stops for a few seconds while it does.",
        "Применяются при перезапуске движка. Воспроизведение остановится на несколько секунд.",
        "Save and restart", "Сохранить и перезапустить",
        "Reset to defaults", "Сбросить по умолчанию",
        "Phone and service", "Телефон и служба",
        "Web console", "Веб-консоль",
        "The phone and browser console the Phone button opens. Off leaves the API and playback.",
        "Консоль для телефона и браузера, которую открывает кнопка «Телефон». Выключение оставляет API и воспроизведение.",
        "Control from network", "Управление из сети",
        "Other devices may use the Seedpipe API with the sign-in code, sent unencrypted.",
        "Другие устройства могут использовать API Seedpipe с кодом входа, который передаётся без шифрования.",
        "Network access", "Сетевой доступ",
        "HTTPS, certificates and allowed web origins for web apps.",
        "HTTPS, сертификаты и разрешённые адреса веб-приложений.",
        "Loading network settings…", "Загружаем настройки сети…",
        "Saving network settings…", "Сохраняем настройки сети…",
        "Save network settings", "Сохранить настройки сети",
        "Server URL: %s", "Адрес сервера: %s",
        "Certificate expires: %s (UTC)", "Сертификат действует до: %s (UTC)",
        "Show management token", "Показать токен управления",
        "Enable HTTPS", "Включить HTTPS",
        "Certificate hostname", "Имя хоста в сертификате",
        "HTTPS port", "Порт HTTPS",
        "Enter an HTTPS port from 1 to 65535.", "Введите порт HTTPS от 1 до 65535.",
        "Import both PEM files to install or replace the certificate.", "Чтобы установить или заменить сертификат, импортируйте оба файла PEM.",
        "Import both PEM files. The app uses the hostname from a certificate with one DNS name.", "Импортируйте оба файла PEM. Если в сертификате одно DNS-имя, приложение использует его.",
        "Advanced settings", "Дополнительные настройки",
        "Enter the hostname if the certificate does not have a single non-wildcard DNS name.", "Введите имя хоста, если в сертификате нет ровно одного DNS-имени без подстановочных знаков.",
        "Import certificate chain", "Импортировать цепочку сертификатов",
        "Import private key", "Импортировать закрытый ключ",
        "Certificate chain selected", "Цепочка сертификатов выбрана",
        "Private key selected", "Закрытый ключ выбран",
        "Open PEM file", "Открыть файл PEM",
        "Paste PEM text", "Вставить текст PEM",
        "PEM text", "Текст PEM",
        "Use PEM text", "Использовать текст PEM",
        "Each PEM file must be at most 64 KiB.", "Каждый файл PEM должен быть не больше 64 KiB.",
        "Allowed web origins, one per line", "Разрешённые веб-адреса, по одному в строке",
        "The certificate has expired. Import a new one.", "Срок действия сертификата истёк. Импортируйте новый.",
        "Web apps", "Веб-приложения",
        "Apps you allowed, such as Lampa, may use Seedpipe. Turns on by itself when you allow one.",
        "Разрешённые вами приложения, например Lampa, могут использовать Seedpipe. Включается само, когда вы разрешаете приложение.",
        "Allow “%s” to use Seedpipe?", "Разрешить «%s» использовать Seedpipe?",
        "this TV", "этот телевизор",
        "Number: %s", "Число: %s",
        "From: %s", "Откуда: %s",
        "Allow it only if you asked for it and the app shows the same number. It can then manage torrents and settings.",
        "Разрешайте, только если вы сами это начали и приложение показывает то же число. Оно сможет управлять торрентами и настройками.",
        "This also turns on Control from network: any device on this network that has the token can then manage Seedpipe."
                + " The token travels unencrypted, so allow it only on a network you trust.",
        "Заодно включится управление из сети: любое устройство в этой сети, у которого есть токен, сможет управлять Seedpipe."
                + " Токен передаётся без шифрования, поэтому разрешайте это только в доверенной сети.",
        "Allow", "Разрешить",
        "Don't allow", "Не разрешать",
        "Could not answer the request.", "Не удалось ответить на запрос.",
        "DLNA for smart TVs", "DLNA для смарт-телевизоров",
        "Smart TVs and players on this network can browse and play the library, without a sign-in.",
        "Смарт-телевизоры и плееры в этой сети смогут просматривать и воспроизводить библиотеку без входа.",
        "Start with the TV", "Запускать вместе с телевизором",
        "Start Seedpipe when the TV turns on, so phones reach it without opening the app first.",
        "Запускать Seedpipe при включении телевизора, чтобы телефоны подключались без открытия приложения.",
        "New sign-in code", "Новый код входа",
        "Replaces the management token. Phones and browsers signed in now must sign in again.",
        "Заменяет токен управления. Телефонам и браузерам, которые сейчас вошли, придётся войти снова.",
        "Stop Seedpipe", "Остановить Seedpipe",
        "Stops the engine and the phone console on this TV and closes the app. Opening Seedpipe starts it again.",
        "Останавливает движок и консоль для телефона на этом телевизоре и закрывает приложение. Seedpipe снова запустится при открытии.",
        "Turn on the web console?", "Включить веб-консоль?",
        "Turn off the web console?", "Выключить веб-консоль?",
        "Allow web apps?", "Разрешить веб-приложения?",
        "Turn off web apps?", "Выключить веб-приложения?",
        "Allow control from the network?", "Разрешить управление из сети?",
        "Turn on DLNA for smart TVs?", "Включить DLNA для смарт-телевизоров?",
        "Turn off DLNA?", "Выключить DLNA?",
        "Smart TVs, Kodi and VLC on this network list Seedpipe as a media server and can browse"
                + " and play every torrent in the library, without the sign-in code, and see Continue watching:"
                + " what you are in the middle of. They cannot add, remove or change anything."
                + " Turn this on only on a network you trust.",
        "Смарт-телевизоры, Kodi и VLC в этой сети увидят Seedpipe как медиасервер и смогут просматривать"
                + " и воспроизводить все торренты библиотеки без кода входа, а также увидят «Продолжить просмотр»:"
                + " что вы сейчас смотрите. Добавить, удалить или изменить они ничего не смогут."
                + " Включайте это только в доверенной сети.",
        "TVs on this network no longer see Seedpipe. This TV and the phone console keep working.",
        "Телевизоры в этой сети больше не увидят Seedpipe. Этот телевизор и консоль для телефона продолжат работать.",
        "Turn off control from the network?", "Выключить управление из сети?",
        "Web apps such as Lampa, on this TV or (with Control from network) another device, can use Seedpipe through its API once you allow them."
                + " Apps on this TV can also start Seedpipe; one that asks for access can do so with this off.",
        "Веб-приложения вроде Lampa на этом телевизоре или (с управлением из сети) на другом устройстве смогут работать с Seedpipe"
                + " через API, когда вы их разрешите."
                + " Приложения на этом телевизоре также смогут запускать Seedpipe; чтобы запросить доступ, приложение может запустить его и при выключенной настройке.",
        "Web apps can no longer read Seedpipe's answers. Players keep working.",
        "Веб-приложения больше не смогут читать ответы Seedpipe. Плееры продолжат работать.",
        "Phones and browsers can open the console again with the Phone code.", "Телефоны и браузеры снова смогут открыть консоль по коду из раздела «Телефон».",
        "Phones and browsers can no longer open the console. This TV, the API and playback keep working.",
        "Телефоны и браузеры больше не смогут открыть консоль. Телевизор, API и воспроизведение продолжат работать.",
        "Other devices on this network can manage Seedpipe through its API with the sign-in code,"
                + " for example: seedpipe ls --server http://ADDRESS:PORT --token CODE --allow-http."
                + " The code travels unencrypted, so turn this on only on a network you trust.",
        "Другие устройства в этой сети смогут управлять Seedpipe через API с кодом входа,"
                + " например: seedpipe ls --server http://ADDRESS:PORT --token CODE --allow-http."
                + " Код передаётся без шифрования, поэтому включайте это только в доверенной сети.",
        "Only this TV and the web console can manage Seedpipe again.", "Управлять Seedpipe снова смогут только этот телевизор и веб-консоль.",
        "Seedpipe restarts, so playback stops for a few seconds.", "Seedpipe перезапустится, поэтому воспроизведение остановится на несколько секунд.",
        "Turn on", "Включить",
        "Turn off", "Выключить",
        "Restarting Seedpipe…", "Перезапускаем Seedpipe…",
        "Could not save the setting.", "Не удалось сохранить настройку.",
        "Seedpipe did not come back. Select Retry on Home.", "Seedpipe не запустился снова. Выберите «Повторить» на главной.",
        "Make a new sign-in code?", "Создать новый код входа?",
        "Phones and browsers signed in now are signed out and must sign in again with a code from the Phone button."
                + " Other devices using the API need the new token.",
        "Телефоны и браузеры, которые сейчас вошли, выйдут, и им придётся войти снова с кодом из раздела «Телефон»."
                + " Другим устройствам, использующим API, понадобится новый токен.",
        "Making a new sign-in code…", "Создаём новый код входа…",
        "Stop Seedpipe?", "Остановить Seedpipe?",
        "Playback on this TV and on other devices stops, and phones cannot reach the console until you open Seedpipe again.",
        "Воспроизведение на этом телевизоре и других устройствах остановится, а телефоны не смогут открыть консоль, пока вы снова не откроете Seedpipe.",
        "Could not stop the Seedpipe service.", "Не удалось остановить службу Seedpipe.",
        "About", "О приложении",
        "Version", "Версия",
        "Include it when you report a problem.", "Укажите её, когда сообщаете о проблеме.",
        "Recent stops", "Последние остановки",
        "When and why Seedpipe last stopped. Include it when you report a problem.", "Когда и почему Seedpipe останавливался. Укажите это, когда сообщаете о проблеме.",
        "Android %s, %s", "Android %s, %s",
        "Running since %s", "Работает с %s",
        "Android keeps a record of stops from Android 11.", "Android ведёт запись остановок начиная с Android 11.",
        "Android did not give the record of stops.", "Android не отдал запись остановок.",
        "No stops on record.", "Остановок не записано.",
        "Seedpipe exited itself", "Seedpipe завершился сам",
        "Killed by the system (often low memory)", "Завершён системой (обычно не хватило памяти)",
        "Killed by signal %d", "Завершён сигналом %d",
        "Closed by the TV's cleaner (TCL)", "Закрыт чистильщиком телевизора (TCL)",
        "The TV closes Seedpipe in the background: try Settings > Phone and service > Keep running in the background.",
        "Телевизор закрывает Seedpipe в фоне: попробуйте Настройки > Телефон и служба > Не закрывать в фоне.",
        "Keep running in the background", "Не закрывать в фоне",
        "For TVs that close Seedpipe while another app is on screen.",
        "Для телевизоров, которые закрывают Seedpipe, пока на экране другое приложение.",
        "To turn it off, select Seedpipe in the TV's accessibility settings and switch it off.",
        "Чтобы выключить, выберите Seedpipe в настройках специальных возможностей телевизора и отключите его.",
        "Some TVs close apps that work in the background, and Seedpipe stops until you open it again."
                + " Android keeps an app running while its accessibility service is on."
                + " Select Seedpipe in the TV's accessibility settings and switch it on."
                + " Android warns that such a service can observe your actions: Seedpipe's asks for none of that and cannot read the screen.",
        "Некоторые телевизоры закрывают приложения, работающие в фоне, и Seedpipe останавливается, пока его не откроют снова."
                + " Android не закрывает приложение, пока включена его служба специальных возможностей."
                + " Выберите Seedpipe в настройках специальных возможностей телевизора и включите его."
                + " Android предупредит, что такая служба может наблюдать за вашими действиями: служба Seedpipe ничего этого не запрашивает и не может читать экран.",
        "This TV has no accessibility settings to open.", "На этом телевизоре нет настроек специальных возможностей.",
        "Android ran low on memory", "Android не хватило памяти",
        "App crash", "Сбой приложения",
        "Engine crash", "Сбой движка",
        "App not responding", "Приложение не отвечало",
        "Failed to start", "Не удалось запустить",
        "A permission changed", "Изменилось разрешение",
        "Used too many resources", "Слишком много ресурсов",
        "Stopped by the user or an update", "Остановлен пользователем или обновлением",
        "The user was stopped", "Пользователь остановлен",
        "A dependency ended", "Завершилась зависимость",
        "Stopped by the system", "Остановлен системой",
        "Frozen by the system", "Заморожен системой",
        "The app's state changed", "Изменилось состояние приложения",
        "App updated", "Приложение обновлено",
        "Reason %d", "Причина %d",
        "MB", "МБ",
        "on screen", "на экране",
        "service running", "служба работала",
        "in the background", "в фоне",
        "cached", "в кеше",
        "Open-source licenses", "Лицензии открытого ПО",
        "Seedpipe's license and the notices for the code it includes.", "Лицензия Seedpipe и уведомления о коде, который в него входит.",
        "Loading licenses…", "Загружаем лицензии…",
        "The licenses are missing from this build.", "В этой сборке нет файлов лицензий.",
        "Privacy", "Конфиденциальность",
        "What stays on this TV and what others can see.", "Что хранится на этом телевизоре и что видят другие.",
        "Donate", "Поддержать проект",
        "Seedpipe is free. Donations pay for development time and test devices.",
        "Seedpipe бесплатен. Пожертвования идут на время разработки и тестовые устройства.",
        "Ways to donate", "Способы поддержать",
        "QR code that opens the ways to donate", "QR-код, который открывает способы поддержать проект",
        "Open the page and choose how to donate.", "Откройте страницу и выберите способ.",
        "Or open this address", "Или откройте этот адрес",
        "Seedpipe's developers collect nothing: no accounts, analytics or crash reports."
                + " Your library, settings and where you stopped stay on this TV."
                + " BitTorrent peers and trackers see your IP address and the torrents you download and share."
                + " Posters load straight from the sites that host them, which see this TV's address."
                + " Where TMDB does not answer, its posters come from the mirror imagetmdb.com."
                + " Once a day Seedpipe asks GitHub for the newest version, which sees this TV's address and"
                + " Seedpipe's version; this is on by default, and Check automatically in About turns it off."
                + " Check for updates asks the same when you select it."
                + " To delete everything, clear the app's storage in Android Settings.",
        "Разработчики Seedpipe ничего не собирают: ни учётных записей, ни аналитики, ни отчётов о сбоях."
                + " Библиотека, настройки и места остановки хранятся на этом телевизоре."
                + " Пиры и трекеры BitTorrent видят ваш IP-адрес и торренты, которые вы скачиваете и раздаёте."
                + " Постеры загружаются прямо с сайтов, где они размещены, и эти сайты видят адрес телевизора."
                + " Если TMDB не отвечает, его постеры загружаются с зеркала imagetmdb.com."
                + " Раз в день Seedpipe спрашивает у GitHub новейшую версию, и GitHub видит адрес телевизора"
                + " и версию Seedpipe; это включено по умолчанию, и «Проверять автоматически» в разделе «О приложении» это выключает."
                + " «Проверить обновления» спрашивает то же самое, когда вы её выбираете."
                + " Чтобы удалить всё, очистите хранилище приложения в настройках Android.",
        "Ask every time", "Спрашивать каждый раз",
        "Saved player", "Сохранённый плеер",
        "Memory cache for video", "Кэш видео в памяти",
        "Grow the cache while downloading", "Наращивать кэш при загрузке",
        "Peers per torrent", "Пиров на торрент",
        "BitTorrent port", "Порт BitTorrent",
        "Stall timeout", "Тайм-аут простоя",
        "DHT peer discovery", "Поиск пиров через DHT",
        "Public trackers", "Публичные трекеры",
        "Also ask a built-in list of public trackers for peers. Not while DHT is off, nor for private torrents once their file list is known.",
        "Искать пиров и через встроенный список публичных трекеров. Не работает при выключенном DHT и для приватных торрентов, когда известен их список файлов.",
        "NAT-PMP and PCP port mapping", "Проброс порта через NAT-PMP и PCP",
        "UPnP port mapping", "Проброс порта через UPnP",
        "How far ahead to buffer. Larger values smooth fast connections but can slow startup on slow ones.",
        "Насколько вперёд буферизовать. Большие значения сглаживают быстрые соединения, но могут замедлить старт на медленных.",
        "Lets the cache grow while a video downloads at full speed, only while the TV has plenty of free memory.",
        "Кэш растёт, пока видео загружается на полной скорости, и только пока у телевизора много свободной памяти.",
        "Up to %d MiB", "До %d MiB",
        "Off: the memory cache is this large already", "Выкл.: кэш в памяти уже такого размера",
        "How many peers to keep connected for each torrent.", "Сколько пиров держать подключёнными для каждого торрента.",
        "The port other peers connect to. Automatic picks a free port and keeps it while it stays free.",
        "Порт, к которому подключаются другие пиры. «Автоматически» выбирает свободный порт и держит его, пока он свободен.",
        "A stream stops after waiting this long for data.", "Поток останавливается, если данных нет дольше этого времени.",
        "Find peers without trackers.", "Искать пиров без трекеров.",
        "Forward the BitTorrent port with one small router message an hour.", "Пробрасывать порт BitTorrent одним коротким сообщением роутеру в час.",
        "Ask the router to forward the BitTorrent port so more peers can reach this TV.",
        "Просить роутер пробросить порт BitTorrent, чтобы больше пиров могли подключиться к телевизору.",
        "Auto", "Авто",
        "Default", "По умолчанию",
        "Automatic", "Автоматически",
        "restart to apply", "применится после перезапуска",
        "BitTorrent port %1$d could not be bound (%2$s), so this TV listens on port %3$d until the engine restarts."
                + " Peers can still connect, but a router forward for port %1$d does not reach it.",
        "Не удалось занять порт BitTorrent %1$d (%2$s), поэтому до перезапуска движка телевизор слушает порт %3$d."
                + " Пиры по-прежнему могут подключаться, но проброс порта %1$d на роутере сюда не ведёт.",
        "Choose another port or Automatic, then Save and restart.", "Выберите другой порт или «Автоматически», затем «Сохранить и перезапустить».",
        "Not listening for peers: BitTorrent port %d could not be bound (%s), nor any other."
                + " Other peers cannot connect to this TV.",
        "Входящие подключения пиров не принимаются: не удалось занять ни порт BitTorrent %d (%s), ни другой."
                + " Другие пиры не могут подключиться к этому телевизору.",
        "Seedpipe still connects out and asks trackers and the DHT for peers.", "Seedpipe по-прежнему подключается сам и ищет пиров через трекеры и DHT.",
        "Seedpipe still connects out and asks trackers for peers.", "Seedpipe по-прежнему подключается сам и ищет пиров через трекеры.",
        "Running on %d", "Сейчас порт %d",
        "Not listening", "Не слушает",
        "Running on", "Сейчас вкл.",
        "Running off", "Сейчас выкл.",
        "Running %s", "Сейчас %s",
        "1024 to 65535, or 0 for automatic", "От 1024 до 65535 или 0 — автоматически",
        "Set", "Задать",
        "Enter 1024 to 65535, or 0 for automatic", "Введите от 1024 до 65535 или 0 — автоматически",
        "Nothing changed, so the engine kept running.", "Ничего не изменилось, движок продолжает работать.",
        "Checking for playback…", "Проверяем воспроизведение…",
        "Restart while playing?", "Перезапустить во время просмотра?",
        "%d video is playing on this TV or another device.",
        "%d видео воспроизводится на этом телевизоре или другом устройстве.|"
                + "%d видео воспроизводятся на этом телевизоре или другом устройстве.|"
                + "%d видео воспроизводятся на этом телевизоре или другом устройстве.",
        "The restart stops playback for a few seconds.", "Перезапуск остановит воспроизведение на несколько секунд.",
        "Restart", "Перезапустить",
        "Restarting the engine…", "Перезапускаем движок…",
        "The engine did not come back. Select Retry on Home.", "Движок не запустился снова. Выберите «Повторить» на главной.",
        "The engine did not come back (%s). Select Retry on Home.", "Движок не запустился снова (%s). Выберите «Повторить» на главной.",
        "These settings kept the engine from starting (%s). It runs with the defaults; change the settings and try again.",
        "С этими настройками движок не запустился (%s). Он работает с настройками по умолчанию; измените их и попробуйте снова.",
        "Settings saved. The engine restarted with them.", "Настройки сохранены. Движок перезапущен с ними.",
        // Updates
        "Check for updates", "Проверить обновления",
        "Looks for a newer Seedpipe on GitHub and installs it once you confirm.",
        "Ищет более новую версию Seedpipe на GitHub и устанавливает её после вашего подтверждения.",
        "Looks for a newer Seedpipe on GitHub and names the file to install.",
        "Ищет более новую версию Seedpipe на GitHub и называет файл, который нужно установить.",
        "%s available", "Доступна %s",
        "Check automatically", "Проверять автоматически",
        "Once a day, ask GitHub for a newer Seedpipe and offer it here and in the phone console. On by default.",
        "Раз в день спрашивать у GitHub о новой версии Seedpipe и предлагать её здесь и в консоли на телефоне. По умолчанию включено.",
        "Checking for updates…", "Проверяем обновления…",
        "Seedpipe %s is the newest version.", "Seedpipe %s — новейшая версия.",
        "Seedpipe %s is available", "Доступна версия Seedpipe %s",
        "Updates", "Обновления",
        "Select to update.", "Выберите, чтобы обновить.",
        "Select to see how to update.", "Выберите, чтобы узнать, как обновить.",
        "This device has %1$s. Seedpipe for Yandex stations cannot install updates itself:"
                + " download %2$s from the Releases page on GitHub and install it through Yandex Dialogs,"
                + " as the first time. It installs over this copy; the library and settings stay.",
        "На устройстве установлена %1$s. Seedpipe для Станций Яндекса не может сам устанавливать обновления:"
                + " скачайте %2$s со страницы релизов на GitHub и установите его через Я.Диалоги,"
                + " как в первый раз. Он встанет поверх этой копии; библиотека и настройки сохранятся.",
        "This TV has %1$s. Update downloads the new version from GitHub%2$s, checks it,"
                + " and Android asks you to confirm the install. Seedpipe closes while it installs, so playback"
                + " stops for a moment; the library and settings stay.",
        "На телевизоре установлена %1$s. «Обновить» скачает новую версию с GitHub%2$s, проверит её,"
                + " и Android попросит подтвердить установку. На время установки Seedpipe закроется и воспроизведение"
                + " ненадолго остановится; библиотека и настройки сохранятся.",
        "Later", "Позже",
        "Update", "Обновить",
        "Downloading Seedpipe %s…", "Скачиваем Seedpipe %s…",
        "%1$s of %2$s", "%1$s из %2$s",
        "Allow Seedpipe to install the update?", "Разрешить Seedpipe установить обновление?",
        "Android installs updates from an app only once you allow it. On the next screen,"
                + " allow Seedpipe to install unknown apps, then press Back: the update continues.",
        "Android устанавливает обновления из приложения, только когда вы это разрешите. На следующем экране"
                + " разрешите Seedpipe устанавливать неизвестные приложения и нажмите «Назад»: обновление продолжится.",
        "Open settings", "Открыть настройки",
        "Starting the install…", "Начинаем установку…",
        "Confirm the update on the screen Android shows.", "Подтвердите обновление на экране, который покажет Android.",
        "GitHub's answer about the release could not be read.", "Не удалось разобрать ответ GitHub о выпуске.",
        "GitHub's newest release has no version Seedpipe can install.", "В новейшем выпуске на GitHub нет версии, которую Seedpipe может установить.",
        "Seedpipe %s has no TV app for this updater. Get it from the Releases page.",
        "В выпуске Seedpipe %s нет приложения для телевизора. Скачайте его со страницы Releases.",
        "The update is larger than Seedpipe accepts.", "Обновление больше, чем допускает Seedpipe.",
        "The release's checksums do not list the TV app.", "В контрольных суммах выпуска нет приложения для телевизора.",
        "Not enough free space on this TV for the update.", "На телевизоре недостаточно места для обновления.",
        "The download does not match the release's checksum. Try again.", "Скачанный файл не совпадает с контрольной суммой выпуска. Попробуйте снова.",
        "Could not save the update.", "Не удалось сохранить обновление.",
        "GitHub returned HTTP %d", "GitHub вернул HTTP %d",
        "The update is not the size the release lists.", "Размер обновления не совпадает с указанным в выпуске.",
        "The download stopped early. Try again.", "Загрузка оборвалась. Попробуйте снова.",
        "The download is not an Android app. Try again.", "Скачанный файл не является приложением Android. Попробуйте снова.",
        "The download is not Seedpipe %s.", "Скачанный файл не является Seedpipe %s.",
        "This copy of Seedpipe is signed with another key (a test or self-built copy),"
                + " so the release cannot update it. Install the release from the Releases page; uninstalling this"
                + " copy first deletes the library.",
        "Эта копия Seedpipe подписана другим ключом (тестовая или собранная самостоятельно),"
                + " поэтому выпуск не может её обновить. Установите выпуск со страницы Releases; удаление этой"
                + " копии сначала удалит библиотеку.",
        "Android refused the update: %s", "Android отклонил обновление: %s",
        "No Seedpipe release is published yet.", "Выпуски Seedpipe ещё не опубликованы.",
        "GitHub is limiting requests from this network. Try again later.", "GitHub ограничивает запросы из этой сети. Попробуйте позже.",
        "GitHub's answer is too large.", "Ответ GitHub слишком большой.",
        "Could not reach GitHub. Check the TV's internet connection.", "Не удалось связаться с GitHub. Проверьте подключение телевизора к интернету.",
        "Seedpipe updates only over HTTPS.", "Seedpipe обновляется только по HTTPS.",
        "Android did not show the install screen. Install the update from the Releases page.",
        "Android не показал экран установки. Установите обновление со страницы Releases.",
        "The update was cancelled.", "Обновление отменено.",
        "Android cannot install this update over this copy of Seedpipe.", "Android не может установить это обновление поверх этой копии Seedpipe.",
        "The update was not installed (%s).", "Обновление не установлено (%s).",
        // Android 17+ local network permission
        "Without Nearby devices access, phones and other devices on the network cannot reach Seedpipe."
                + " Allow it in Android Settings > Apps > Seedpipe > Permissions.",
        "Без доступа к устройствам поблизости телефоны и другие устройства в сети не смогут подключиться"
                + " к Seedpipe. Разрешите его в настройках Android: Приложения > Seedpipe > Разрешения.",
    };
}
