package io.seedpipe.tv;

import android.app.ActivityManager;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.net.wifi.WifiManager;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.SystemClock;
import android.util.Log;
import java.security.SecureRandom;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

public final class SeedpipeService extends Service {
    /** Stops the engine and the service (Settings > Stop Seedpipe, or the notification). */
    static final String STOP = "io.seedpipe.tv.STOP";
    /** Stops and starts the engine in the running service (or starts the service). */
    static final String RESTART = "io.seedpipe.tv.RESTART";
    /** {@link KeepAliveService} starts the service in a process Android brought back. */
    static final String KEEP_ALIVE = "io.seedpipe.tv.KEEP_ALIVE";
    private static final String CHANNEL = "seedpipe";
    private static final int NOTIFICATION = 1;
    /** New releases the engine's daily check finds ({@link #notifyUpdate}). */
    private static final String UPDATES_CHANNEL = "updates";
    private static final int UPDATE_NOTIFICATION = 2;
    /** To LibraryActivity, from the update notification: check GitHub for the release now and offer it. */
    static final String EXTRA_UPDATE = "io.seedpipe.tv.UPDATE";
    private static final String READY_TEXT = I18n.t("Ready to stream on this TV");
    private static final String SLOW_TEXT = I18n.t("Connection too slow for smooth playback");
    private static final ExecutorService WORKER = Executors.newSingleThreadExecutor();
    static volatile SeedpipeApi api;
    static volatile String failure;
    /**
     * The newer release the engine's daily check found ({@link SeedpipeApi#availableVersion}),
     * from the last status poll that answered; null when none or the check is off.
     */
    static volatile String updateVersion;
    /** The running service, for {@link #watchStreams}; main thread only. */
    private static SeedpipeService current;
    private volatile boolean destroyed;
    private boolean starting;
    private final Handler main = new Handler(Looper.getMainLooper());
    private final Runnable healthPoll = this::pollHealth;
    /** A status request is in flight; it schedules the next one itself. */
    private boolean polling;
    /** Polls in a row that found nothing streaming ({@link StreamWatch#idlePolls}). */
    private int idlePolls = StreamWatch.IDLE_POLLS;
    private String shownText = READY_TEXT;
    /** When {@link #checkMemory} last trimmed (elapsedRealtime), -1 before; worker thread only. */
    private long lastSelfTrimMs = -1;
    /** How far the cache may grow while a stream downloads flat out, from the device's memory. */
    private final CacheBurst burst = new CacheBurst();
    /** The allowance the engine was last given ({@link #burstAllowanceNative}); worker thread only. */
    private long sentAllowance;
    /**
     * Held while the service runs so that LSD (BEP 14) hears other peers' multicast announces on
     * Wi-Fi, which Android otherwise filters out, and DLNA (when on) hears TVs' SSDP searches;
     * null without Wi-Fi.
     */
    private WifiManager.MulticastLock multicast;

    /** Settings > Web console: the phone console at /ui (SharedPreferences "engine"). */
    static final String WEB_CONSOLE = "web_console";
    /** Settings > Control from network: the API answers other devices that send the token. */
    static final String LAN_CONTROL = "lan_control";
    /** Settings > Web apps: web pages such as Lampa may call the API with the token (CORS). */
    static final String WEB_APPS = "web_apps";
    /** Settings > DLNA for smart TVs: TVs on the network list and play the library (off by default). */
    static final String DLNA = "dlna";
    /** Settings > Start with the TV: {@link BootReceiver} starts the service (on by default). */
    static final String START_ON_BOOT = "start_on_boot";

    /** Whether the service starts with the TV, from the "engine" preferences. */
    /** Set by Stop Seedpipe until the service is next started by the app or at boot. */
    private static final String STOPPED_BY_USER = "stopped_by_user";

    /** Whether the service object exists in this process (the engine runs or is starting). */
    static boolean running() {
        return current != null;
    }

    /** The boot ({@link #bootCount}) in which the service last started. */
    private static final String RAN_IN_BOOT = "ran_in_boot";

