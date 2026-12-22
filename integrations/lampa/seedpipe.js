/*!
 * Seedpipe for Lampa: play torrents from Lampa's search results through a
 * seedpipe server (the Android TV app, or `seedpipe serve`).
 *
 * Install: Lampa > Settings > Extensions > Add plugin, then the address
 * seedpipe serves this file at, e.g. http://127.0.0.1:7373/seedpipe.js on the TV
 * itself. The first torrent opened asks Seedpipe for access: allow it there.
 *
 * Written as ES5 with jQuery (which Lampa provides), for the old browser
 * engines in TVs. Talks only to seedpipe's own /api/v1.
 */
(function () {
    'use strict';

    if (window.seedpipe_plugin_ready) return;
    window.seedpipe_plugin_ready = true;

    /** seedpipe's version: its build writes it here when it embeds this file
     *  (crates/httpd/build.rs); a copy taken from the source says "dev". */
    var VERSION = '@SEEDPIPE_VERSION@';
    if (VERSION.charAt(0) === '@') VERSION = 'dev';
    /** Containers Lampa's players are asked to open. */
    var VIDEO = ['mkv', 'mp4', 'm4v', 'avi', 'mov', 'webm', 'ts', 'm2ts', 'mts', 'trp', 'tp', 'wmv', 'asf',
        'mpg', 'mpeg', 'vob', '3gp', '3g2', 'divx', 'flv', 'rm', 'rmvb', 'dat'];
    /** Playback links live this long (the server's maximum), so a long film never outlives its URL. */
    var LINK_TTL = 43200;
    /** How long a magnet may take to resolve before the plugin gives up. */
    var RESOLVE_LIMIT_MS = 180000;
    /** Resume positions are sent at most this often while a file plays. */
    var RESUME_EVERY_MS = 15000;

    /**
     * Where this script was served from: the default server address. Lampa
     * runs its offline copy of a plugin inline, with no script URL, so the
     * address last seen is kept.
     */
    /** This script's URL without its query: how its entry in Lampa's plugin list is found. */
    var SCRIPT_URL = '';
    var SCRIPT_ORIGIN = (function () {
        var origin = '';
        try {
            var src = document.currentScript && document.currentScript.src;
            if (src) {
                SCRIPT_URL = src.split('?')[0].split('#')[0];
                var a = document.createElement('a');
                a.href = src;
                if (/^https?:$/.test(a.protocol)) origin = a.protocol + '//' + a.host;
            }
            if (origin) window.localStorage.setItem('seedpipe_script_origin', origin);
            else origin = window.localStorage.getItem('seedpipe_script_origin') || '';
        } catch (e) { /* storage blocked: no default */ }
        return origin;
    })();

    var ICON = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="7" height="7" rx="1"/><rect x="14" y="3" width="7" height="7" rx="1"/><rect x="3" y="14" width="7" height="7" rx="1"/><path d="M15 14.5v6l5-3z" fill="currentColor"/></svg>';

    // ------------------------------------------------------------------ text

    var TEXT = {
        seedpipe_name: { en: 'Seedpipe', ru: 'Seedpipe', uk: 'Seedpipe', be: 'Seedpipe', fr: 'Seedpipe', zh: 'Seedpipe' },
        seedpipe_instruction: {
            en: 'Plays torrents from search results through a Seedpipe server and lists its torrents under Torrents. The first time, allow access in Seedpipe. The server address is under Settings > Seedpipe.',
            ru: 'Воспроизводит торренты из результатов поиска через сервер Seedpipe и показывает его торренты в разделе «Торренты». В первый раз разрешите доступ в Seedpipe. Адрес сервера задаётся в Настройки > Seedpipe.',
            uk: 'Відтворює торенти з результатів пошуку через сервер Seedpipe і показує його торенти в розділі «Торенти». Першого разу дозвольте доступ у Seedpipe. Адресу сервера задайте в Налаштування > Seedpipe.',
            be: 'Прайграе торэнты з вынікаў пошуку праз сервер Seedpipe і паказвае іх у раздзеле «Торэнты». Пры першым запуску дазвольце доступ у Seedpipe. Адрас сервера можна задаць у раздзеле «Налады» → Seedpipe.',
            fr: 'Lit les torrents des résultats de recherche via Seedpipe et les affiche dans Torrents. Au premier lancement, autorisez l’accès dans Seedpipe. Réglez l’adresse du serveur dans Paramètres → Seedpipe.',
            zh: '通过 Seedpipe 服务器播放搜索结果中的种子，并在“种子”中列出它们。首次使用时，请在 Seedpipe 中允许访问。服务器地址位于设置 → Seedpipe。'
        },
        seedpipe_url: { en: 'Server address', ru: 'Адрес сервера', uk: 'Адреса сервера', be: 'Адрас сервера', fr: 'Adresse du serveur', zh: '服务器地址' },
        seedpipe_url_descr: {
            en: 'For example http://127.0.0.1:7373 for the app on this device. Empty: where this plugin was loaded from.',
            ru: 'Например http://127.0.0.1:7373 для приложения на этом устройстве. Пусто: откуда загружен плагин.',
            uk: 'Наприклад http://127.0.0.1:7373 для застосунку на цьому пристрої. Порожньо: звідки завантажено плагін.',
            be: 'Напрыклад, http://127.0.0.1:7373 для праграмы на гэтай прыладзе. Калі поле пустое, выкарыстоўваецца адрас, з якога загружана ўбудова.',
            fr: 'Par exemple, http://127.0.0.1:7373 pour l’application sur cet appareil. Laissez vide pour utiliser l’adresse d’origine du plugin.',
            zh: '例如，本设备上的应用使用 http://127.0.0.1:7373。留空则使用加载本插件的地址。'
        },
        seedpipe_token: { en: 'Management token', ru: 'Токен управления', uk: 'Токен керування', be: 'Токен кіравання', fr: 'Jeton de gestion', zh: '管理令牌' },
        seedpipe_token_descr: {
            en: 'Filled in when you allow access in Seedpipe. You can also type it.',
            ru: 'Заполняется сам, когда вы разрешаете доступ в Seedpipe. Можно ввести и вручную.',
            uk: 'Заповнюється сам, коли ви дозволяєте доступ у Seedpipe. Можна ввести й вручну.',
            be: 'Запаўняецца аўтаматычна, калі вы дазваляеце доступ у Seedpipe. Можна ўвесці і ўручную.',
            fr: 'Ce champ se remplit lorsque vous autorisez l’accès dans Seedpipe. Vous pouvez aussi saisir le jeton.',
            zh: '在 Seedpipe 中允许访问后自动填写。也可以手动输入。'
        },
        seedpipe_intercept: { en: 'Open search results in Seedpipe', ru: 'Открывать результаты поиска в Seedpipe', uk: 'Відкривати результати пошуку в Seedpipe', be: 'Адкрываць вынікі пошуку ў Seedpipe', fr: 'Ouvrir les résultats de recherche dans Seedpipe', zh: '使用 Seedpipe 打开搜索结果' },
        seedpipe_intercept_descr: {
            en: 'A torrent picked from a movie\'s search results is added to Seedpipe and played from it. Off: Lampa opens it as it would without this plugin; Seedpipe stays in the long-press menu.',
            ru: 'Торрент, выбранный в результатах поиска фильма, добавляется в Seedpipe и воспроизводится из него. Выкл.: Lampa открывает его как без плагина; Seedpipe остаётся в меню долгого нажатия.',
            uk: 'Торент, вибраний у результатах пошуку фільму, додається до Seedpipe і відтворюється з нього. Вимк.: Lampa відкриває його як без плагіна; Seedpipe лишається в меню довгого натискання.',
            be: 'Выбраны ў выніках пошуку фільма торэнт дадаецца ў Seedpipe і прайграецца праз яго. Калі выключыць, Lampa адкрые торэнт як звычайна. Seedpipe застанецца ў меню доўгага націскання.',
            fr: 'Le torrent sélectionné est ajouté à Seedpipe et lu depuis celui-ci. Si vous désactivez cette option, Lampa l’ouvre comme d’habitude. Seedpipe reste accessible par appui long.',
            zh: '所选种子会添加到 Seedpipe 并通过它播放。关闭后，Lampa 将按原方式打开种子，仍可长按选择 Seedpipe。'
        },
        seedpipe_keep: { en: 'Keep torrents in Seedpipe', ru: 'Сохранять раздачи в Seedpipe', uk: 'Зберігати роздачі в Seedpipe', be: 'Захоўваць раздачы ў Seedpipe', fr: 'Conserver les torrents dans Seedpipe', zh: '在 Seedpipe 中保留种子' },
        seedpipe_keep_descr: {
            en: 'A torrent you play stays in Seedpipe with its poster and position. Off: it plays without being saved and is removed 5 minutes after you stop watching.',
            ru: 'Раздача, которую вы смотрите, остаётся в Seedpipe с постером и позицией просмотра. Выкл.: раздача воспроизводится без сохранения и удаляется через 5 минут после окончания просмотра.',
            uk: 'Роздача, яку ви дивитеся, лишається в Seedpipe з постером і позицією перегляду. Вимк.: роздача відтворюється без збереження й видаляється через 5 хвилин після завершення перегляду.',
            be: 'Раздача застаецца ў Seedpipe з постарам і пазіцыяй прагляду. Калі выключыць, раздача прайграецца без захавання і выдаляецца праз 5 хвілін пасля спынення прагляду.',
            fr: 'Seedpipe conserve le torrent avec son affiche et votre progression. Si vous désactivez cette option, le torrent est supprimé cinq minutes après la fin du visionnage.',
            zh: 'Seedpipe 会保留种子、海报和观看进度。关闭后，种子不会保存，并将在停止观看 5 分钟后移除。'
        },
        seedpipe_prebuffer: { en: 'Buffer before playing', ru: 'Буфер перед воспроизведением', uk: 'Буфер перед відтворенням', be: 'Буфер перад прайграваннем', fr: 'Mise en mémoire tampon avant lecture', zh: '播放前缓冲' },
        seedpipe_resume_release: { en: 'Continue from another release', ru: 'Продолжить с позиции другой раздачи', uk: 'Продовжити з позиції іншої роздачі', be: 'Працягнуць з пазіцыі ў іншай раздачы', fr: 'Reprendre à la position d’une autre version', zh: '从其他版本的进度继续播放' },
        seedpipe_same_cut: { en: 'Use only with the same cut of the film', ru: 'Только для той же монтажной версии фильма', uk: 'Лише для тієї самої монтажної версії фільму', be: 'Толькі для той жа мантажнай версіі фільма', fr: 'Uniquement pour le même montage du film', zh: '仅用于剪辑版本相同的影片' },
        seedpipe_duration_differs: { en: 'This release has a different duration', ru: 'У этой раздачи другая длительность', uk: 'Ця роздача має іншу тривалість', be: 'Працягласць гэтай раздачы адрозніваецца', fr: 'La durée de cette version est différente', zh: '此版本时长不同' },
        seedpipe_details: { en: 'Media details', ru: 'Что внутри файла', uk: 'Дані про файл', be: 'Звесткі пра файл', fr: 'Détails du média', zh: '媒体详情' },
        seedpipe_details_missing: { en: 'Embedded track details unavailable', ru: 'Данные о встроенных дорожках недоступны', uk: 'Дані про вбудовані доріжки недоступні', be: 'Звесткі пра ўбудаваныя дарожкі недаступныя', fr: 'Détails des pistes intégrées indisponibles', zh: '无法获取内嵌轨道详情' },
        seedpipe_details_sidecar: { en: 'External subtitle', ru: 'Внешние субтитры', uk: 'Зовнішні субтитри', be: 'Знешнія субцітры', fr: 'Sous-titres externes', zh: '外挂字幕' },
        seedpipe_details_video: { en: 'Video', ru: 'Видео', uk: 'Відео', be: 'Відэа', fr: 'Vidéo', zh: '视频' },
        seedpipe_details_audio: { en: 'Audio', ru: 'Звук', uk: 'Звук', be: 'Гук', fr: 'Audio', zh: '音频' },
        seedpipe_details_subtitle: { en: 'Subtitle', ru: 'Субтитры', uk: 'Субтитри', be: 'Субцітры', fr: 'Sous-titres', zh: '字幕' },
        seedpipe_prepare: { en: 'Prepare for playback', ru: 'Подготовить к просмотру', uk: 'Підготувати до перегляду', be: 'Падрыхтаваць да прагляду', fr: 'Préparer la lecture', zh: '准备播放' },
        seedpipe_preparing: { en: 'Preparing', ru: 'Подготовка', uk: 'Підготовка', be: 'Падрыхтоўка', fr: 'Préparation', zh: '准备中' },
        seedpipe_prepared: { en: 'Ready to play', ru: 'Готово к просмотру', uk: 'Готово до перегляду', be: 'Гатова да прагляду', fr: 'Prêt à lire', zh: '可以播放' },
        seedpipe_prepare_waiting: { en: 'Still waiting for data', ru: 'Ожидание данных', uk: 'Очікування даних', be: 'Чаканне даных', fr: 'En attente de données', zh: '正在等待数据' },
        seedpipe_prebuffer_descr: {
            en: 'How much video to load before the player opens. Auto waits just long enough for your connection: a few seconds when it is fast, longer when it is slow. Off starts at once but may pause early.',
            ru: 'Сколько видео загрузить до открытия плеера. «Авто» ждёт ровно столько, сколько нужно вашему соединению: несколько секунд на быстром, дольше на медленном. «Выкл.» запускает сразу, но возможны паузы в начале.',
            uk: 'Скільки відео завантажити до відкриття плеєра. «Авто» чекає рівно стільки, скільки потрібно вашому з\'єднанню: кілька секунд на швидкому, довше на повільному. «Вимк.» запускає одразу, але можливі паузи на початку.',
            be: 'Колькі відэа загрузіць да адкрыцця прайгравальніка. У рэжыме «Аўта» час чакання залежыць ад хуткасці злучэння. На хуткім хопіць некалькіх секунд, на павольным трэба больш часу. У рэжыме «Выкл.» прайграванне пачынаецца адразу, але спачатку магчымыя паўзы.',
            fr: 'Quantité de vidéo à charger avant d’ouvrir le lecteur. En mode Auto, l’attente varie selon le débit. Sans mise en mémoire tampon, la lecture démarre immédiatement mais risque de s’interrompre au début.',
            zh: '打开播放器前预加载的视频量。自动模式会根据网速调整等待时间，网速快时只需几秒。关闭后会立即播放，但开始时可能卡顿。'
        },
        seedpipe_prebuffer_auto: { en: 'Auto', ru: 'Авто', uk: 'Авто', be: 'Аўта', fr: 'Auto', zh: '自动' },
        seedpipe_prebuffer_measuring: { en: 'measuring', ru: 'измерение', uk: 'вимірювання', be: 'вымярэнне', fr: 'mesure en cours', zh: '测量中' },
        seedpipe_prebuffer_off: { en: 'Off', ru: 'Выкл.', uk: 'Вимк.', be: 'Выкл.', fr: 'Désactivé', zh: '关闭' },
        seedpipe_seconds: { en: 's', ru: 'с', uk: 'с', be: 'с', fr: 's', zh: '秒' },
        seedpipe_test: { en: 'Connect', ru: 'Подключиться', uk: 'Підключитися', be: 'Падключыцца', fr: 'Se connecter', zh: '连接' },
        seedpipe_asking: {
            en: 'Allow access for Lampa in Seedpipe',
            ru: 'Разрешите доступ для Lampa в Seedpipe',
            uk: 'Дозвольте доступ для Lampa у Seedpipe',
            be: 'Дазвольце доступ для Lampa ў Seedpipe',
            fr: 'Autorisez l’accès de Lampa dans Seedpipe',
            zh: '请在 Seedpipe 中允许 Lampa 访问'
        },
        seedpipe_asking_where: {
            en: 'Open Seedpipe (the TV app or the web console) or run seedpipe access NUMBER, and select Allow if it shows this number:',
            ru: 'Откройте Seedpipe (приложение на ТВ или веб-консоль) или выполните seedpipe access ЧИСЛО и выберите «Разрешить», если там показано это число:',
            uk: 'Відкрийте Seedpipe (застосунок на ТВ або вебконсоль) або виконайте seedpipe access ЧИСЛО і виберіть «Дозволити», якщо там показано це число:',
            be: 'Адкрыйце Seedpipe (праграму на тэлевізары або вэб-кансоль) або выканайце seedpipe access ЛІК і выберыце «Дазволіць», калі там паказаны гэты лік:',
            fr: 'Ouvrez Seedpipe (l’application du téléviseur ou la console web) ou lancez seedpipe access NUMÉRO. Sélectionnez « Autoriser » si ce numéro s’affiche :',
            zh: '打开 Seedpipe（电视应用或网页控制台）或运行 seedpipe access 数字。如果显示以下数字，请选择“允许”：'
        },

        seedpipe_err_denied: {
            en: 'Access was not allowed in Seedpipe.',
            ru: 'В Seedpipe не разрешили доступ.',
            uk: 'У Seedpipe не дозволили доступ.',
            be: 'У Seedpipe не дазволілі доступ.',
            fr: 'Seedpipe a refusé l’accès.',
            zh: 'Seedpipe 未允许访问。'
        },
        seedpipe_err_expired: {
            en: 'Nobody allowed access in Seedpipe in time. Try again.',
            ru: 'В Seedpipe не успели разрешить доступ. Попробуйте ещё раз.',
            uk: 'У Seedpipe не встигли дозволити доступ. Спробуйте ще раз.',
            be: 'У Seedpipe не паспелі дазволіць доступ. Паспрабуйце яшчэ раз.',
            fr: 'Le délai d’autorisation a expiré. Réessayez.',
            zh: '访问请求已超时。请重试。'
        },
        seedpipe_connected: { en: 'Connected to Seedpipe', ru: 'Подключено к Seedpipe', uk: 'Підключено до Seedpipe', be: 'Падключана да Seedpipe', fr: 'Connecté à Seedpipe', zh: '已连接到 Seedpipe' },
        seedpipe_empty: { en: 'Your Seedpipe torrents', ru: 'Ваши торренты Seedpipe', uk: 'Ваші торенти Seedpipe', be: 'Вашы торэнты ў Seedpipe', fr: 'Vos torrents Seedpipe', zh: '您的 Seedpipe 种子' },
        seedpipe_empty_descr: {
            en: 'Torrents played through Seedpipe show here, what you are watching first.',
            ru: 'Здесь появятся торренты, просмотренные через Seedpipe, начатые первыми.',
            uk: 'Тут з’являться торенти, які ви дивилися через Seedpipe. Першими будуть ті, які ви ще дивитеся.',
            be: 'Тут з’явяцца торэнты, якія вы глядзелі праз Seedpipe. Спачатку тыя, якія вы яшчэ глядзіце.',
            fr: 'Les torrents lus avec Seedpipe apparaissent ici, en commençant par ceux en cours de lecture.',
            zh: '此处显示通过 Seedpipe 播放过的种子，正在观看的排在前面。'
        },
        seedpipe_mytorrents: { en: 'Show in My torrents', ru: 'Показывать в «Мои торренты»', uk: 'Показувати в «Мої торенти»', be: 'Паказваць у раздзеле «Мае торэнты»', fr: 'Afficher dans Mes torrents', zh: '在“我的种子”中显示' },
        seedpipe_mytorrents_descr: {
            en: 'Lampa\'s Torrents page lists Seedpipe\'s torrents. Off: Seedpipe gets its own menu entry.',
            ru: 'Страница «Торренты» Lampa показывает торренты Seedpipe. Выкл.: у Seedpipe свой пункт меню.',
            uk: 'Сторінка «Торенти» Lampa показує торенти Seedpipe. Вимк.: у Seedpipe свій пункт меню.',
            be: 'На старонцы «Торэнты» ў Lampa паказваюцца торэнты Seedpipe. Калі выключыць, у Seedpipe будзе асобны пункт меню.',
            fr: 'La page Torrents de Lampa affiche les torrents de Seedpipe. Si vous désactivez cette option, Seedpipe a sa propre entrée dans le menu.',
            zh: 'Lampa 的“种子”页面会列出 Seedpipe 种子。关闭后，Seedpipe 将使用单独的菜单项。'
        },
        seedpipe_delete_descr: {
            en: 'Also forgets where you stopped',
            ru: 'Также забывает, где вы остановились',
            uk: 'Також забуває, де ви зупинилися',
            be: 'Таксама выдаляе пазіцыю прагляду',
            fr: 'Efface aussi la position de lecture',
            zh: '同时清除播放进度'
        },
        seedpipe_play: { en: 'Play with Seedpipe', ru: 'Смотреть через Seedpipe', uk: 'Дивитися через Seedpipe', be: 'Глядзець праз Seedpipe', fr: 'Lire avec Seedpipe', zh: '使用 Seedpipe 播放' },
        seedpipe_delete: { en: 'Remove from Seedpipe', ru: 'Удалить из Seedpipe', uk: 'Видалити з Seedpipe', be: 'Выдаліць з Seedpipe', fr: 'Retirer de Seedpipe', zh: '从 Seedpipe 移除' },
        seedpipe_deleted: { en: 'Removed', ru: 'Удалено', uk: 'Видалено', be: 'Выдалена', fr: 'Retiré', zh: '已移除' },
        seedpipe_added: { en: 'Added to Seedpipe', ru: 'Добавлено в Seedpipe', uk: 'Додано до Seedpipe', be: 'Дададзена ў Seedpipe', fr: 'Ajouté à Seedpipe', zh: '已添加到 Seedpipe' },
        seedpipe_not_started: {
            en: 'Seedpipe is not running. It starts when you choose a torrent.',
            ru: 'Seedpipe не запущен. Он запустится, когда вы выберете раздачу.',
            uk: 'Seedpipe не запущено. Він запуститься, коли ви виберете роздачу.',
            be: 'Seedpipe не запушчаны. Ён запусціцца, калі вы выберыце раздачу.',
            fr: 'Seedpipe n’est pas lancé. Il démarre quand vous choisissez un torrent.',
            zh: 'Seedpipe 未运行。选择种子后会自动启动。'
        },
        seedpipe_starting: { en: 'Starting Seedpipe…', ru: 'Запуск Seedpipe…', uk: 'Запуск Seedpipe…', be: 'Запуск Seedpipe…', fr: 'Démarrage de Seedpipe…', zh: '正在启动 Seedpipe…' },
        seedpipe_resolving: { en: 'Getting the torrent\'s details from peers…', ru: 'Получение данных торрента от пиров…', uk: 'Отримання даних торента від пірів…', be: 'Атрыманне звестак пра торэнт ад піраў…', fr: 'Récupération des métadonnées auprès des pairs…', zh: '正在从节点获取种子信息…' },
        seedpipe_no_video: { en: 'This torrent has no video files', ru: 'В этом торренте нет видеофайлов', uk: 'У цьому торенті немає відеофайлів', be: 'У гэтым торэнце няма відэафайлаў', fr: 'Ce torrent ne contient aucune vidéo', zh: '此种子没有视频文件' },
        seedpipe_no_link: { en: 'This result has no magnet or .torrent link', ru: 'У этого результата нет magnet или ссылки на .torrent', uk: 'У цьому результаті немає magnet-посилання чи посилання на файл .torrent', be: 'У гэтым выніку няма magnet-спасылкі або спасылкі на файл .torrent', fr: 'Ce résultat ne contient ni lien magnet ni lien vers un fichier .torrent', zh: '此结果没有磁力链接或 .torrent 文件链接' },
        seedpipe_too_slow: {
            en: 'The download is slower than the video needs: expect pauses',
            ru: 'Загрузка медленнее, чем нужно видео: возможны паузы',
            uk: 'Завантаження повільніше, ніж потрібно відео: можливі паузи',
            be: 'Відэа загружаецца павольней, чым прайграецца. Магчымыя паўзы',
            fr: 'Le téléchargement est trop lent pour cette vidéo. Des pauses sont possibles.',
            zh: '下载速度低于视频播放所需速度，可能出现卡顿。'
        },
        seedpipe_mark_watched: { en: 'Mark as watched', ru: 'Отметить просмотренным', uk: 'Позначити переглянутим', be: 'Пазначыць як прагледжанае', fr: 'Marquer comme vu', zh: '标记为已看' },
        seedpipe_mark_unwatched: { en: 'Clear progress', ru: 'Сбросить прогресс', uk: 'Скинути прогрес', be: 'Скінуць прагрэс', fr: 'Effacer la progression', zh: '清除进度' },
        seedpipe_err_unreachable: {
            en: 'Seedpipe cannot be reached. Check the address, that Web apps is on in the TV app (or serve --cors-origin), and that Lampa is opened over http.',
            ru: 'Seedpipe недоступен. Проверьте адрес, что в приложении на ТВ включены «Веб-приложения» (или serve --cors-origin) и что Lampa открыта по http.',
            uk: 'Seedpipe недоступний. Перевірте адресу. Переконайтеся, що в застосунку на ТВ увімкнено «Вебзастосунки» (або serve --cors-origin), а Lampa відкрито через HTTP.',
            be: 'Seedpipe недаступны. Праверце адрас. Пераканайцеся, што ў праграме на тэлевізары ўключаны «Вэб-праграмы» (або serve --cors-origin), а Lampa адкрыта праз HTTP.',
            fr: 'Seedpipe est inaccessible. Vérifiez l’adresse, activez « Applications web » sur le téléviseur (ou serve --cors-origin) et ouvrez Lampa en HTTP.',
            zh: '无法连接 Seedpipe。请检查地址，确认电视应用已启用“网页应用”（或 serve --cors-origin），并通过 HTTP 打开 Lampa。'
        },
        seedpipe_err_down: {
            en: 'Seedpipe is not running. Open the Seedpipe app on the TV (or start seedpipe serve), then try again.',
            ru: 'Seedpipe не запущен. Откройте приложение Seedpipe на ТВ (или запустите seedpipe serve) и повторите.',
            uk: 'Seedpipe не запущено. Відкрийте застосунок Seedpipe на ТВ (або запустіть seedpipe serve) і повторіть.',
            be: 'Seedpipe не запушчаны. Адкрыйце праграму Seedpipe на тэлевізары (або запусціце seedpipe serve) і паўтарыце спробу.',
            fr: 'Seedpipe est arrêté. Ouvrez l’application sur le téléviseur ou lancez seedpipe serve, puis réessayez.',
            zh: 'Seedpipe 未运行。请打开电视上的 Seedpipe 应用或启动 seedpipe serve，然后重试。'
        },
        seedpipe_err_blocked: {
            en: 'Seedpipe is running but does not let this page use it. Turn on Web apps in the TV app (or serve --cors-origin).',
            ru: 'Seedpipe запущен, но не разрешает этой странице обращаться к нему. Включите «Веб-приложения» в приложении на ТВ (или serve --cors-origin).',
            uk: 'Seedpipe запущено, але він не дозволяє цій сторінці звертатися до нього. Увімкніть «Вебзастосунки» у застосунку на ТВ (або serve --cors-origin).',
            be: 'Seedpipe працуе, але не дазваляе доступ з гэтай старонкі. Уключыце «Вэб-праграмы» ў праграме на тэлевізары (або serve --cors-origin).',
            fr: 'Seedpipe fonctionne mais refuse l’accès à cette page. Activez « Applications web » sur le téléviseur (ou serve --cors-origin).',
            zh: 'Seedpipe 正在运行，但未允许此页面访问。请在电视应用中启用“网页应用”（或 serve --cors-origin）。'
        },
        seedpipe_err_token: {
            en: 'Seedpipe refused the token. Select Connect under Settings > Seedpipe.',
            ru: 'Seedpipe не принял токен. Выберите «Подключиться» в Настройки > Seedpipe.',
            uk: 'Seedpipe не прийняв токен. Виберіть «Підключитися» в Налаштування > Seedpipe.',
            be: 'Seedpipe не прыняў токен. У раздзеле «Налады» → Seedpipe выберыце «Падключыцца».',
            fr: 'Seedpipe a refusé le jeton. Sélectionnez « Se connecter » dans Paramètres → Seedpipe.',
            zh: 'Seedpipe 拒绝了令牌。请在设置 → Seedpipe 中选择“连接”。'
        },
        seedpipe_err_type_token: {
            en: 'This address takes no access requests. Enter the management token under Settings > Seedpipe.',
            ru: 'Этот адрес не принимает запросы доступа. Введите токен управления в Настройки > Seedpipe.',
            uk: 'Ця адреса не приймає запити доступу. Введіть токен керування в Налаштування > Seedpipe.',
            be: 'Гэты адрас не прымае запыты на доступ. Увядзіце токен кіравання ў раздзеле «Налады» → Seedpipe.',
            fr: 'Cette adresse n’accepte pas les demandes d’accès. Saisissez le jeton de gestion dans Paramètres → Seedpipe.',
            zh: '此地址不接受访问请求。请在设置 → Seedpipe 中输入管理令牌。'
        },
        seedpipe_err_local: {
            en: 'Seedpipe answers only this device. Turn on Control from network in the TV app (or serve --lan-control).',
            ru: 'Seedpipe отвечает только своему устройству. Включите «Управление из сети» в приложении на ТВ (или serve --lan-control).',
            uk: 'Seedpipe відповідає лише своєму пристрою. Увімкніть «Керування з мережі» у застосунку на ТВ (або serve --lan-control).',
            be: 'Seedpipe адказвае толькі на запыты з гэтай прылады. Уключыце «Кіраванне з сеткі» ў праграме на тэлевізары (або serve --lan-control).',
            fr: 'Seedpipe répond uniquement sur cet appareil. Activez « Contrôle réseau » sur le téléviseur (ou serve --lan-control).',
            zh: 'Seedpipe 仅响应本机请求。请在电视应用中启用“网络控制”（或 serve --lan-control）。'
        },
        seedpipe_err_metadata: {
            en: 'No peer sent the torrent\'s details. Try another release.',
            ru: 'Ни один пир не прислал данные торрента. Попробуйте другую раздачу.',
            uk: 'Жоден пір не надіслав дані торента. Спробуйте іншу роздачу.',
            be: 'Ніводзін пір не даслаў звестак пра торэнт. Паспрабуйце іншую раздачу.',
            fr: 'Aucun pair n’a envoyé les métadonnées du torrent. Essayez une autre version.',
            zh: '没有节点提供种子信息。请尝试其他版本。'
        },
        seedpipe_err_fetch: {
            en: 'Seedpipe could not download the .torrent file from this result.',
            ru: 'Seedpipe не смог скачать .torrent-файл этого результата.',
            uk: 'Seedpipe не зміг завантажити .torrent-файл цього результату.',
            be: 'Seedpipe не ўдалося загрузіць файл .torrent з гэтага выніку.',
            fr: 'Seedpipe n’a pas pu télécharger le fichier .torrent de ce résultat.',
            zh: 'Seedpipe 无法下载此结果的 .torrent 文件。'
        }
    };

    function t(key) {
        return Lampa.Lang.translate(key);
    }

    var ENTITIES = { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', '\'': '&#39;', '$': '&#36;', '{': '&#123;' };

    /**
     * `text` as HTML, for Lampa's templates and notices, which take markup.
     * Template.get substitutes with String.replace, so `$` (`$&` repeats the
     * placeholder) and `{` (a later placeholder) are escaped too.
     */
    function escapeHtml(text) {
        return String(text === undefined || text === null ? '' : text).replace(/[&<>"'${]/g, function (c) {
            return ENTITIES[c];
        });
    }

    /**
     * `text` without tags, as Lampa clears torrent file names: for titles
     * Lampa shows as text in one place and puts in markup in another (the
     * player's title and playlist, subtitle names), where an entity would
     * show as written.
     */
    function plainText(text) {
        return String(text === undefined || text === null ? '' : text).replace(/<[^>]*>?/g, '');
    }

    // ------------------------------------------------------------- settings

    function server() {
        var url = String(Lampa.Storage.get('seedpipe_url', '') || '').trim() || SCRIPT_ORIGIN;
        return url.replace(/\/+$/, '');
    }

    function token() {
        return String(Lampa.Storage.get('seedpipe_token', '') || '').trim();
    }

    /** An address as Lampa compares it to the "Other torrent server" setting: no scheme, no trailing slash, any case. */
    function bareAddress(url) {
        return String(url || '').trim().replace(/^https?:\/\//i, '').replace(/\/+$/, '').toLowerCase();
    }

    /**
     * Lampa counts a video as a torrent, and plays no advert before it, only
     * when its address is TorrServe's or starts with the "Other torrent
     * server" setting (`torrent_server_other`, added to Lampa in December
     * 2026; older Lampa ignores it). Before each playback the stream's origin
     * goes there, but only when the setting is empty or holds the address the
     * plugin wrote last: an address the user typed is left alone.
     */
    function claimTorrentServer(origin) {
        if (!/^https?:\/\/[^\/?#]+(\/[^?#]*)?$/i.test(origin)) return;
        var current = String(Lampa.Storage.get('torrent_server_other', '') || '');
        var ours = String(Lampa.Storage.get('seedpipe_server_other', '') || '');
        if (bareAddress(current) === bareAddress(origin)) return;
        if (bareAddress(current) && bareAddress(current) !== bareAddress(ours)) return;
        Lampa.Storage.set('torrent_server_other', origin);
        Lampa.Storage.set('seedpipe_server_other', origin);
    }

    function intercepting() {
        return Lampa.Storage.field('seedpipe_intercept') !== false;
    }

    /** Whether a torrent played from Lampa is kept, or added as temporary. */
    function keeping() {
        return Lampa.Storage.field('seedpipe_keep') !== false;
    }

    /** 'auto' (the server sizes the buffer from the download rate) or seconds, 0 for Off. */
    function prebufferSeconds() {
        var value = Lampa.Storage.field('seedpipe_prebuffer');
        if (value === 'off') return 0;
        var seconds = parseInt(value, 10);
        return isNaN(seconds) || seconds < 0 ? 'auto' : seconds;
    }

    /**
     * Lampa lists a select's choices in key order, and plain numbers sort
     * before 'auto': the fixed choices are '5s'..'60s' and Off is 'off' so
     * Auto comes first. A number saved by an older plugin becomes its key.
     */
    var PREBUFFER_CHOICES = [5, 10, 15, 20, 30, 45, 60];

    function migratePrebuffer() {
        var saved = String(Lampa.Storage.get('seedpipe_prebuffer', '') || '');
        if (!/^\d+$/.test(saved)) return;
        Lampa.Storage.set('seedpipe_prebuffer', saved === '0' ? 'off' : saved + 's');
    }

    /** "Auto: 12 s", or "Auto: measuring" while the media rate is unknown; '' for a fixed choice. */
    function autoLabel(state) {
        if (!state || !state.auto) return '';
        var known = typeof state.seconds === 'number';
        return t('seedpipe_prebuffer_auto') + ': ' +
            (known ? Math.round(state.seconds) + ' ' + t('seedpipe_seconds') : t('seedpipe_prebuffer_measuring'));
    }

    // ------------------------------------------------------------------ API

    /**
     * One API call. `ok(json, xhr)` gets the parsed body (null when empty);
     * `fail(problem)` gets {status, code, detail, retryAfter}.
     */
    function api(method, path, body, ok, fail, timeout) {
        var headers = {};
        // Error details from Seedpipe follow Lampa even when the TV uses another language.
        if (typeof Lampa.Lang.selected === 'function') {
            ['en', 'ru', 'uk', 'be', 'fr', 'zh'].some(function (code) {
                if (!Lampa.Lang.selected([code])) return false;
                headers['Accept-Language'] = code === 'zh' ? 'zh-Hans' : code;
                return true;
            });
        }
        var secret = token();
        if (secret) headers.Authorization = 'Bearer ' + secret;
        var base = server();
        var retries = 0;
        var options = {
            url: base + path,
            type: method,
            headers: headers,
            dataType: 'text',
            timeout: timeout || 30000,
            success: function (text, status, xhr) {
                var json = null;
                if (text) {
                    try {
                        json = JSON.parse(text);
                    } catch (e) {
                        json = null;
                    }
                }
                if (ok) ok(json, xhr);
            },
            error: function (xhr) {
                var problem = problemOf(xhr);
                // No answer at all (not a timeout): the request did not arrive.
                // The TV app's service may be coming back after Android ended
                // it (about a second), so try again before giving up.
                if (!problem.status && xhr.statusText !== 'timeout' && retries < RETRY_DELAYS_MS.length) {
                    setTimeout(function () { $.ajax(options); }, RETRY_DELAYS_MS[retries++]);
                    return;
                }
                if (!fail) return;
                if (problem.status || xhr.statusText === 'timeout') return fail(problem);
                reach(base, function (state) {
                    problem.reach = state;
                    fail(problem);
                });
            }
        };
        if (body !== undefined) {
            options.contentType = 'application/json';
            options.data = JSON.stringify(body);
            options.processData = false;
        }
        return $.ajax(options);
    }

    /** A plain-http address on this device, which an https page may still call. */
    var LOOPBACK = /^http:\/\/(127(\.\d{1,3}){3}|localhost|\[::1\])(:\d+)?(\/|$)/i;

    /** Waits before each retry of a call that got no answer: 6 s in all. */
    var RETRY_DELAYS_MS = [1000, 2000, 3000];

    /**
     * Why `base` gave no answer: 'down' when nothing listens there, 'blocked'
     * when the server answers but the browser keeps the answer from this page
     * (Web apps off, or an origin it does not list), '' when that cannot be
     * told: no fetch, or an https page that may not ask a plain-http server.
     * A no-cors request for the plugin's own file tells them apart: it is
     * served to anyone, and its answer, though unreadable, shows the server.
     */
    function reach(base, done) {
        var mixed = window.location && window.location.protocol === 'https:' && /^http:/i.test(base) && !LOOPBACK.test(base);
        if (mixed || typeof window.fetch !== 'function') return done('');
        var settled = false;
        var settle = function (state) {
            if (settled) return;
            settled = true;
            done(state);
        };
        setTimeout(function () { settle('down'); }, 4000);
        try {
            window.fetch(base + '/seedpipe.js', { mode: 'no-cors', cache: 'no-store' }).then(
                function () { settle('blocked'); },
                function () { settle('down'); }
            );
        } catch (e) {
            settle('');
        }
    }

    function problemOf(xhr) {
        var problem = { status: xhr.status || 0, code: '', detail: '', retryAfter: 0 };
        try {
            var json = JSON.parse(xhr.responseText);
            problem.code = String(json.type || '').replace('urn:seedpipe:problem:', '');
            problem.detail = json.detail || '';
        } catch (e) { /* not a problem document */ }
        problem.location = (xhr.getResponseHeader && xhr.getResponseHeader('Location')) || '';
        var after = parseInt(xhr.getResponseHeader && xhr.getResponseHeader('Retry-After'), 10);
        if (!isNaN(after)) problem.retryAfter = after;
        return problem;
    }

    /** What to tell the user about a failed call. */
    function explain(problem) {
        if (problem.text) return t(problem.text);
        if (!problem.status && problem.reach === 'down') return t('seedpipe_err_down');
        if (!problem.status && problem.reach === 'blocked') return t('seedpipe_err_blocked');
        if (!problem.status) return t('seedpipe_err_unreachable');
        if (problem.status === 401 || problem.code === 'too-many-attempts') {
            return t(takesNoRequests === server() ? 'seedpipe_err_type_token' : 'seedpipe_err_token');
        }
        if (problem.code === 'local-control-only') return t('seedpipe_err_local');
        if (problem.code === 'metadata-timeout' || problem.code === 'metadata-unavailable') return t('seedpipe_err_metadata');
        if (problem.code === 'torrent-fetch-failed') return t('seedpipe_err_fetch') + (problem.detail ? ' (' + problem.detail + ')' : '');
        return problem.detail || ('HTTP ' + problem.status);
    }

    function notify(problem) {
        // Lampa shows a notice as HTML.
        Lampa.Noty.show(escapeHtml(explain(problem)), { style: 'error', time: 6000 });
    }

    // --------------------------------------------------------------- access

    /** A server that takes no access requests: it needs no token, or is older. */
    var takesNoRequests = null;
    /** How often to ask whether access was allowed. */
    var CLAIM_EVERY_MS = 2000;

    /** Whether being allowed in Seedpipe can fix this failure. */
    function needsAccess(problem) {
        return problem.status === 401 || problem.code === 'too-many-attempts' ||
            problem.code === 'local-control-only' || (!problem.status && problem.reach === 'blocked');
    }

    /** Whether the Seedpipe app on this Android TV can be opened by link. */
    function opensApp(base) {
        return LOOPBACK.test(base) && Lampa.Platform.is('android') && !!window.AndroidJS &&
            typeof window.AndroidJS.openBrowser === 'function';
    }

    /**
     * Ask Seedpipe for its token, so that nobody types it: the open modal shows
     * a number, the user selects Allow where Seedpipe shows the same one, and
     * the token is saved here. On the TV Seedpipe runs on, its question opens
     * over Lampa. `ready()` once allowed, or when the server takes no requests.
     */
    function connect(ctx, ready, refused) {
        var base = server();
        ctx.asked = true;
        if (takesNoRequests === base) return ready();
        api('POST', '/api/v1/access/ask', { name: 'Lampa' }, function (asked) {
            if (ctx.cancelled) return;
            if (!asked || !asked.secret) return refused({ status: 0 });
            Lampa.Modal.update($('<div class="broadcast__text"></div>')
                .append($('<div></div>').text(t('seedpipe_asking')))
                .append($('<div></div>').text(t('seedpipe_asking_where')))
                .append($('<div style="font-size:3em;font-weight:bold"></div>').text(asked.code)));
            if (opensApp(base)) {
                try {
                    window.AndroidJS.openBrowser('seedpipe://connect');
                } catch (e) { /* the question also shows in the app and the console */ }
            }
            var claim = function () {
                if (ctx.cancelled) return;
                api('POST', '/api/v1/access/claim', { secret: asked.secret }, function (answer) {
                    if (ctx.cancelled) return;
                    var status = answer && answer.status;
                    if (status === 'pending') return setTimeout(claim, CLAIM_EVERY_MS);
                    if (status !== 'allowed' || !answer.token) return refused({ text: 'seedpipe_err_denied' });
                    Lampa.Storage.set('seedpipe_token', answer.token);
                    Lampa.Modal.update(Lampa.Template.get('modal_loading'));
                    ready();
                }, function (problem) {
                    if (ctx.cancelled) return;
                    refused(problem.status === 404 ? { text: 'seedpipe_err_expired' } : problem);
                });
            };
            setTimeout(claim, CLAIM_EVERY_MS);
        }, function (problem) {
            if (problem.status === 404) takesNoRequests = base;
            if (ctx.cancelled) return;
            // This device's last question still waits, unanswered: ask afresh once it may.
            if (problem.status === 429 && problem.code === 'access-request-waiting') {
                return setTimeout(function () {
                    if (!ctx.cancelled) connect(ctx, ready, refused);
                }, Math.max(1, problem.retryAfter || 10) * 1000);
            }
            if (problem.status !== 404) return refused(problem);
            ready();
        });
    }

    /** Run `start` for a selection, asking for access first when there is no token. */
    function withAccess(ctx, start) {
        ctx.retry = start;
        if (token()) return start();
        connect(ctx, start, function (problem) { fail(ctx, problem); });
    }

    /** Get access in a modal of its own; `back` runs when that did not work out. */
    function connectModal(wake, ready, back) {
        closeSession();
        // Asked for afresh: the server may have been updated or given a token since.
        takesNoRequests = null;
        var enabled = Lampa.Controller.enabled().name;
        var ctx = {
            cancelled: false,
            back: function () {
                Lampa.Controller.toggle(enabled);
                if (back) back();
            }
        };
        session = ctx;
        loadingModal(ctx);
        var ask = function () {
            connect(ctx, function () {
                ctx.cancelled = true;
                Lampa.Modal.close();
                Lampa.Controller.toggle(enabled);
                ready();
            }, function (problem) { fail(ctx, problem); });
        };
        if (wake) whenRunning(ctx, ask);
        else ask();
    }

    // ---------------------------------------------------------------- files

    function extension(name) {
        var dot = name.lastIndexOf('.');
        return dot < 0 ? '' : name.slice(dot + 1).toLowerCase();
    }

    function baseName(file) {
        return file.path[file.path.length - 1] || '';
    }

    /** Natural order: E2 before E10. */
    function naturalKey(text) {
        return text.toLowerCase().replace(/\d+/g, function (digits) {
            return ('0000000000' + digits).slice(-10);
        });
    }

    /** Season and episode from a file's path, as far as its names say. */
    function episodeOf(file, serial) {
        var name = baseName(file);
        var folder = file.path.length > 1 ? file.path[file.path.length - 2] : '';
        var m = name.match(/[Ss](\d{1,2})[ ._-]*[Ee](\d{1,4})/) || name.match(/(?:^|[^\d])(\d{1,2})[xX](\d{1,3})(?:[^\d]|$)/);
        if (m) return { season: parseInt(m[1], 10), episode: parseInt(m[2], 10) };
        if (!serial) return null;
        var e = name.match(/(?:[Ee][Pp]?|[Ee]pisode|[Сс]ерия)[ ._-]*(\d{1,4})/) || name.match(/^(\d{1,3})[ ._-]/);
        if (!e) return null;
        var s = folder.match(/(?:[Ss]eason|[Сс]езон|[Ss])[ ._-]*(\d{1,2})/);
        return { season: s ? parseInt(s[1], 10) : 1, episode: parseInt(e[1], 10) };
    }

    function prettyName(file) {
        var name = baseName(file);
        var dot = name.lastIndexOf('.');
        if (dot > 0) name = name.slice(0, dot);
        return name.replace(/[._]+/g, ' ').replace(/\s+/g, ' ').trim();
    }

    // ------------------------------------------------------------- timeline

    /** Files whose Lampa timeline hash maps to a seedpipe file, for resume sync. */
    var tracked = {};

    function cardTitle(movie) {
        return movie.original_title || movie.original_name || movie.title || movie.name || '';
    }

    /**
     * The Lampa timeline entry for a file: keyed like Lampa's online sources,
     * and linked to the card so progress shows on it whichever source plays.
     */
    function viewFor(ctx, file, ep) {
        var movie = ctx.movie;
        var hash;
        if (movie && movie.id && cardTitle(movie)) {
            hash = ep
                ? Lampa.Utils.hash([ep.season, ep.season > 10 ? ':' : '', ep.episode, cardTitle(movie)].join(''))
                : (ctx.single ? Lampa.Utils.hash(cardTitle(movie)) : Lampa.Utils.hash(cardTitle(movie) + ':' + baseName(file)));
        } else {
            hash = Lampa.Utils.hash('seedpipe:' + ctx.hash + ':' + file.index);
        }
        // Linked to the card only when the file is the card's (an episode, or
        // the one video): extras of a film must not share the film's progress.
        var link = movie && movie.id && Lampa.Timeline.link && (ep || ctx.single)
            ? Lampa.Timeline.link(movie, ep ? ep.season : undefined, ep ? ep.episode : undefined)
            : null;
        var view = Lampa.Timeline.view(hash, link);
        tracked[view.hash] = { hash: ctx.hash, file: file.index, movieKey: movieResumeKey(ctx, ep) };
        return view;
    }

    function movieResumeKey(ctx, ep) {
        var movie = ctx.movie;
        if (!movie.id || !ctx.single || ep || isTv(movie)) return null;
        return [server(), movie.source || Lampa.Storage.field('source') || 'tmdb', movie.id].join('|');
    }

    function releaseResume(ctx, item) {
        var key = movieResumeKey(ctx, item.ep);
        var marks = Lampa.Storage.get('seedpipe_movie_positions', []);
        var mark = key && Array.isArray(marks) && marks.filter(function (entry) {
            return entry.key === key && entry.hash !== ctx.hash;
        })[0];
        return mark && mark.time >= 1 && mark.duration > mark.time && mark.time / mark.duration < 0.95 ? mark : null;
    }

    function rememberMoviePosition(target, entry) {
        if (!target.movieKey || !entry.duration) return;
        var marks = Lampa.Storage.get('seedpipe_movie_positions', []);
        if (!Array.isArray(marks)) marks = [];
        marks = marks.filter(function (mark) { return mark.key !== target.movieKey; });
        marks.unshift({ key: target.movieKey, hash: target.hash, time: entry.time, duration: entry.duration });
        Lampa.Storage.set('seedpipe_movie_positions', marks.slice(0, 100));
    }

    /** Set while the plugin itself updates Lampa's timeline: not a position to send. */
    var echoing = false;

    function localUpdate(view) {
        echoing = true;
        try {
            Lampa.Timeline.update(view);
        } finally {
            echoing = false;
        }
    }

    /**
     * Bring the server's resume mark or watched flag into Lampa when it is
     * ahead. An in-progress mark wins over watched: a file stays watched while
     * it is watched again, and that rewatch is where to resume.
     */
    function seedTimeline(view, file) {
        if (file.resume_position_ms && file.resume_in_progress) {
            var time = Math.round(file.resume_position_ms / 1000);
            var duration = Math.round((file.duration_ms || file.resume_duration_ms || 0) / 1000);
            if (time > (view.time || 0) + 5) {
                view.time = time;
                if (duration) view.duration = duration;
                if (view.duration) view.percent = Math.min(100, Math.round(time / view.duration * 100));
                localUpdate(view);
            }
            return;
        }
        if (file.watched && !(view.percent > 0)) {
            view.percent = 100;
            if (file.duration_ms) view.duration = Math.round(file.duration_ms / 1000);
            view.time = view.duration || 0;
            localUpdate(view);
        }
    }

    var pending = {};
    var lastSent = {};

    function sendResume(timelineHash) {
        var entry = pending[timelineHash];
        if (!entry) return;
        var target = entry.target;
        delete pending[timelineHash];
        lastSent[timelineHash] = Date.now();
        rememberMoviePosition(target, entry);
        var body = { position_ms: Math.max(0, Math.round(entry.time * 1000)) };
        if (entry.duration > 0) body.duration_ms = Math.round(entry.duration * 1000);
        // 409 without persistence: nothing to keep, nothing to tell.
        api('PUT', '/api/v1/torrents/' + target.hash + '/files/' + target.file + '/resume', body);
    }

    function followTimeline() {
        Lampa.Timeline.listener.follow('update', function (e) {
            var hash = e.data && e.data.hash;
            if (echoing || !tracked[hash] || !e.data.road) return;
            pending[hash] = {
                time: e.data.road.time || 0,
                duration: e.data.road.duration || 0,
                target: tracked[hash]
            };
            if (Date.now() - (lastSent[hash] || 0) >= RESUME_EVERY_MS) sendResume(hash);
        });
        var flush = function () {
            for (var hash in pending) if (pending.hasOwnProperty(hash)) sendResume(hash);
        };
        Lampa.Player.listener.follow('destroy', flush);
        Lampa.Player.listener.follow('external', function () { setTimeout(flush, 1000); });
    }

    // ------------------------------------------------------------- playback

    /** The torrent list's "mark as watched" callback for the start it precedes. */
    var openedCallback = null;
    var session = null;
    /** The session an intercepted start just opened, for Lampa.Torrent.back that follows. */
    var justStarted = null;

    function closeSession() {
        if (session) session.cancelled = true;
        session = null;
    }

    /** `url` without the Lampa account's email, which Lampa's TMDB proxy adds to every image address. */
    function withoutEmail(url) {
        var parts = url.split('?');
        if (parts.length < 2) return url;
        var kept = parts.slice(1).join('?').split('&').filter(function (pair) { return !/^email(=|$)/i.test(pair); });
        return parts[0] + (kept.length ? '?' + kept.join('&') : '');
    }

    /**
     * The TMDB path of a poster address on TMDB or a mirror of it, or undefined. A card with
     * it gets its image the way Lampa's own cards do: through Lampa's TMDB proxy setting and
     * mirrors, so it shows where TMDB is blocked.
     */
    function tmdbPoster(url) {
        var path = /^https?:\/\/[^?#]+\/t\/p\/(?:w\d+|original)(\/[\w-]+\.\w+)(?:[?#]|$)/.exec(url || '');
        return path ? path[1] : undefined;
    }

    /** Register `link` with seedpipe, waiting while a magnet resolves. */
    /** An add request for `link`, with what the Lampa card says about it. */
    function addBody(link, movie) {
        movie = movie || {};
        var body = { link: link };
        var title = movie.title || movie.name;
        if (title) body.title = String(title).slice(0, 500);
        var original = movie.original_title || movie.original_name;
        if (original) body.original_title = String(original).slice(0, 500);
        if (movie.img && /^https?:\/\//.test(movie.img) && movie.img.length < 2000) body.poster_url = withoutEmail(movie.img);
        if (movie.id) body.category = isTv(movie) ? 'series' : 'movie';
        var page = cardPage(movie);
        if (page) body.description_url = page;
        return body;
    }

    function register(ctx, link, done) {
        var body = addBody(link, ctx.movie);
        if (ctx.temporary) body.temporary = true;
        var started = Date.now();
        var attempt = function () {
            if (ctx.cancelled) return;
            api('POST', '/api/v1/torrents', body, function (json) {
                if (!ctx.cancelled) done(json.info_hash);
            }, function (problem) {
                if (ctx.cancelled) return;
                // A magnet still resolving: its add job, to cancel if the user leaves.
                if (problem.status === 503 && /^\/api\/v1\/adds\//.test(problem.location)) ctx.addJob = problem.location;
                if (problem.status === 503 && Date.now() - started < RESOLVE_LIMIT_MS) {
                    var waited = Math.round((Date.now() - started) / 1000);
                    Lampa.Modal.update($('<div class="broadcast__text"></div>').text(t('seedpipe_resolving') + ' ' + waited + ' ' + t('seedpipe_seconds')));
                    setTimeout(attempt, Math.max(1, problem.retryAfter || 3) * 1000);
                    return;
                }
                cancelAdd(ctx);
                fail(ctx, problem);
            }, 60000);
        };
        attempt();
    }

    /** Stop the server fetching a magnet's metadata the user no longer waits for. */
    function cancelAdd(ctx) {
        if (ctx.addJob && !ctx.hash) api('DELETE', ctx.addJob, undefined);
        ctx.addJob = null;
    }

    function fail(ctx, problem) {
        if (ctx.cancelled) return;
        // Once per selection: be let in, then go on with what was selected.
        if (ctx.retry && !ctx.asked && needsAccess(problem)) {
            return connect(ctx, ctx.retry, function (refusal) { fail(ctx, refusal); });
        }
        Lampa.Modal.update(Lampa.Template.get('error', { title: escapeHtml(t('title_error')), text: escapeHtml(explain(problem)) }));
    }

    function loadingModal(ctx) {
        // A file list left behind the player (it returns there) gives way.
        if ($('.modal').length) Lampa.Modal.close();
        Lampa.Modal.open({
            title: '',
            html: Lampa.Template.get('modal_loading'),
            size: 'large',
            mask: true,
            onBack: function () {
                ctx.cancelled = true;
                cancelAdd(ctx);
                Lampa.Modal.close();
                if (typeof ctx.back === 'function') ctx.back();
                else Lampa.Controller.toggle(ctx.back || 'content');
            }
        });
    }

    /** Only an explicit local playback request may wake the Android service. */
    function whenRunning(ctx, ready) {
        var base = server();
        if (!opensApp(base)) return ready();

        // The script is public even with Web apps off. Probe without credentials
        // so neither a refused token nor a slow torrent add can cause a launch.
        var polls = 0;
        var probe = function () {
            if (ctx.cancelled) return;
            $.ajax({
                type: 'HEAD', url: base + '/seedpipe.js', cache: false, timeout: 1500,
                success: function () { if (!ctx.cancelled) ready(); },
                error: function (xhr) {
                    if (ctx.cancelled) return;
                    if (xhr.status || xhr.statusText === 'timeout') return ready();
                    if (!polls) {
                        try {
                            // With a token `start` just wakes the engine; without one `connect`
                            // wakes it and shows the access question.
                            window.AndroidJS.openBrowser(token() ? 'seedpipe://start' : 'seedpipe://connect');
                        } catch (e) {
                            return fail(ctx, { reach: 'down' });
                        }
                        Lampa.Modal.update($('<div class="broadcast__text"></div>').text(t('seedpipe_starting')));
                    }
                    if (++polls > 20) return fail(ctx, { reach: 'down' });
                    setTimeout(probe, 500);
                }
            });
        };
        probe();
    }

    /**
     * Play `link` (a magnet, info hash or .torrent URL) for the Lampa card
     * `movie`: register it, list its videos, then play the chosen one.
     */
    function play(link, movie, back, opened, prepare) {
        if (!link) {
            Lampa.Noty.show(t('seedpipe_no_link'));
            return null;
        }
        closeSession();
        var ctx = { movie: movie || {}, back: back, opened: opened || null, cancelled: false, prepare: !!prepare, temporary: !keeping(), link: link };
        session = ctx;
        loadingModal(ctx);
        whenRunning(ctx, function () {
            withAccess(ctx, function () {
                register(ctx, link, function (hash) {
                    ctx.hash = hash;
                    showFiles(ctx);
                });
            });
        });
        return ctx;
    }

    /** Open a torrent seedpipe already has, by info hash. */
    function openRegistered(hash, movie, fileIndex, back) {
        closeSession();
        var ctx = { movie: movie || {}, hash: hash, back: back, cancelled: false, focusFile: fileIndex };
        session = ctx;
        loadingModal(ctx);
        whenRunning(ctx, function () {
            withAccess(ctx, function () { showFiles(ctx); });
        });
    }

    function showFiles(ctx) {
        api('GET', '/api/v1/torrents/' + ctx.hash + '/files', undefined, function (files) {
            if (ctx.cancelled) return;
            var serial = !!(ctx.movie.original_name || ctx.movie.number_of_seasons);
            var videos = (files || []).filter(function (f) {
                return VIDEO.indexOf(extension(baseName(f))) >= 0;
            });
            videos.sort(function (a, b) {
                var ka = naturalKey(a.path.join('/'));
                var kb = naturalKey(b.path.join('/'));
                return ka < kb ? -1 : ka > kb ? 1 : 0;
            });
            if (!videos.length) {
                Lampa.Modal.update(Lampa.Template.get('error', { title: escapeHtml(t('title_error')), text: escapeHtml(t('seedpipe_no_video')) }));
                return;
            }
            ctx.single = videos.length === 1;
            ctx.files = files;
            var items = videos.map(function (file) {
                var ep = episodeOf(file, serial || videos.length > 1);
                var view = viewFor(ctx, file, ep);
                seedTimeline(view, file);
                return { file: file, ep: ep, view: view, title: ep ? ep.episode + ' / ' + prettyName(file) : prettyName(file) };
            });
            ctx.items = items;
            // Nothing plays until the user picks a file, even a torrent's only one.
            renderList(ctx);
        }, function (problem) { fail(ctx, problem); });
    }

    function renderList(ctx) {
        var html = $('<div class="torrent-files"></div>');
        var focus = null;
        ctx.items.forEach(function (item) {
            var row = Lampa.Template.get('torrent_file', {
                title: escapeHtml(item.title),
                exe: escapeHtml(extension(baseName(item.file))),
                size: escapeHtml(Lampa.Utils.bytesToSize(item.file.bytes))
            });
            row.append(Lampa.Timeline.render(item.view));
            item.prepareLabel = $('<div class="torrent-file__size"></div>');
            row.append(item.prepareLabel);
            row.on('hover:enter', function () {
                if (ctx.prepare) {
                    ctx.prepare = false;
                    Lampa.Modal.title(plainText(ctx.movie.title || ctx.movie.name || t('title_files')));
                    prepareItem(ctx, item);
                } else {
                    playItem(ctx, item);
                }
            }).on('hover:long', function () {
                fileMenu(ctx, item);
            });
            html.append(row);
            // The file to go on with (a continue-watching poster's), else the
            // first one with progress, is focused but not played.
            if (ctx.focusFile !== undefined ? item.file.index === ctx.focusFile : !focus && item.view.percent > 0 && item.view.percent < 100) {
                focus = row;
            }
        });
        Lampa.Modal.title(ctx.prepare ? t('seedpipe_prepare') : plainText(ctx.movie.title || ctx.movie.name || t('title_files')));
        Lampa.Modal.update(html);
        if (focus) Lampa.Controller.collectionFocus(focus, Lampa.Modal.scroll().render());
    }

    function fileMenu(ctx, item) {
        var enabled = Lampa.Controller.enabled().name;
        var mark = releaseResume(ctx, item);
        var menu = [
            { title: t('seedpipe_details'), details: true },
            { title: t('seedpipe_prepare'), prepare: true },
            { title: t('seedpipe_mark_watched'), watched: true },
            { title: t('seedpipe_mark_unwatched'), reset: true }
        ];
        if (mark) menu.unshift({ title: t('seedpipe_resume_release'), resumeRelease: true });
        if (Lampa.Platform.is('android')) menu.push({ title: t('player_lauch') + ' - Android', player: 'android' });
        if (Lampa.Platform.is('webos')) menu.push({ title: t('player_lauch') + ' - WebOS', player: 'webos' });
        menu.push({ title: t('player_lauch') + ' - Lampa', player: 'lampa' });
        Lampa.Select.show({
            title: t('title_action'),
            items: menu,
            onBack: function () { Lampa.Controller.toggle(enabled); },
            onSelect: function (choice) {
                var path = '/api/v1/torrents/' + ctx.hash + '/files/' + item.file.index;
                var view = item.view;
                if (choice.watched) {
                    view.percent = 100;
                    view.time = view.duration || 0;
                    localUpdate(view);
                    api('PUT', path + '/watched', undefined);
                }
                if (choice.reset) {
                    view.percent = 0;
                    view.time = 0;
                    localUpdate(view);
                    api('DELETE', path + '/watched', undefined);
                    api('DELETE', path + '/resume', undefined);
                }
                Lampa.Controller.toggle(enabled);
                if (choice.resumeRelease) confirmReleaseResume(ctx, item, mark, enabled);
                if (choice.details) mediaDetails(ctx, item, enabled);
                if (choice.prepare) {
                    ctx.prepare = false;
                    Lampa.Modal.title(plainText(ctx.movie.title || ctx.movie.name || t('title_files')));
                    prepareItem(ctx, item);
                }
                if (choice.player) {
                    Lampa.Player.runas(choice.player);
                    playItem(ctx, item);
                }
            }
        });
    }

    function confirmReleaseResume(ctx, item, mark, controller) {
        var path = '/api/v1/torrents/' + ctx.hash + '/files/' + item.file.index + '/info';
        var offer = function (info) {
            if (ctx.cancelled) return;
            var duration = (info && info.duration_ms || item.file.duration_ms || item.file.resume_duration_ms || 0) / 1000;
            if (duration && (Math.abs(duration - mark.duration) > 30 || mark.time >= duration)) {
                Lampa.Noty.show(t('seedpipe_duration_differs'));
                return;
            }
            var time = Math.floor(mark.time);
            var stamp = [Math.floor(time / 3600), Math.floor(time / 60) % 60, time % 60]
                .map(function (part) { return ('0' + part).slice(-2); }).join(':');
            Lampa.Select.show({
                title: t('seedpipe_same_cut'),
                items: [{ title: t('seedpipe_resume_release') + ' ' + stamp }],
                onBack: function () { Lampa.Controller.toggle(controller); },
                onSelect: function () {
                    Lampa.Controller.toggle(controller);
                    playItem(ctx, item, { time: mark.time, duration: duration || mark.duration });
                }
            });
        };
        api('GET', path, undefined, offer, function () { offer(null); });
    }

    function showMediaDetails(item, info, controller) {
        var labels = { video: 'seedpipe_details_video', audio: 'seedpipe_details_audio', subtitle: 'seedpipe_details_subtitle' };
        var rows = [];
        if (info && info.container) rows.push({ title: escapeHtml(info.container) });
        (info && info.tracks || []).forEach(function (track) {
            if (!Object.prototype.hasOwnProperty.call(labels, track.kind)) return;
            var dimensions = track.width && track.height ? track.width + '×' + track.height : '';
            var details = [track.codec, track.language, track.name, dimensions, track.hdr_transfer].filter(Boolean).join(' · ');
            rows.push({ title: escapeHtml(t(labels[track.kind]) + (details ? ' · ' + details : '')) });
        });
        if (!info || !info.tracks || !info.tracks.length) rows.push({ title: t('seedpipe_details_missing') });
        (item.file.subtitles || []).forEach(function (sub) {
            rows.push({ title: escapeHtml(t('seedpipe_details_sidecar') + ' · ' + (sub.label || sub.lang || '')) });
        });
        var back = function () { Lampa.Controller.toggle(controller); };
        Lampa.Select.show({ title: t('seedpipe_details'), items: rows, onBack: back, onSelect: back });
    }

    function mediaDetails(ctx, item, controller) {
        var path = '/api/v1/torrents/' + ctx.hash + '/files/' + item.file.index;
        var stopped = false;
        var probe = null;
        var timer = null;
        var deadline = Date.now() + 8000;
        var finish = function (info, display) {
            if (stopped) return;
            stopped = true;
            clearTimeout(timer);
            if (probe) api('DELETE', probe, undefined);
            Lampa.Loading.stop();
            if (display && !ctx.cancelled) showMediaDetails(item, info, controller);
        };
        var read = function () {
            if (stopped) return;
            if (ctx.cancelled) return finish(null, false);
            api('GET', path + '/info', undefined, function (info) {
                if (stopped) return;
                var ext = extension(baseName(item.file));
                if (info.tracks || (ext !== 'mkv' && ext !== 'webm') || Date.now() >= deadline) {
                    return finish(info, true);
                }
                if (probe) {
                    timer = setTimeout(read, 500);
                    return;
                }
                api('POST', path + '/prebuffer', { start_bytes: 0, seconds: 1, new_session: true }, function (state) {
                    var sessionPath = path + '/prebuffer/' + state.session_id;
                    if (stopped) {
                        api('DELETE', sessionPath, undefined);
                        return;
                    }
                    probe = sessionPath;
                    timer = setTimeout(read, 500);
                }, function () { finish(info, true); }, 5000);
            }, function () { finish(null, true); }, 5000);
        };
        Lampa.Loading.start(function () {
            finish(null, false);
            Lampa.Controller.toggle(controller);
        });
        read();
    }

    function prepareItem(ctx, item) {
        if (ctx.cancelled || ctx.starting || item.preparation) return;
        var path = '/api/v1/torrents/' + ctx.hash + '/files/' + item.file.index + '/prebuffer';
        var preparation = {};
        var deadline = Date.now() + 30000;
        item.preparation = preparation;
        item.prepareLabel.text(t('seedpipe_preparing'));
        var active = function () { return !ctx.cancelled && item.preparation === preparation; };
        var show = function (state) {
            if (!active()) return;
            if (state.ready) {
                item.prepareLabel.text(t('seedpipe_prepared'));
                setTimeout(function () {
                    if (active()) {
                        item.preparation = null;
                        item.prepareLabel.text('');
                    }
                }, 50000);
                return;
            }
            if (Date.now() >= deadline) {
                item.preparation = null;
                item.prepareLabel.text(t('seedpipe_prepare_waiting'));
                return;
            }
            var percent = Math.max(0, Math.min(100, Math.round(state.percent || 0)));
            item.prepareLabel.text(t('seedpipe_preparing') + ' ' + percent + '%');
            setTimeout(function () {
                if (active()) api('GET', path, undefined, show, failed, 5000);
            }, 1000);
        };
        var failed = function (problem) {
            if (!active()) return;
            item.preparation = null;
            item.prepareLabel.text('');
            notify(problem);
        };
        var offset = item.file.resume_in_progress ? item.file.resume_offset || 0 : 0;
        api('POST', path, { start_bytes: offset, seconds: prebufferSeconds() || 'auto' }, show, failed);
    }

    /** Ask seedpipe for a signed URL, wait for the buffer, then hand it to Lampa's player. */
    /** Stop the server warming a file the user no longer waits for. */
    function cancelWarm(ctx, item) {
        api('DELETE', '/api/v1/torrents/' + ctx.hash + '/files/' + item.file.index + '/prebuffer', undefined);
    }

    function playItem(ctx, item, resume) {
        if (ctx.cancelled) return;
        // One start at a time: a second OK while this one runs does nothing.
        if (ctx.starting) return;
        item.preparation = null;
        item.prepareLabel.text('');
        var attempt = {};
        ctx.starting = attempt;
        var release = function () {
            if (ctx.starting === attempt) ctx.starting = null;
        };
        Lampa.Loading.start(function () {
            attempt.aborted = true;
            release();
            Lampa.Loading.stop();
        });
        var body = { link: ctx.hash, file: item.file.index, prebuffer_seconds: prebufferSeconds(), ttl_seconds: LINK_TTL };
        var source = String(ctx.link || '');
        if (ctx.temporary) {
            // Removed after a long stop at the file list: added again, still
            // not kept, from the magnet with its trackers when there is one.
            body.temporary = true;
            if (/^magnet:/i.test(source)) body.link = source;
        }
        if (resume && item.file.bytes > 0) {
            body.start_bytes = Math.min(item.file.bytes - 1, Math.floor(item.file.bytes * resume.time / resume.duration));
        }
        var failed = function (problem) {
            if (attempt.aborted) return;
            Lampa.Loading.stop();
            release();
            notify(problem);
        };
        var send = function () {
            api('POST', '/api/v1/play', body, function (play) {
                if (attempt.aborted) {
                    if (play && play.prebuffer) cancelWarm(ctx, item);
                    return;
                }
                Lampa.Loading.stop();
                if (ctx.cancelled) return release();
                var start = function () {
                    release();
                    launch(ctx, item, play, resume);
                };
                if (play.prebuffer && !play.prebuffer.ready) buffer(ctx, item, play, start, release);
                else start();
            }, failed, 90000);
        };
        // A .torrent URL is fetched again only when the temporary torrent
        // was removed: its hash alone would lose the file's trackers.
        if (ctx.temporary && /^https?:/i.test(source)) {
            api('GET', '/api/v1/torrents/' + ctx.hash, undefined, function () {
                if (!attempt.aborted) send();
            }, function (problem) {
                if (attempt.aborted) return;
                if (problem.status !== 404) return send();
                var add = addBody(source, ctx.movie);
                add.temporary = true;
                api('POST', '/api/v1/torrents', add, function () {
                    if (!attempt.aborted) send();
                }, failed, 60000);
            });
        } else {
            send();
        }
    }

    function buffer(ctx, item, play, done, release) {
        var stopped = false;
        var timer = null;
        var warned = false;
        var lastReady = -1;
        var lastChange = Date.now();
        var path = '/api/v1/torrents/' + ctx.hash + '/files/' + item.file.index + '/prebuffer/' + play.prebuffer.session_id;
        var stop = function () {
            stopped = true;
            clearTimeout(timer);
            Lampa.Loading.stop();
            release();
        };
        var finish = function () {
            if (stopped) return;
            stop();
            done();
        };
        // Back on the buffer screen: the user gave up on this file.
        Lampa.Loading.start(function () {
            if (!stopped) cancelWarm(ctx, item);
            stop();
        }, autoLabel(play.prebuffer), { media: { title: plainText(item.title), card: ctx.movie, img: ctx.movie.img } });
        var peers = { active: 0, known: 0, seeders: 0 };
        var label = autoLabel(play.prebuffer);
        var show = function (state) {
            // Auto re-decides each second: name its choice under the progress.
            var now = autoLabel(state);
            if (now !== label && Lampa.Loading.setText) Lampa.Loading.setText(now);
            label = now;
            if (state.ready_bytes > lastReady) {
                lastReady = state.ready_bytes;
                lastChange = Date.now();
            }
            if (state.health === 'too_slow' && !warned) {
                warned = true;
                Lampa.Noty.show(t('seedpipe_too_slow'));
            }
            Lampa.Loading.setProgress(state.percent, {
                speed: Lampa.Utils.bytesToSize((state.download_bytes_per_sec || 0) * 8, true),
                active_peers: peers.active,
                total_peers: Math.max(peers.known, peers.active),
                seeders: peers.seeders,
                preloaded: state.ready_bytes || 0,
                preload_size: state.target_bytes || 0,
                eta: state.eta_ms === null || state.eta_ms === undefined ? null : state.eta_ms / 1000
            });
        };
        var tick = function () {
            if (stopped || ctx.cancelled) return stop();
            api('GET', '/api/v1/torrents/' + ctx.hash, undefined, function (torrent) {
                if (torrent) peers = { active: torrent.peers || 0, known: torrent.known_peers || 0, seeders: torrent.connected_seeders || 0 };
            });
            api('GET', path, undefined, function (state) {
                if (stopped) return;
                show(state);
                // Ready, or stuck for 30 s: start anyway, the player waits on its own.
                if (state.ready || Date.now() - lastChange > 30000) return finish();
                timer = setTimeout(tick, 1000);
            }, function (problem) {
                if (stopped) return;
                // The session ended (the player took over, or it lapsed), or the
                // server stays unreachable: just play. A passing error retries.
                if (problem.status === 404 || Date.now() - lastChange > 30000) return finish();
                timer = setTimeout(tick, 1000);
            }, 5000);
        };
        show(play.prebuffer);
        timer = setTimeout(tick, 1000);
    }

    /** The playback credential from a signed URL: valid for every file of the torrent when from the playlist. */
    function credential(url) {
        var at = url.indexOf('?');
        return at < 0 ? '' : url.slice(at + 1);
    }

    function originOf(url) {
        var m = /^(https?:\/\/[^\/]+)/.exec(url);
        return m ? m[1] : server();
    }

    function subtitlesFor(file, origin, query) {
        var subs = (file.subtitles || []).map(function (s, index) {
            return { label: plainText(s.label || s.lang || ('#' + (index + 1))), url: origin + s.url + (s.url.indexOf('?') < 0 ? '?' : '&') + query, index: index };
        });
        return subs.length ? subs : false;
    }

    function launch(ctx, item, play, resume) {
        if (ctx.cancelled) return;
        var selectedTimeline = item.view;
        if (resume || releaseResume(ctx, item)) {
            // Lampa shares the movie timeline across releases. Use this file's
            // position unless the user confirmed carrying over the other one.
            var time = resume ? resume.time : play.resume_position_ms / 1000 || 0;
            var duration = resume ? resume.duration : (item.file.duration_ms || item.file.resume_duration_ms || 0) / 1000;
            selectedTimeline = {};
            Object.keys(item.view).forEach(function (key) { selectedTimeline[key] = item.view[key]; });
            selectedTimeline.time = time;
            selectedTimeline.duration = duration;
            selectedTimeline.percent = duration ? Math.min(100, Math.round(time / duration * 100)) : 0;
        }
        var origin = originOf(play.url);
        // Root-relative when the server cannot tell its own origin (a proxy that names no host).
        var mainUrl = /^\//.test(play.url) ? server() + play.url : play.url;
        var query = credential(play.playlist);
        var entry = function (it, url) {
            var data = {
                url: url,
                title: plainText(it.title),
                card: ctx.movie,
                timeline: it === item ? selectedTimeline : it.view,
                torrent_hash: ctx.hash,
                subtitles: subtitlesFor(it.file, origin, query)
            };
            if (it.ep) {
                data.season = it.ep.season;
                data.episode = it.ep.episode;
            }
            return data;
        };
        var playlist = ctx.items.map(function (it) {
            if (it === item) return entry(it, mainUrl);
            var stream = it.file.stream;
            return entry(it, origin + stream + (stream.indexOf('?') < 0 ? '?' : '&') + query);
        });
        var data = entry(item, mainUrl);
        // External players (Android, desktop) take the episodes from here;
        // Lampa's own player from Player.playlist below.
        data.playlist = playlist;
        // A card rebuilt from what seedpipe kept is too thin for Lampa's history.
        if (ctx.movie.id && !ctx.movie.seedpipe_partial) Lampa.Favorite.add('history', ctx.movie, 100);
        claimTorrentServer(origin);
        Lampa.Player.play(data);
        Lampa.Player.callback(function () {
            Lampa.Controller.toggle('modal');
        });
        Lampa.Player.playlist(playlist);
        if (ctx.opened) {
            var callback = ctx.opened;
            ctx.opened = null;
            callback();
        }
    }

    // ------------------------------------------------------------- library

    var TMDB_PAGE = /^https:\/\/www\.themoviedb\.org\/(movie|tv)\/(\d+)$/;

    function isTv(movie) {
        return !!(movie.original_name || movie.number_of_seasons || movie.first_air_date);
    }

    /**
     * The card's page in this Lampa (`?card=ID&media=movie|tv&source=…`, the
     * address Lampa itself shows for a card), kept with the torrent as its
     * description link. Where Lampa runs from no web address (a file: page
     * in an app), the TMDB page instead, for TMDB and CUB cards.
     */
    function cardPage(movie) {
        if (!movie || !movie.id || !/^[\w-]+$/.test(String(movie.id))) return '';
        var media = isTv(movie) ? 'tv' : 'movie';
        var source = String(movie.source || Lampa.Storage.field('source') || 'tmdb');
        var origin = window.location.protocol + '//' + window.location.host;
        if (/^https?:$/.test(window.location.protocol) && window.location.host) {
            return origin + window.location.pathname + '?card=' + encodeURIComponent(movie.id) +
                '&media=' + media + '&source=' + encodeURIComponent(source);
        }
        if ((source === 'tmdb' || source === 'cub') && /^\d+$/.test(String(movie.id))) {
            return 'https://www.themoviedb.org/' + media + '/' + movie.id;
        }
        return '';
    }

    /** Card id, media and source from a description link `cardPage` wrote. */
    function cardLink(url) {
        url = String(url || '');
        var tmdb = TMDB_PAGE.exec(url);
        if (tmdb) return { id: tmdb[2], media: tmdb[1], source: 'tmdb' };
        var query = url.split('#')[0].split('?')[1];
        if (!/^https?:\/\//.test(url) || !query) return null;
        var found = {};
        query.split('&').forEach(function (pair) {
            var at = pair.indexOf('=');
            if (at > 0) {
                try {
                    found[pair.slice(0, at)] = decodeURIComponent(pair.slice(at + 1).replace(/\+/g, ' '));
                } catch (e) { /* not ours */ }
            }
        });
        if (!found.card || !/^[\w-]+$/.test(found.card) || (found.media !== 'movie' && found.media !== 'tv')) return null;
        return { id: found.card, media: found.media, source: found.source || 'tmdb' };
    }

    /** The Lampa card a torrent was added for, rebuilt from what seedpipe kept. */
    function cardOf(torrent) {
        var title = torrent.title || torrent.display_title || torrent.name;
        var movie = { title: title, img: torrent.poster_url, poster: torrent.poster_url };
        var path = tmdbPoster(torrent.poster_url);
        if (path) movie.poster_path = path;
        var link = cardLink(torrent.description_url);
        if (link) {
            movie.seedpipe_partial = true;
            movie.id = /^\d+$/.test(link.id) ? parseInt(link.id, 10) : link.id;
            movie.source = link.source;
            if (link.media === 'tv') {
                movie.name = title;
                movie.original_name = torrent.original_title || title;
            } else {
                movie.original_title = torrent.original_title || title;
            }
        }
        return movie;
    }

    /**
     * Seedpipe's torrents as a page of posters, like Lampa's own torrent
     * list: what is being watched first (it opens on that file), then the
     * rest, newest first.
     */
    function TorrentsPage(object) {
        object.params = object.params || {};
        object.params.empty = { title: t('seedpipe_empty'), descr: t('seedpipe_empty_descr') };
        var page = Lampa.Maker.make('Category', object);
        var cardModules = Lampa.Maker.module('Card').only('Card', 'Release', 'Callback');
        page.use({
            onCreate: function () {
                var self = this;
                var asked = false;
                // A late answer must not ask over what the user went on to.
                var left = function () {
                    var active = Lampa.Activity.active();
                    return !!(active && active.activity && object.activity && active.activity !== object.activity);
                };
                var connectFirst = function () {
                    asked = true;
                    connectModal(false, load, function () { self.empty(); });
                };
                var failed = function (problem) {
                    if (!asked && !left() && needsAccess(problem)) return connectFirst();
                    notify(problem);
                    self.empty();
                };
                var load = function () {
                    api('GET', '/api/v1/resume', undefined, function (resume) {
                        api('GET', '/api/v1/torrents?sort=added&order=desc&limit=500', undefined, function (torrents) {
                            var byHash = {};
                            (torrents || []).forEach(function (torrent) { byHash[torrent.info_hash] = torrent; });
                            var seen = {};
                            var cards = [];
                            var add = function (torrent, file) {
                                if (!torrent || seen[torrent.info_hash]) return;
                                seen[torrent.info_hash] = true;
                                var movie = cardOf(torrent);
                                cards.push({
                                    title: movie.title,
                                    original_title: movie.original_title,
                                    original_name: movie.original_name,
                                    poster: torrent.poster_url,
                                    img: torrent.poster_url,
                                    poster_path: movie.poster_path,
                                    release_date: '',
                                    hash: torrent.info_hash,
                                    file: file,
                                    movie: movie,
                                    params: { module: cardModules }
                                });
                            };
                            (resume || []).forEach(function (entry) {
                                add(byHash[entry.info_hash] || entry, entry.file_index);
                            });
                            (torrents || []).forEach(function (torrent) { if (!torrent.temporary) add(torrent); });
                            if (cards.length) self.build({ results: cards });
                            else self.empty();
                        }, failed);
                    }, failed);
                };
                if (token() || takesNoRequests === server()) load();
                // Lampa starts the page right after this, which closes an open modal.
                else setTimeout(function () { if (!left()) connectFirst(); }, 0);
            },
            onInstance: function (item, data) {
                item.use({
                    onEnter: function () {
                        if (!this.disabled) openRegistered(data.hash, data.movie, data.file, 'content');
                    },
                    onFocus: function () {
                        Lampa.Background.change(Lampa.Utils.cardImgBackground(data));
                    },
                    onLong: function () {
                        if (this.disabled) return;
                        var card = this;
                        var enabled = Lampa.Controller.enabled().name;
                        var menu = [];
                        if (data.movie.id) {
                            menu.push({
                                title: t('title_card'),
                                onSelect: function () {
                                    Lampa.Router.call('full', data.movie);
                                }
                            });
                        }
                        menu.push({
                            title: t('seedpipe_delete'),
                            subtitle: t('seedpipe_delete_descr'),
                            onSelect: function () {
                                // Removing drops its resume and watched marks too: ask first.
                                Lampa.Select.show({
                                    title: plainText(data.title),
                                    items: [{ title: t('seedpipe_delete'), remove: true }, { title: t('cancel') }],
                                    onBack: function () { Lampa.Controller.toggle(enabled); },
                                    onSelect: function (choice) {
                                        Lampa.Controller.toggle(enabled);
                                        if (!choice.remove) return;
                                        api('DELETE', '/api/v1/torrents/' + data.hash, undefined, function () {
                                            card.disable();
                                            Lampa.Noty.show(t('seedpipe_deleted'));
                                        }, notify);
                                    }
                                });
                            }
                        });
                        Lampa.Select.show({
                            title: t('title_action'),
                            items: menu,
                            onBack: function () { Lampa.Controller.toggle(enabled); }
                        });
                    }
                });
            }
        });
        return page;
    }

    /** Lampa's own torrent list page, kept to restore it when Seedpipe stops replacing it. */
    var lampaTorrentsPage = null;
    var menuButton = null;

    /**
     * Lampa's menu editor keeps the order of menu entries by their text and
     * puts entries it has not seen last: the first time, file Seedpipe's
     * just before Lampa's torrents entry. Once there, a move in the editor wins.
     */
    function placeInMenuOrder(before) {
        try {
            var order = Lampa.Storage.get('menu_sort', '[]');
            var name = t('seedpipe_name');
            if (!Array.isArray(order) || !order.length || order.indexOf(name) >= 0) return;
            var at = order.indexOf(before);
            if (at < 0) return;
            order.splice(at, 0, name);
            Lampa.Storage.set('menu_sort', order);
        } catch (e) { /* the editor's own order then applies */ }
    }

    /** Lampa 3 builds pages with Lampa.Maker; older Lampa gets a plain list instead. */
    function hasPages() {
        return !!(Lampa.Maker && typeof Lampa.Maker.make === 'function' && typeof Lampa.Maker.module === 'function');
    }

    /** Seedpipe's torrents as a simple list, for Lampa without Lampa.Maker. */
    function torrentList(asked) {
        if (!asked && !token() && takesNoRequests !== server()) {
            return connectModal(false, function () { torrentList(true); });
        }
        var enabled = Lampa.Controller.enabled().name;
        api('GET', '/api/v1/torrents?sort=added&order=desc&limit=200', undefined, function (torrents) {
            var items = (torrents || []).filter(function (torrent) { return !torrent.temporary; }).map(function (torrent) {
                // Lampa renders Select items through a template: markup.
                return { title: escapeHtml(torrent.title || torrent.name), subtitle: escapeHtml(Lampa.Utils.bytesToSize(torrent.size_bytes)), torrent: torrent };
            });
            if (!items.length) items.push({ title: t('seedpipe_empty'), empty: true });
            Lampa.Select.show({
                title: t('seedpipe_name'),
                items: items,
                onBack: function () { Lampa.Controller.toggle(enabled); },
                onSelect: function (item) {
                    if (item.empty) return Lampa.Controller.toggle(enabled);
                    openRegistered(item.torrent.info_hash, cardOf(item.torrent), undefined, enabled);
                }
            });
        }, function (problem) {
            if (asked || !needsAccess(problem)) return notify(problem);
            connectModal(false, function () { torrentList(true); });
        });
    }

    function replacingMyTorrents() {
        return Lampa.Storage.field('seedpipe_mytorrents') !== false;
    }

    /**
     * Seedpipe's page in place of Lampa's "My torrents", or as its own menu
     * entry just before it (when not replacing, or when Lampa shows none).
     */
    function placePages() {
        if (lampaTorrentsPage === null) lampaTorrentsPage = Lampa.Component.get('mytorrents') || false;
        var pages = hasPages();
        var replace = pages && replacingMyTorrents();
        if (replace) Lampa.Component.add('mytorrents', TorrentsPage);
        else if (lampaTorrentsPage) Lampa.Component.add('mytorrents', lampaTorrentsPage);
        if (!menuButton) {
            menuButton = Lampa.Menu.addButton(ICON, t('seedpipe_name'), function () {
                if (pages) Lampa.Router.call('seedpipe', { title: t('seedpipe_name') });
                else torrentList();
            }).attr('data-action', 'seedpipe');
        }
        // The menu may not be in the page yet when plugins start: search its own element.
        var menu = typeof Lampa.Menu.render === 'function' ? Lampa.Menu.render() : $('.menu');
        var lampaItem = menu.find('.menu__item[data-action="mytorrents"]');
        if (lampaItem.length) {
            lampaItem.first().before(menuButton);
            placeInMenuOrder(lampaItem.first().find('.menu__text').text().trim());
        }
        menuButton.toggleClass('hide', replace && lampaItem.length > 0);
    }

    // --------------------------------------------------------------- set up

    function settings() {
        Lampa.SettingsApi.addComponent({ component: 'seedpipe', name: 'Seedpipe', icon: ICON });
        Lampa.SettingsApi.addParam({
            component: 'seedpipe',
            param: { name: 'seedpipe_url', type: 'input', values: '', default: '', placeholder: SCRIPT_ORIGIN || 'http://127.0.0.1:7373' },
            field: { name: t('seedpipe_url'), description: t('seedpipe_url_descr') }
        });
        Lampa.SettingsApi.addParam({
            component: 'seedpipe',
            param: { name: 'seedpipe_token', type: 'input', values: '', default: '', placeholder: 'XXXX-XXXX' },
            field: { name: t('seedpipe_token'), description: t('seedpipe_token_descr') }
        });
        Lampa.SettingsApi.addParam({
            component: 'seedpipe',
            param: { name: 'seedpipe_intercept', type: 'trigger', default: true },
            field: { name: t('seedpipe_intercept'), description: t('seedpipe_intercept_descr') }
        });
        Lampa.SettingsApi.addParam({
            component: 'seedpipe',
            param: { name: 'seedpipe_mytorrents', type: 'trigger', default: true },
            field: { name: t('seedpipe_mytorrents'), description: t('seedpipe_mytorrents_descr') },
            onChange: function () { placePages(); }
        });
        Lampa.SettingsApi.addParam({
            component: 'seedpipe',
            param: { name: 'seedpipe_keep', type: 'trigger', default: true },
            field: { name: t('seedpipe_keep'), description: t('seedpipe_keep_descr') }
        });
        migratePrebuffer();
        var seconds = { auto: t('seedpipe_prebuffer_auto'), off: t('seedpipe_prebuffer_off') };
        PREBUFFER_CHOICES.forEach(function (n) { seconds[n + 's'] = n + ' ' + t('seedpipe_seconds'); });
        Lampa.SettingsApi.addParam({
            component: 'seedpipe',
            param: { name: 'seedpipe_prebuffer', type: 'select', values: seconds, default: 'auto' },
            field: { name: t('seedpipe_prebuffer'), description: t('seedpipe_prebuffer_descr') }
        });
        Lampa.SettingsApi.addParam({
            component: 'seedpipe',
            param: { name: 'seedpipe_test', type: 'button' },
            field: { name: t('seedpipe_test'), description: 'seedpipe ' + VERSION },
            onChange: function () {
                var check = function (asked) {
                    api('GET', '/api/v1/torrents?limit=1', undefined, function () {
                        Lampa.Noty.show(escapeHtml(t('seedpipe_connected') + ' (' + server() + ')'));
                    }, function (problem) {
                        if (asked || !needsAccess(problem)) return notify(problem);
                        connectModal(true, function () { check(true); });
                    }, 10000);
                };
                if (token()) check(false);
                else connectModal(true, function () { check(true); });
            }
        });
    }

    function hooks() {
        var original = { start: Lampa.Torrent.start, opened: Lampa.Torrent.opened, back: Lampa.Torrent.back };
        // The torrent list hands over a callback (mark the result as watched)
        // just before it starts a torrent; keep it for when Seedpipe plays.
        Lampa.Torrent.opened = function (callback) {
            openedCallback = callback;
            return original.opened.apply(this, arguments);
        };
        Lampa.Torrent.start = function (element, movie) {
            // The callback belongs to this start only, played here or by Lampa.
            var opened = openedCallback;
            openedCallback = null;
            if (!intercepting()) return original.start.apply(this, arguments);
            // Lampa's own flow will not run, so its copy of the callback must not fire later.
            original.opened.call(this, false);
            var ctx = play(element && (element.MagnetUri || element.Link || element.InfoHash),
                movie || (Lampa.Activity.active() || {}).movie, undefined, opened);
            // Some callers (global search) set where Back returns right after starting.
            justStarted = ctx;
            setTimeout(function () { justStarted = null; }, 0);
        };
        Lampa.Torrent.back = function (callback) {
            if (justStarted && original.back) {
                justStarted.back = callback;
                return original.back.call(this, false);
            }
            if (original.back) return original.back.apply(this, arguments);
        };
        Lampa.Listener.follow('torrent', function (e) {
            if (e.type !== 'onlong' || !e.menu) return;
            // With Seedpipe's page as "My torrents", adding to it adds to Seedpipe.
            if (replacingMyTorrents() && hasPages()) {
                e.menu.forEach(function (item) {
                    if (!item || !item.tomy) return;
                    delete item.tomy;
                    item.onSelect = function () {
                        var element = e.element || {};
                        var link = element.MagnetUri || element.Link || element.InfoHash;
                        if (!link) return Lampa.Noty.show(t('seedpipe_no_link'));
                        var body = addBody(link, (Lampa.Activity.active() || {}).movie);
                        var add = function (asked) {
                            api('POST', '/api/v1/torrents', body, function () {
                                Lampa.Noty.show(t('seedpipe_added'));
                            }, function (problem) {
                                // Still resolving: the server keeps going and registers it.
                                if (problem.status === 503) Lampa.Noty.show(t('seedpipe_added'));
                                else if (!asked && needsAccess(problem)) connectModal(true, function () { add(true); });
                                else notify(problem);
                            }, 60000);
                        };
                        // Lampa closes the menu after this, back to the page under it.
                        if (token() || takesNoRequests === server()) add(false);
                        else setTimeout(function () { connectModal(true, function () { add(true); }); }, 0);
                    };
                });
            }
            e.menu.push({
                title: t('seedpipe_prepare'),
                onSelect: function () {
                    var element = e.element || {};
                    play(element.MagnetUri || element.Link || element.InfoHash,
                        (Lampa.Activity.active() || {}).movie, undefined, undefined, true);
                }
            });
            e.menu.push({
                title: t('seedpipe_play'),
                onSelect: function () {
                    var element = e.element || {};
                    play(element.MagnetUri || element.Link || element.InfoHash, (Lampa.Activity.active() || {}).movie);
                }
            });
        });
        if (hasPages()) Lampa.Component.add('seedpipe', TorrentsPage);
        placePages();
    }

    /**
     * Lampa names an extension only when it comes from its store or the user
     * renames it: give this plugin's own entry a name, author and description,
     * leaving anything the user set alone.
     */
    function nameSelf() {
        try {
            if (!SCRIPT_URL || !Lampa.Plugins || typeof Lampa.Plugins.get !== 'function') return;
            var bare = function (url) {
                return String(url || '').split('?')[0].split('#')[0].replace(/^https?:\/\//, '');
            };
            var changed = false;
            Lampa.Plugins.get().forEach(function (plugin) {
                if (!plugin || bare(plugin.url) !== bare(SCRIPT_URL)) return;
                if (!plugin.name) { plugin.name = t('seedpipe_name'); changed = true; }
                if (!plugin.author) { plugin.author = '@seedpipe'; changed = true; }
                if (!plugin.instruction) { plugin.instruction = t('seedpipe_instruction'); changed = true; }
                // The card shows the URL rewritten to https on an https page; show the real one.
                if ((!plugin.descr || /^https?:\/\/.*\/(seedpipe|lampa)\.js$/.test(plugin.descr)) && plugin.descr !== SCRIPT_URL) {
                    plugin.descr = SCRIPT_URL;
                    changed = true;
                }
            });
            if (changed && typeof Lampa.Plugins.save === 'function') Lampa.Plugins.save();
        } catch (e) { /* the list stays as Lampa keeps it */ }
    }

    /**
     * On an https page Lampa rewrites every http address to https before
     * using it, loopback ones included, so its Extensions screen checks
     * https://127.0.0.1:PORT/seedpipe.js and reports a plain-HTTP seedpipe on
     * this device as failing. Browsers treat loopback as secure (an https
     * page may call it over http), so loopback addresses keep http.
     */
    function keepLoopbackHttp() {
        var utils = Lampa.Utils;
        if (!utils || typeof utils.rewriteIfHTTPS !== 'function' || utils.rewriteIfHTTPS.seedpipe) return;
        var original = utils.rewriteIfHTTPS;
        var rewrite = function (url) {
            if (typeof url === 'string' && LOOPBACK.test(url)) return url;
            return original.apply(this, arguments);
        };
        rewrite.seedpipe = true;
        utils.rewriteIfHTTPS = rewrite;
    }

    /**
     * Lampa runs a plugin's saved copy (inline, with no script URL) when loading it from
     * its address failed, then says plugins failed to load. Seedpipe on this Android
     * device was only not running: this copy works and starts it when a torrent is
     * chosen, so say that instead. Other plugins that failed are still named.
     */
    function explainNotLoaded() {
        var noty = Lampa.Noty;
        if (SCRIPT_URL || !noty || typeof noty.show !== 'function' || noty.show.seedpipe) return;
        var original = noty.show;
        var done = false;
        var show = function (message) {
            if (done || typeof message !== 'string' || !opensApp(server())) return original.apply(this, arguments);
            var prefix = Lampa.Lang.translate('plugins_no_loaded') + ' (';
            if (message.indexOf(prefix) !== 0 || message.slice(-1) !== ')') return original.apply(this, arguments);
            var self = bareAddress(server() + '/seedpipe.js');
            var urls = message.slice(prefix.length, -1).split(', ');
            var others = urls.filter(function (url) { return bareAddress(url.split('?')[0]) !== self; });
            if (others.length === urls.length) return original.apply(this, arguments);
            done = true;
            if (t('seedpipe_not_started') === 'seedpipe_not_started') Lampa.Lang.add(TEXT);
            var ours = escapeHtml(t('seedpipe_not_started'));
            var args = Array.prototype.slice.call(arguments);
            args[0] = others.length ? prefix + others.join(', ') + ')<br>' + ours : ours;
            return original.apply(this, args);
        };
        show.seedpipe = true;
        noty.show = show;
    }

    function init() {
        Lampa.Lang.add(TEXT);
        keepLoopbackHttp();
        nameSelf();
        settings();
        hooks();
        followTimeline();
    }

    explainNotLoaded();

    if (window.appready) init();
    else {
        Lampa.Listener.follow('app', function (e) {
            if (e.type === 'ready') init();
        });
    }
})();
