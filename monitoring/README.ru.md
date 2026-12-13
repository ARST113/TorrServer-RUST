# Мониторинг seedpipe

[English](README.md) · **Русский**

Следить за сервером seedpipe в течение долгого времени можно двумя способами:

- **`collect.py`**: один файл на Python 3, нужна только стандартная библиотека. Он опрашивает `/metrics`, записывает результаты в файл JSON Lines и выводит текстовый отчёт. Устанавливать ничего не нужно.
- **Prometheus + Grafana**: `prometheus.yml` и `grafana/seedpipe-dashboard.json`, если нужны графики.

Имена метрик, включая семейства для процесса и хоста (`process_*`, `seedpipe_process_*`, `seedpipe_host_*`), перечислены в [docs/http-api.ru.md](../docs/http-api.ru.md#метрики). Если платформа не позволяет прочитать метрику, её нет в ответе: вместо неё никогда не выводится 0.

## Токен

Телевизор отклоняет запросы к `/metrics` из локальной сети без токена. Передавайте его в заголовке `Authorization: Bearer <token>` (пока **Управление из сети** выключено, принимается только такой вариант). Это токен управления телевизора. Он показан в строке **Токен управления** на экране **Телефон**, когда включено **Управление из сети** или **Веб-приложения** (выглядит как `XXXX-XXXX`). Не путайте его с одноразовым кодом под QR-кодом. Любой, у кого есть этот токен, может управлять телевизором из консоли. Телевизор принимает подключения из сети, только пока включён хотя бы один из пунктов: **Веб-консоль** (включена по умолчанию), **Управление из сети** или **DLNA для смарт-телевизоров**. Если все три выключены, опрашивайте метрики через `adb forward`.

```bash
printf '%s\n' 'XXXX-XXXX' > monitoring/.token   # ваш токен
chmod 600 monitoring/.token
```

`monitoring/.token` и `monitoring/data/` исключены из git. `/metrics` работает по обычному HTTP, поэтому при каждом опросе токен передаётся по сети **в открытом виде**. Опрашивайте метрики только в локальной сети, которой доверяете, либо через Tailscale, `adb forward` или SSH-туннель. Пункт **Настройки > Телефон и служба > Новый код входа** на телевизоре меняет токен. После этого обновите файл: сборщик метрик перечитывает его перед каждым опросом, Prometheus тоже перечитывает свой `credentials_file`.

Если у службы на компьютере (`seedpipe serve`) нет токена, она отвечает на опросы через loopback (только с этого компьютера) без заголовка. Если токен задан (`--token`, `SEEDPIPE_TOKEN` или `"token"` в файле конфигурации), нужен тот же заголовок `Authorization: Bearer`, в том числе через loopback. В этом случае передайте сборщику ключ `--token-file`, а в задание для компьютера добавьте блок `authorization`, как в задании для телевизора.

## Сборщик метрик

```bash
# в текущем терминале; остановка: Ctrl-C
python3 monitoring/collect.py collect --url http://192.168.1.50:7373/metrics

# в фоне; продолжает работать после закрытия терминала
nohup python3 monitoring/collect.py collect --url http://192.168.1.50:7373/metrics \
  > monitoring/data/collect.log 2>&1 &
echo $! > monitoring/data/collect.pid
kill "$(cat monitoring/data/collect.pid)"          # SIGTERM: корректная остановка
```

Если журнал направляется в `monitoring/data/`, сначала создайте этот каталог (`mkdir -p monitoring/data`). В журнал попадает одна строка при запуске, по одной при каждом начале сбоев и каждом восстановлении опроса и одна при завершении. Токен в журнал никогда не записывается.

- Результаты записываются в `monitoring/data/<host>_<port>.jsonl` (`<host>.jsonl`, если в URL нет порта), по одной строке на опрос: `{"ts": …, "ok": true, "samples": {"name{labels}": value}}`. Неудачный опрос (телевизор спит, выключен или недоступен, истёк тайм-аут 5 с, ответ оборван или это не HTTP) записывается как `{"ok": false, "error": "…", "samples": {}}`, и сборщик продолжает работу.
- Ключи: `--interval 30` (в секундах), `--out FILE`, `--token-file FILE`, `--count N` (остановиться после N опросов). Без `--token-file` токен берётся из `$SEEDPIPE_TOKEN`, затем из `monitoring/.token`.
- Размер: сохраняются все временные ряды, их около 250 (примерно половина приходится на счётчики и гистограммы HTTP-запросов). Поэтому строка занимает примерно 15 КБ, а сутки при интервале по умолчанию 30 с дают около 45 МБ (вдвое меньше с `--interval 60`). Ротации файла нет. Чтобы начать заново, остановите сборщик и переместите файл. Отчёт можно построить и по файлу, который вы обрезали с помощью `tail`.

## Отчёт

```bash
python3 monitoring/collect.py report monitoring/data/192.168.1.50_7373.jsonl            # все данные
python3 monitoring/collect.py report monitoring/data/192.168.1.50_7373.jsonl --since 6h  # 90m, 2d, 1w …
```

Отчёт занимает около 50 строк. В нём есть:

- **Период и пропуски.** Число успешных и неудачных опросов, самые долгие периоды недоступности с текстом ошибки.
- **Время работы и перезапуски.** Перезапуск приложения определяется по изменению `process_start_time_seconds`. Перезапуск только движка, например после **Сохранить и перезапустить**, определяется по уменьшению `seedpipe_engine_uptime_seconds` в том же процессе.
- **Скорость и объём.** Итоги, средние и пиковые значения для скачанных, отданных пирам и переданных плеерам байтов, а также доля дубликатов.
- **Пиры.** Средние и пиковые значения, распределение результатов исходящих подключений, доля успешных подключений к известным пирам в сравнении с долей по всем подключениям, число найденных адресов, узлы DHT и входящие подключения.
- **Потоки.** Открытия, ошибки, срабатывания сторожевого механизма по уровням, p50/p90 времени до первого байта.
- **Кеш и планировщик.** Учтённый (charged) и занятый (live) объём кеша и его ёмкость; вытеснения (evictions), вытеснения в пользу другого торрента (steals) и возвраты памяти системе (decommits); итоги по запросам планировщика.
- **Процесс и хост.** RSS, максимум RSS за время работы и доступная память хоста, а также общая память хоста, лимит кеша, число открытых файловых дескрипторов и их максимум, потоки процесса и загрузка CPU в %.

Итог по счётчику складывается из положительных приращений между опросами. Уменьшение значения или обнаруженный перезапуск считается сбросом, поэтому при перезапусках трафик в отчёте не теряется и лишний не появляется. Счётчики движка сбрасываются вместе с движком. `process_cpu_seconds_total` сбрасывается только вместе с процессом. Пиковые значения считаются по отдельным интервалам между опросами, периоды недоступности пропускаются. Квантили времени до первого байта оцениваются по приращениям корзин гистограммы, так же как в `histogram_quantile` в Prometheus. Значение за пределами последней корзины выводится как `>30s`.

`python3 monitoring/collect.py --selftest` проверяет разбор метрик и логику отчёта на встроенных данных.

## Prometheus и Grafana

1. Запишите токен в `monitoring/.token`, как описано выше. В `monitoring/prometheus.yml` замените `<tv-ip>` на IP-адрес телевизора (порт 7373, если телевизор не показывает другой). При желании раскомментируйте задание для компьютера. Относительные пути в этом файле, например `credentials_file: .token`, отсчитываются от каталога самого файла.
2. Запустите Prometheus.

   **Homebrew:**

   ```bash
   brew install prometheus grafana
   prometheus --config.file=monitoring/prometheus.yml \
     --storage.tsdb.path=monitoring/data/prometheus --storage.tsdb.retention.time=30d
   brew services start grafana          # http://localhost:3000, admin / admin
   ```

   **Docker:**

   ```bash
   docker network create mon
   docker run -d --name prometheus --network mon -p 9090:9090 \
     -v "$PWD/monitoring:/etc/prometheus:ro" -v seedpipe-prom:/prometheus \
     prom/prometheus --config.file=/etc/prometheus/prometheus.yml --storage.tsdb.retention.time=30d
   docker run -d --name grafana --network mon -p 3000:3000 -v seedpipe-grafana:/var/lib/grafana grafana/grafana
   ```

   На хосте с Linux добавьте для контейнера Prometheus `--user "$(id -u):$(id -g)"`. Образ работает от пользователя `nobody`, который не может прочитать токен с правами `chmod 600`, и тогда запросы к телевизору не проходят проверку токена. Именованный том `seedpipe-prom` в этом случае должен быть доступен указанному пользователю для записи (или смонтируйте каталог, который принадлежит вам, например `-v "$PWD/monitoring/data/prometheus:/prometheus"`). В Docker Desktop на macOS это обычно не нужно.

   При запуске через Docker укажите в Grafana URL источника данных `http://prometheus:9090`. Задание для компьютера из контейнера не работает: `127.0.0.1` там означает сам контейнер, а служба по умолчанию слушает `127.0.0.1:7373`. Для этого задания используйте вариант с Homebrew.
3. Откройте `http://localhost:9090/targets`. Цель для телевизора должна быть в состоянии **UP**. Ошибка 401 означает, что токен неверный. Тайм-аут означает, что телевизор спит или недоступен.
4. В Grafana откройте **Connections > Data sources > Add > Prometheus** и введите `http://localhost:9090` (Homebrew). Задайте для **Scrape interval** значение `30s`, как в `prometheus.yml`, чтобы `$__rate_interval` охватывал не меньше четырёх опросов. Со значением по умолчанию 15s один пропущенный опрос телевизора оставляет разрывы на графиках скоростей и квантилей. Затем откройте **Dashboards > New > Import**, загрузите `monitoring/grafana/seedpipe-dashboard.json` и выберите этот источник данных. Переключаться между телевизором и компьютером можно в списке **Instance** вверху.

### Службы Homebrew: настройка один раз

Чтобы Prometheus и Grafana постоянно работали в фоне (и запускались после входа в систему), а в Grafana не пришлось ничего настраивать вручную:

1. Токен: выполните `mkdir -p /opt/homebrew/etc/seedpipe`, запишите токен в `/opt/homebrew/etc/seedpipe/tv.token` и задайте файлу права `chmod 600`. Токен хранится вне репозитория, потому что службам launchd может быть запрещено читать `~/Documents`.
2. Добавьте задание `seedpipe-tv` из `monitoring/prometheus.yml` в конец `/opt/homebrew/etc/prometheus.yml`. Укажите IP-адрес телевизора в качестве цели и `credentials_file: /opt/homebrew/etc/seedpipe/tv.token`. Проверьте файл командой `promtool check config /opt/homebrew/etc/prometheus.yml`.
3. Скопируйте панель в `/opt/homebrew/etc/grafana/dashboards/` и добавьте два файла автоматической настройки (provisioning) в `/opt/homebrew/etc/grafana/provisioning/`:

   ```yaml
   # datasources/prometheus.yaml
   apiVersion: 1
   datasources:
     - name: Prometheus
       uid: prometheus
       type: prometheus
       access: proxy
       url: http://127.0.0.1:9090
       isDefault: true
       jsonData:
         timeInterval: 30s
   ```

   ```yaml
   # dashboards/seedpipe.yaml
   apiVersion: 1
   providers:
     - name: seedpipe
       folder: Seedpipe
       type: file
       allowUiUpdates: true
       options:
         path: /opt/homebrew/etc/grafana/dashboards
   ```

4. В `/opt/homebrew/etc/grafana/grafana.ini` задайте в разделе `[paths]` значение `provisioning = /opt/homebrew/etc/grafana/provisioning`, а в разделе `[server]` значение `http_addr = 127.0.0.1`, чтобы войти со стандартной учётной записью `admin` из локальной сети было нельзя.
5. Выполните `brew services start prometheus` и `brew services start grafana`. Откройте `http://127.0.0.1:3000/d/seedpipe` и войдите (в первый раз `admin` / `admin`, затем задайте пароль). `brew services stop prometheus grafana` останавливает обе службы. Prometheus из Homebrew по умолчанию хранит данные за 15 дней. Чтобы хранить их дольше, добавьте `--storage.tsdb.retention.time=30d` в `/opt/homebrew/etc/prometheus.args`.

Если вы изменили JSON панели в репозитории, скопируйте его ещё раз: Grafana подхватит изменения в течение минуты.

Разделы панели: Overview, Throughput, Streaming, Peers & discovery, Cache, Scheduler и Process & host. Счётчики показаны через `rate()` в секунду или в минуту. Значения p50/p90/p99 времени до первого байта вычисляет `histogram_quantile` по скоростям роста корзин, поэтому эти линии пусты, пока не открывается ни один поток.