    /** How many times the TV has booted: tells this boot from an earlier one. */
    private static int bootCount(Context context) {
        return android.provider.Settings.Global.getInt(context.getContentResolver(), android.provider.Settings.Global.BOOT_COUNT, 0);
    }

    /**
     * Whether {@link KeepAliveService} may start the engine in a process Android brought back:
     * not after Stop Seedpipe (that holds until the app is opened), and after a reboot only as
     * Start with the TV says, so with that off it restores an engine that ran since the boot.
     */
    static boolean keepAliveMayStart(Context context) {
        SharedPreferences engine = context.getSharedPreferences("engine", Context.MODE_PRIVATE);
        if (engine.getBoolean(STOPPED_BY_USER, false)) return false;
        return startsOnBoot(engine) || engine.getInt(RAN_IN_BOOT, -1) == bootCount(context);
    }

    static boolean startsOnBoot(SharedPreferences engine) {
        return engine.getBoolean(START_ON_BOOT, true);
    }

    /**
     * Starts the engine on {@code preferredPort} if free, else on the first free port of
     * 7373-7380; returns the port it listens on. {@code webConsole} serves the phone console;
     * {@code lanControl} lets other devices on the network use the API with the token;
     * {@code webApps} lets web pages of any origin read the API's answers (they still need the
     * token); {@code dlna} runs a read-only DLNA media server that smart TVs list as
     * {@code dlnaName}. They stay as they are across {@link #restartNative}; change them with a
     * fresh start ({@link #RESTART}).
     */
    private static native String startNative(String directory, String token, int preferredPort,
            boolean webConsole, boolean lanControl, boolean webApps, boolean dlna, String dlnaName);
    private static native void stopNative();
    /**
     * What is on in the engine now: 1 for Web apps plus 2 for Control from network. Allowing an
     * access request ({@link AccessPrompt}, or the web console) turns them on without a restart.
     */
    private static native int openedNative();
    /** "size:" then one '1' (dark) or '0' per module, row by row. */
    static native String qrNative(String text);
    /** Engine settings as JSON: {"saved", "defaults", "running"}; null while stopped. */
    static native String settingsNative();
    /** Saves settings (the "saved" shape); IllegalArgumentException for out-of-range values. */
    static native void saveSettingsNative(String json);
    /** Restarts the engine on the same port so saved settings apply. Returns at once. */
    static native void restartNative();
    /**
     * How the last start or restart went: {"state": "idle" | "restarting" | "defaults" | "failed",
     * "error"}. "defaults": the saved settings failed, the engine runs without them; "failed": the
     * restart gave up and the engine is not running.
     */
    static native String restartStateNative();
    /**
     * Evicts {@code percent} (0 to 100) of the engine's cache, coldest pieces first, sparing what
     * streams are about to read; returns the bytes released (0 while stopped).
     */
    private static native long trimNative(int percent);
    /**
     * Lets the engine's cache grow {@code bytes} above its configured size while a stream
     * downloads flat out ({@link CacheBurst}); 0 shrinks it back at once. Kept across restarts
     * in place; a fresh start begins at 0.
     */
    private static native void burstAllowanceNative(long bytes);
    /**
     * The library's version and build, as {@code seedpipe --version} prints it without the
     * platform: "0.1.0 (3f2a9c1d0b7e 2027-01-15)", or "0.1.0" for a build without git metadata.
     * Works while the engine is stopped; UnsatisfiedLinkError until the library is loaded.
     */
    static native String versionNative();
    /** Hands {@link Stops#text} to the engine, for the web console's About. */
    private static native void stopsNative(String text);
    private static native void noteNative(String text);
    /** This run's and the previous run's warnings and notes, for Settings > About > Recent stops. */
    static native String recentNative();

    /** Notes made before the library loaded, handed over once it has; guarded by itself. */
    private static final java.util.ArrayList<String> PENDING_NOTES = new java.util.ArrayList<>();
    private static boolean notesReady;

    /**
     * Keeps something a problem report should show (the service started, Android asked for
     * memory) with the engine's warnings: shown in Settings > About and the web console, and
     * kept in the app's files for the next run. In English, as the warnings are. Any thread.
     */
    static void note(String text) {
        Log.i("Seedpipe", text);
        synchronized (PENDING_NOTES) {
            if (!notesReady) {
                if (PENDING_NOTES.size() < 20) PENDING_NOTES.add(text);
                return;
            }
        }
        try {
            noteNative("app: " + text);
        } catch (RuntimeException | LinkageError error) {
            Log.w("Seedpipe", "Note not kept", error);
        }
    }

    /** The library is loaded: hands over the notes made before, and later ones go straight in. */
    private static void notesLoaded() {
        java.util.List<String> pending;
        synchronized (PENDING_NOTES) {
            if (notesReady) return;
            notesReady = true;
            pending = new java.util.ArrayList<>(PENDING_NOTES);
            PENDING_NOTES.clear();
        }
        for (String text : pending) note(text);
    }

    /** Unambiguous characters: no 0/O, 1/I/L. */
    private static final String TOKEN_ALPHABET = "23456789ABCDEFGHJKMNPQRSTUVWXYZ";
    private static final String TOKEN_FORMAT = "[" + TOKEN_ALPHABET + "]{4}-[" + TOKEN_ALPHABET + "]{4}";

    /** A short token such as AURJ-78DD, typed easily on a phone. */
    private static String newToken() {
        SecureRandom random = new SecureRandom();
        StringBuilder token = new StringBuilder(9);
        for (int i = 0; i < 8; i++) {
            if (i == 4) token.append('-');
            token.append(TOKEN_ALPHABET.charAt(random.nextInt(TOKEN_ALPHABET.length())));
        }
        return token.toString();
    }

    /**
     * Saves a new management token, which the engine uses from its next start; the caller then
     * restarts it with {@link #RESTART}. Browsers signed in with the old token must sign in again.
     */
    static String rotateToken(Context context) {
        String token = newToken();
        if (!context.getSharedPreferences("engine", MODE_PRIVATE).edit().putString("management_token", token).commit()) {
            throw new IllegalStateException("Could not save the new sign-in code");
        }
        return token;
    }

    /**
     * Saves the surfaces an allowed access request turned on in the running engine, so that its
     * next start keeps them and Settings shows them. Only what this engine started without: one
     * the viewer has just turned off is on here until the engine stops. Any thread.
     */
    static synchronized void keepOpened(Context context) {
        SeedpipeApi client = api;
        if (client == null) return;
        int opened;
        try {
            opened = openedNative();
        } catch (RuntimeException | LinkageError error) {
            Log.w("Seedpipe", "Opened surfaces unknown", error);
            return;
        }
        boolean webApps = (opened & 1) != 0 && !client.webApps();
        boolean lanControl = (opened & 2) != 0 && !client.lanControl();
        if (!webApps && !lanControl) return;
        SharedPreferences.Editor engine = context.getSharedPreferences("engine", MODE_PRIVATE).edit();
        if (webApps) engine.putBoolean(WEB_APPS, true);
        if (lanControl) engine.putBoolean(LAN_CONTROL, true);
        engine.apply();
        // Unless the engine stopped or started afresh meanwhile.
        if (api == client) api = client.opened(client.lanControl() || lanControl, client.webApps() || webApps);
    }

    @Override public IBinder onBind(Intent intent) {
        return null;
    }

    @Override public void onCreate() {
        super.onCreate();
        current = this;
    }

    /**
     * Started by the app, by {@link BootReceiver}, or by Android again after it killed the
     * process ({@link #START_STICKY}, with a null intent): the engine keeps serving the phone
     * console and other devices until the user selects Stop Seedpipe.
     */
    @Override public int onStartCommand(Intent intent, int flags, int startId) {
        SharedPreferences engine = getSharedPreferences("engine", Context.MODE_PRIVATE);
        if (intent != null && STOP.equals(intent.getAction())) {
            engine.edit().putBoolean(STOPPED_BY_USER, true).apply();
            stopSelf();
            return START_NOT_STICKY;
        }
        boolean keepAlive = intent != null && KEEP_ALIVE.equals(intent.getAction());
        if (!keepAlive && engine.contains(STOPPED_BY_USER)) engine.edit().remove(STOPPED_BY_USER).apply();
        boolean restart = intent != null && RESTART.equals(intent.getAction());
        if (starting && !restart) return START_STICKY;
        failure = null;
        if (starting) {
            note("engine restart requested: it did not answer");
            keepOpened(this);
            // The engine is gone or wedged (a restart gave up): stop it, then start it afresh.
            api = null;
            WORKER.execute(() -> {
                try {
                    stopNative();
                } catch (RuntimeException | LinkageError error) {
                    Log.w("Seedpipe", "Engine stop failed", error);
                }
            });
            startEngine();
            return START_STICKY;
        }
        getSystemService(NotificationManager.class).createNotificationChannel(
                new NotificationChannel(CHANNEL, I18n.t("Seedpipe service"), NotificationManager.IMPORTANCE_LOW));
        try {
            // The type comes from the manifest (specialUse).
            startForeground(NOTIFICATION, notification(shownText));
        } catch (IllegalStateException | SecurityException refused) {
            // Android 12+ refuses some foreground starts from the background (such as a sticky
            // restart it does not exempt): ForegroundServiceStartNotAllowedException is an
            // IllegalStateException. Without the foreground state the service would be stopped
            // within a minute anyway; opening the app starts it again.
            Log.w("Seedpipe", "Foreground start refused", refused);
            note("Android refused the background start of the service");
            failure = I18n.t("Android did not let Seedpipe start in the background. Select Retry.");
            stopSelf();
            return START_NOT_STICKY;
        }
        note(intent == null ? "service started again by Android after the process died"
                : keepAlive ? "service started by the keep-alive service after the process died" : "service started");
        starting = true;
        int boot = bootCount(this);
        if (engine.getInt(RAN_IN_BOOT, -1) != boot) engine.edit().putInt(RAN_IN_BOOT, boot).apply();
        holdMulticast();
        startEngine();
        schedulePoll(StreamWatch.delayMs(idlePolls));
        return START_STICKY;
    }

    /**
     * A player is about to stream from this TV: poll the status closely now
     * ({@link StreamWatch#STREAM_POLL_MS}) rather than at the next idle poll, up to
     * {@link StreamWatch#IDLE_POLL_MS} away. Streams started elsewhere are noticed by that idle
     * poll. Main thread.
     */
    static void watchStreams() {
        SeedpipeService service = current;
        if (service == null || service.destroyed) return;
        boolean idle = !StreamWatch.watching(service.idlePolls);
        service.idlePolls = 0;
        // An answer in flight schedules the next poll itself, closely now.
        if (idle && !service.polling) service.schedulePoll(StreamWatch.STREAM_POLL_MS);
    }

    /**
     * Android asks for memory back: give it the engine's cold cache ({@link MemoryPressure}).
     * The cache keeps streams smooth, so only real pressure trims it, never the activity merely
     * leaving the screen for the player (TRIM_MEMORY_UI_HIDDEN). Up to Android 13 only: from
     * Android 14 the levels that trim are no longer delivered here, and {@link #checkMemory}
     * reads the system's memory itself with each status poll.
     */
    @Override public void onTrimMemory(int level) {
        super.onTrimMemory(level);
        trim(MemoryPressure.trimPercent(level));
    }

    @Override public void onLowMemory() {
        super.onLowMemory();
        trim(MemoryPressure.trimPercent(MemoryPressure.COMPLETE));
    }

    /**
     * {@link #trimNative} on the worker, once the engine runs. Any trim also ends the cache burst
     * first ({@link CacheBurst#pressure}), so the cap comes down to its configured size at once.
     */
    private void trim(int percent) {
        if (percent <= 0) return;
        burst.pressure(SystemClock.elapsedRealtime());
        if (api == null) return;
        WORKER.execute(() -> {
            sendAllowance(0);
            try {
                long freed = trimNative(percent);
                note("memory pressure: asked to give back " + percent + "% of the cache, released " + (freed >> 20) + " MiB");
            } catch (RuntimeException | LinkageError error) {
                Log.w("Seedpipe", "Cache trim failed", error);
            }
        });
    }

    /**
     * With each status poll ({@link StreamWatch}), on the worker: trims the cache when the
     * system's available memory nears its low-memory threshold
     * ({@link MemoryPressure#lowMemoryPercent}), at most once per
     * {@link MemoryPressure#SELF_TRIM_INTERVAL_MS}. This is the only trim signal on Android 14+
     * (API 34), which no longer sends this process the trim levels that free memory; it runs on
     * older versions too, where it adds nothing but an occasional early trim. It also decides how
     * far the cache may grow while a stream downloads flat out ({@link CacheBurst}): every 5 s
     * while something streams, and the engine stops growing between checks once the allowance
     * is used up.
     */
    private void checkMemory() {
        try {
            ActivityManager manager = getSystemService(ActivityManager.class);
            if (manager == null) return;
            ActivityManager.MemoryInfo info = new ActivityManager.MemoryInfo();
            manager.getMemoryInfo(info);
            int percent = MemoryPressure.lowMemoryPercent(info.availMem, info.threshold);
            long now = SystemClock.elapsedRealtime();
            if (percent > 0) burst.pressure(now);
            sendAllowance(burst.update(now, manager.isLowRamDevice(), info.totalMem, info.availMem,
                    info.threshold, info.lowMemory));
            if (percent <= 0 || !MemoryPressure.selfTrimDue(now, lastSelfTrimMs)) return;
            lastSelfTrimMs = now;
            trim(percent);
        } catch (RuntimeException error) {
            Log.d("Seedpipe", "Memory check failed", error);
        }
    }

    /** {@link #burstAllowanceNative} when it changes; on the worker. */
    private void sendAllowance(long bytes) {
        if (bytes == sentAllowance) return;
        try {
            burstAllowanceNative(bytes);
            sentAllowance = bytes;
            Log.i("Seedpipe", "Cache burst allowance: " + (bytes >> 20) + " MiB");
        } catch (RuntimeException | LinkageError error) {
            Log.w("Seedpipe", "Cache burst allowance not set", error);
        }
    }

    /** Acquires {@link #multicast}; without it LSD still announces but hears nothing on Wi-Fi. */
    private void holdMulticast() {
        WifiManager wifi = getApplicationContext().getSystemService(WifiManager.class);
        if (wifi == null || multicast != null) return;
        try {
            WifiManager.MulticastLock lock = wifi.createMulticastLock("seedpipe-lsd");
            lock.setReferenceCounted(false);
            lock.acquire();
            multicast = lock;
        } catch (RuntimeException error) {
            Log.w("Seedpipe", "No multicast lock; LSD hears no announces on Wi-Fi", error);
        }
    }

    /**
     * What TVs on the network call this one: the name set in the TV's settings (About > Device
     * name) when there is one, else its model.
     */
    private String deviceName() {
        String name = null;
        try {
            name = android.provider.Settings.Global.getString(getContentResolver(),
                    android.provider.Settings.Global.DEVICE_NAME);
        } catch (RuntimeException error) {
            Log.w("Seedpipe", "No device name", error);
        }
        if (name == null || name.trim().isEmpty()) name = android.os.Build.MODEL;
        return name == null || name.trim().isEmpty() ? "Android TV" : name.trim();
    }

    /** Loads the library and starts the engine on the worker; sets {@link #api} or {@link #failure}. */
    private void startEngine() {
        WORKER.execute(() -> {
            try {
                System.loadLibrary("seedpipe");
                notesLoaded();
                var preferences = getSharedPreferences("engine", MODE_PRIVATE);
                String token = preferences.getString("management_token", null);
                if (token == null || !token.matches(TOKEN_FORMAT)) {
                    token = newToken();
                    if (!preferences.edit().putString("management_token", token).commit()) {
                        throw new IllegalStateException("Could not save the management token");
                    }
                }
                // The last port first, so a console address saved on a phone keeps working
                // when another app took 7373 and Seedpipe moved to a fallback port.
                boolean webConsole = preferences.getBoolean(WEB_CONSOLE, true);
                boolean lanControl = preferences.getBoolean(LAN_CONTROL, false);
                boolean webApps = preferences.getBoolean(WEB_APPS, false);
                boolean dlna = preferences.getBoolean(DLNA, false);
                String port = startNative(getFilesDir().getAbsolutePath(), token, preferences.getInt("http_port", 0),
                        webConsole, lanControl, webApps, dlna, "seedpipe on " + deviceName());
                try {
                    stopsNative(Stops.text(this));
                } catch (RuntimeException | LinkageError error) {
                    Log.w("Seedpipe", "Recent stops not passed to the engine", error);
                    // Only the web console's About row; Settings on the TV reads them itself.
                }
                // A fresh start allows no burst until the next memory check sends it again.
                sentAllowance = 0;
                try {
                    preferences.edit().putInt("http_port", Integer.parseInt(port)).apply();
                } catch (NumberFormatException error) {
                    Log.w("Seedpipe", "Engine port not saved", error);
                    // Only a preference; the next start tries 7373 first.
                }
                if (!destroyed) api = new SeedpipeApi("http://127.0.0.1:" + port, token, webConsole, lanControl, webApps);
            } catch (RuntimeException | LinkageError error) {
                Log.e("Seedpipe", "Engine start failed", error);
                if (!destroyed) {
                    failure = error.getMessage() == null ? I18n.t("Could not start Seedpipe") : error.getMessage();
                    stopSelf();
                }
            }
        });
    }

    /** The parsed {@link #restartStateNative}; an empty object (idle) before the library loads. */
    static org.json.JSONObject restartState() {
        try {
            return new org.json.JSONObject(restartStateNative());
        } catch (LinkageError notLoaded) {
            return new org.json.JSONObject();
        } catch (org.json.JSONException | RuntimeException error) {
            Log.w("Seedpipe", "Engine restart state unreadable", error);
            return new org.json.JSONObject();
        }
    }

    private Notification notification(String text) {
        // An action, so the intent matches the activity's MAIN filter (Android 15+ matches explicit
        // intents against the target's filters).
        PendingIntent open = PendingIntent.getActivity(this, 0,
                new Intent(this, LibraryActivity.class).setAction(Intent.ACTION_MAIN), PendingIntent.FLAG_IMMUTABLE);
        PendingIntent stop = PendingIntent.getService(this, 1,
                new Intent(this, SeedpipeService.class).setAction(STOP), PendingIntent.FLAG_IMMUTABLE);
        return new Notification.Builder(this, CHANNEL)
                .setSmallIcon(R.drawable.ic_notification).setContentTitle("Seedpipe")
                .setContentText(text).setContentIntent(open)
                .setOngoing(true).setOnlyAlertOnce(true)
                .addAction(new Notification.Action.Builder(null, I18n.t("Stop"), stop).build())
                .build();
    }

    /** Runs {@link #pollHealth} in {@code delayMs}, in place of a poll already scheduled. */
    private void schedulePoll(long delayMs) {
        main.removeCallbacks(healthPoll);
        main.postDelayed(healthPoll, delayMs);
    }

    /**
     * While the service runs, on the main looper at the cadence of {@link StreamWatch}: asks the
     * engine (on the worker), with one small {@code GET /api/v1/status}, whether anything
     * streams, whoever started it, and whether any stream is too slow ({@code streams.slow > 0}),
     * reflects that in the foreground notification, checks the system's memory
     * ({@link #checkMemory}), and notes a newer release the engine's daily check found
     * ({@link #updateVersion}, {@link #notifyUpdate}). The next poll is scheduled only after this one answers, so slow
     * replies never pile up.
     */
    private void pollHealth() {
        SeedpipeApi client = api;
        if (destroyed || polling) return;
        if (client == null) {
            schedulePoll(StreamWatch.delayMs(idlePolls));
            return;
        }
        polling = true;
        WORKER.execute(() -> {
            org.json.JSONObject status = null;
            try {
                status = client.status();
            } catch (Exception error) {
                Log.d("Seedpipe", "Health poll failed", error);
                // Keep the last verdict; the engine may be busy or stopping.
            }
            checkMemory();
            // Allowed in the web console: the app hears of it here.
            keepOpened(this);
            int active = status == null ? -1 : SeedpipeApi.streamsActive(status);
            String verdict = status == null ? null
                    : active > 0 && SeedpipeApi.slowStreams(status) > 0 ? SLOW_TEXT : READY_TEXT;
            boolean answered = status != null;
            String available = answered ? SeedpipeApi.availableVersion(status) : null;
            main.post(() -> {
                polling = false;
                if (destroyed) return;
                if (answered) {
                    updateVersion = available;
                    if (available != null) notifyUpdate(available);
                }
                if (verdict != null && !verdict.equals(shownText)) {
                    shownText = verdict;
                    getSystemService(NotificationManager.class).notify(NOTIFICATION, notification(verdict));
                }
                idlePolls = StreamWatch.idlePolls(idlePolls, active);
                // Failed polls keep the last verdict; once nothing is watched closely, a
                // "too slow" from a stream that has ended must not stay up.
                if (!StreamWatch.watching(idlePolls) && !READY_TEXT.equals(shownText)) {
                    shownText = READY_TEXT;
                    getSystemService(NotificationManager.class).notify(NOTIFICATION, notification(READY_TEXT));
                }
                schedulePoll(StreamWatch.delayMs(idlePolls));
            });
        });
    }

    /**
     * Tells of a newer release once ({@link Updates#shouldNotify}): selecting the notification
     * opens the library, which checks GitHub for it and offers it ({@link UpdateFlow}). Nothing
     * when Android 13+ may not post notifications; the version is then told of once it may.
     */
    private void notifyUpdate(String version) {
        SharedPreferences prefs = Updater.prefs(this);
        if (!Updates.shouldNotify(version, prefs.getString(Updater.NOTIFIED, null))) return;
        NotificationManager manager = getSystemService(NotificationManager.class);
        if (manager == null || Build.VERSION.SDK_INT >= 33 && !manager.areNotificationsEnabled()) return;
        manager.createNotificationChannel(
                new NotificationChannel(UPDATES_CHANNEL, I18n.t("Updates"), NotificationManager.IMPORTANCE_DEFAULT));
        // As the activity's own intents: it gets onNewIntent when its task runs.
        PendingIntent open = PendingIntent.getActivity(this, 2,
                new Intent(this, LibraryActivity.class).setAction(Intent.ACTION_MAIN).putExtra(EXTRA_UPDATE, true)
                        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_SINGLE_TOP),
                PendingIntent.FLAG_IMMUTABLE);
        try {
            manager.notify(UPDATE_NOTIFICATION, new Notification.Builder(this, UPDATES_CHANNEL)
                    .setSmallIcon(R.drawable.ic_notification).setContentTitle(I18n.f("Seedpipe %s is available", version))
                    .setContentText(I18n.t(Updater.canInstall(this) ? "Select to update." : "Select to see how to update.")).setContentIntent(open).setAutoCancel(true)
                    .build());
            prefs.edit().putString(Updater.NOTIFIED, version).apply();
        } catch (SecurityException refused) {
            Log.w("Seedpipe", "Update notification refused", refused);
        }
    }

    @Override public void onDestroy() {
        note("service destroyed");
        destroyed = true;
        if (current == this) current = null;
        main.removeCallbacks(healthPoll);
        if (multicast != null && multicast.isHeld()) multicast.release();
        multicast = null;
        keepOpened(this);
        api = null;
        WORKER.execute(() -> {
            // A start may already be queued or may have failed before loading JNI.
            api = null;
            try {
                stopNative();
            } catch (RuntimeException | LinkageError error) {
                Log.w("Seedpipe", "Engine stop failed", error);
            }
        });
        super.onDestroy();
    }
}
