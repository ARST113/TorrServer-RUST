package io.seedpipe.tv;

import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageInfo;
import android.content.pm.PackageInstaller;
import android.content.pm.PackageManager;
import android.content.pm.Signature;
import android.content.pm.SigningInfo;
import android.os.Build;
import android.os.Process;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.InterruptedIOException;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.Arrays;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * Updates the app from its GitHub releases: {@link #check} reads the newest stable release,
 * {@link #download} fetches its APK for the ABI this app runs as (the one for every ABI when the
 * release has none) and checks it against the release's SHA256SUMS, its package name and
 * versionCode, and the installed app's signing key, and {@link #install} hands it to Android's
 * package installer, which asks the viewer to confirm ({@link UpdateReceiver}). Runs on
 * a worker thread; {@link UpdateFlow} drives it from the screens.
 */
final class Updater {
    /** The updater's own preferences. */
    static final String PREFS = "updates";
    /** The newest stable version the last check found, shown in Settings. */
    static final String LATEST = "latest_version";
    /** The versionCode last offered by itself, so each release is offered once. */
    static final String OFFERED = "offered_code";
    /** The version the last update notification told of ({@link SeedpipeService}). */
    static final String NOTIFIED = "notified_version";
    /** The engine-found version this app last looked up on GitHub, and when: a failed look-up waits a day. */
    static final String TRIED = "tried_version";
    static final String TRIED_AT = "tried_at";
    /** Android 13+ was asked once to let Seedpipe post notifications ({@link UpdateFlow}). */
    static final String ASKED_NOTIFICATIONS = "asked_notifications";
    /** Set before an install while the engine runs: {@link BootReceiver} starts it again after. */
    static final String RESTART_AFTER = "restart_after_update";
    /** A checked APK waiting for Android's "install unknown apps" permission ({@link UpdateFlow}). */
    static final String WAITING = "waiting_apk";

    private static final int CONNECT_TIMEOUT = 10000;
    private static final int READ_TIMEOUT = 20000;
    private static final int MAX_RELEASE_BYTES = 1024 * 1024;
    /** Report download progress every this many bytes. */
    private static final long PROGRESS_STEP = 512 * 1024;
    /** Leave this much free space besides the APK (and the install's copy of it). */
    private static final long SPARE_BYTES = 32L * 1024 * 1024;

    /** {@link #canInstall}, read once: the permissions an install asks for change only with an update. */
    private static volatile Boolean canInstall;

    private Updater() {}

    /**
     * Whether this APK may hand updates to the package installer: false for the build for Yandex
     * stations (android/tv/build.sh --yaos), which leaves REQUEST_INSTALL_PACKAGES out, since YaOS
     * refuses apps that ask for it. That build tells of a newer release and names its APK
     * ({@link Updates#yaosApkName}) instead of downloading it.
     */
    static boolean canInstall(Context context) {
        Boolean known = canInstall;
        if (known == null) {
            boolean asks = false;
            try {
                String[] requested = context.getPackageManager()
                        .getPackageInfo(context.getPackageName(), PackageManager.GET_PERMISSIONS).requestedPermissions;
                asks = requested != null && Arrays.asList(requested).contains(android.Manifest.permission.REQUEST_INSTALL_PACKAGES);
            } catch (PackageManager.NameNotFoundException impossible) {
                // Unknown: offer the download; the installer then answers for itself.
                asks = true;
            }
            canInstall = known = asks;
        }
        return known;
    }

    /** A published release: its version, and the release files the update needs (null when missing). */
    static final class Release {
        final String version;
        final long versionCode;
        final String apkName;
        final String apkUrl;
        final long apkSize;
        final String sumsUrl;

        Release(String version, long versionCode, String apkName, String apkUrl, long apkSize, String sumsUrl) {
            this.version = version;
            this.versionCode = versionCode;
            this.apkName = apkName;
            this.apkUrl = apkUrl;
            this.apkSize = apkSize;
            this.sumsUrl = sumsUrl;
        }
    }

    interface Progress { void at(long done, long total); }

    static SharedPreferences prefs(Context context) {
        return context.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
    }

    /** The installed app's versionCode. */
    static long installedCode(Context context) {
        try {
            PackageInfo info = context.getPackageManager().getPackageInfo(context.getPackageName(), 0);
            return versionCode(info);
        } catch (PackageManager.NameNotFoundException impossible) {
            return Long.MAX_VALUE;
        }
    }

    /** The installed app's versionName, such as "0.1.0". */
    static String installedName(Context context) {
        try {
            String name = context.getPackageManager().getPackageInfo(context.getPackageName(), 0).versionName;
            return name == null ? "?" : name;
        } catch (PackageManager.NameNotFoundException impossible) {
            return "?";
        }
    }

    @SuppressWarnings("deprecation")
    private static long versionCode(PackageInfo info) {
        return Build.VERSION.SDK_INT >= Build.VERSION_CODES.P ? info.getLongVersionCode() : info.versionCode;
    }

    /**
     * The newest stable release on GitHub, newer than this install or not (compare its
     * versionCode with {@link #installedCode}). Records its version for Settings.
     */
    static Release check(Context context) throws Exception {
        String body = new String(get(context, Updates.LATEST, "application/vnd.github+json", MAX_RELEASE_BYTES),
                StandardCharsets.UTF_8);
        JSONObject json;
        try {
            json = new JSONObject(body);
        } catch (JSONException error) {
            throw new IOException(I18n.t("GitHub's answer about the release could not be read."));
        }
        String version = Updates.version(json.optString("tag_name", null));
        if (version == null || json.optBoolean("draft") || json.optBoolean("prerelease")) {
            throw new IOException(I18n.t("GitHub's newest release has no version Seedpipe can install."));
        }
        // The APK with this ABI's library alone is about half the download; a release without it
        // has the one for every ABI.
        String universal = Updates.apkName(version);
        String split = Updates.apkName(version, Updates.abi(Process.is64Bit()));
        String apkName = null, apk = null, sums = null;
        long size = -1;
        JSONArray assets = json.optJSONArray("assets");
        for (int i = 0; assets != null && i < assets.length(); i++) {
            JSONObject asset = assets.optJSONObject(i);
            if (asset == null) continue;
            String name = asset.optString("name"), url = asset.optString("browser_download_url", null);
            if (!Updates.trusted(url, version) || !url.endsWith("/" + name)) continue;
            if (name.equals(split) || (name.equals(universal) && apk == null)) {
                apkName = name;
                apk = url;
                size = asset.optLong("size", -1);
            } else if (name.equals("SHA256SUMS")) {
                sums = url;
            }
        }
        prefs(context).edit().putString(LATEST, version).apply();
        return new Release(version, Updates.versionCode(version), apkName, apk, size, sums);
    }

    /**
     * The release's APK in the app's cache, downloaded (or kept from an earlier download) and
     * checked: its SHA-256 is the one SHA256SUMS lists, and {@link #verify} accepts it. Cancelled
     * by interrupting the thread ({@link SeedpipeApi#abort} closes the connection).
     */
    static File download(Context context, Release release, Progress progress) throws Exception {
        if (release.apkUrl == null || release.sumsUrl == null) {
            throw new IOException(I18n.f("Seedpipe %s has no TV app for this updater. Get it from the Releases page.", release.version));
        }
        if (release.apkSize > Updates.MAX_APK_BYTES) throw new IOException(I18n.t("The update is larger than Seedpipe accepts."));
        String name = release.apkName;
        String want = Updates.sha256For(new String(get(context, release.sumsUrl, "text/plain", Updates.MAX_SUMS_BYTES),
                StandardCharsets.UTF_8), name);
        if (want == null) throw new IOException(I18n.t("The release's checksums do not list the TV app."));
        File dir = directory(context);
        File apk = new File(dir, name);
        if (apk.isFile() && want.equals(sha256(apk))) {
            try {
                verify(context, apk, release);
            } catch (IOException refused) {
                apk.delete();
                throw refused;
            }
            return apk;
        }
        clear(dir);
        if (release.apkSize > 0 && dir.getUsableSpace() < 2 * release.apkSize + SPARE_BYTES) {
            throw new IOException(I18n.t("Not enough free space on this device for the update."));
        }
        File part = new File(dir, name + ".part");
        boolean done = false;
        try {
            String got = fetch(context, release, part, progress);
            if (!want.equals(got)) throw new IOException(I18n.t("The download does not match the release's checksum. Try again."));
            if (!part.renameTo(apk)) throw new IOException(I18n.t("Could not save the update."));
            verify(context, apk, release);
            done = true;
            return apk;
        } finally {
            if (!done) {
                part.delete();
                apk.delete();
            }
        }
    }

    /** Downloads the APK to {@code part}; returns its SHA-256. */
    private static String fetch(Context context, Release release, File part, Progress progress) throws Exception {
        MessageDigest digest = sha256();
        HttpURLConnection connection = open(context, release.apkUrl, "application/octet-stream");
        Thread thread = Thread.currentThread();
        SeedpipeApi.track(thread, connection);
        try {
            int status = connection.getResponseCode();
            if (status != HttpURLConnection.HTTP_OK) throw new IOException(I18n.f("GitHub returned HTTP %d", status));
            requireHttps(connection);
            long length = connection.getContentLengthLong();
            if (length > Updates.MAX_APK_BYTES || (length > 0 && release.apkSize > 0 && length != release.apkSize)) {
                throw new IOException(I18n.t("The update is not the size the release lists."));
            }
            long total = length > 0 ? length : release.apkSize;
            try (InputStream input = connection.getInputStream(); OutputStream output = new FileOutputStream(part)) {
                byte[] buffer = new byte[64 * 1024];
                long got = 0, shown = 0;
                progress.at(0, total);
                for (int count; (count = input.read(buffer)) != -1; ) {
                    if (thread.isInterrupted()) throw new InterruptedIOException(I18n.t("Cancelled."));
                    got += count;
                    if (got > Updates.MAX_APK_BYTES || (total > 0 && got > total)) {
                        throw new IOException(I18n.t("The update is not the size the release lists."));
                    }
                    digest.update(buffer, 0, count);
                    output.write(buffer, 0, count);
                    if (got - shown >= PROGRESS_STEP) {
                        shown = got;
                        progress.at(got, total);
                    }
                }
                if (total > 0 && got != total) throw new IOException(I18n.t("The download stopped early. Try again."));
                output.flush();
            }
        } finally {
            SeedpipeApi.untrack(thread, connection);
            connection.disconnect();
        }
        return Updates.hex(digest.digest());
    }

    /**
     * Refuses an APK Android would not install over this app, or that is not the release it
     * claims to be: another package, another versionCode, or another signing key. A copy signed
     * with another key (a debug-signed pre-release or a local build) cannot take a release update.
     */
    static void verify(Context context, File apk, Release release) throws IOException {
        PackageManager manager = context.getPackageManager();
        PackageInfo archive = archiveInfo(manager, apk);
        if (archive == null) throw new IOException(I18n.t("The download is not an Android app. Try again."));
        if (!context.getPackageName().equals(archive.packageName) || versionCode(archive) != release.versionCode) {
            throw new IOException(I18n.f("The download is not Seedpipe %s.", release.version));
        }
        if (!sameSigner(manager, context.getPackageName(), archive)) {
            throw new IOException(I18n.t("This copy of Seedpipe is signed with another key (a test or self-built copy),"
                    + " so the release cannot update it. Install the release from the Releases page; uninstalling this"
                    + " copy first deletes the library."));
        }
    }

    @SuppressWarnings("deprecation")
    private static PackageInfo archiveInfo(PackageManager manager, File apk) {
        int flags = Build.VERSION.SDK_INT >= Build.VERSION_CODES.P ? PackageManager.GET_SIGNING_CERTIFICATES
                : PackageManager.GET_SIGNATURES;
        PackageInfo info = manager.getPackageArchiveInfo(apk.getPath(), flags);
        if (info != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.P && info.signingInfo == null) {
            // Some builds leave an archive's signingInfo out: its signatures say the same.
            info = manager.getPackageArchiveInfo(apk.getPath(), PackageManager.GET_SIGNATURES);
        }
        return info;
    }

    /**
     * Whether {@code archive} is signed by the installed app's key: the same signers, or (single
     * signer) a key rotation whose history holds the installed key, as Android itself accepts.
     */
    @SuppressWarnings("deprecation")
    private static boolean sameSigner(PackageManager manager, String packageName, PackageInfo archive) {
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P && archive.signingInfo != null) {
                SigningInfo installed = manager.getPackageInfo(packageName, PackageManager.GET_SIGNING_CERTIFICATES).signingInfo;
                if (installed == null) return false;
                Signature[] current = installed.getApkContentsSigners();
                SigningInfo next = archive.signingInfo;
                if (next.hasMultipleSigners() || installed.hasMultipleSigners()) {
                    return sameSet(current, next.getApkContentsSigners());
                }
                Signature[] history = next.getSigningCertificateHistory();
                return current != null && current.length == 1 && history != null && Arrays.asList(history).contains(current[0]);
            }
            Signature[] installed = manager.getPackageInfo(packageName, PackageManager.GET_SIGNATURES).signatures;
            return sameSet(installed, archive.signatures);
        } catch (PackageManager.NameNotFoundException impossible) {
            return false;
        }
    }

    private static boolean sameSet(Signature[] a, Signature[] b) {
        if (a == null || b == null || a.length == 0 || a.length != b.length) return false;
        return Arrays.asList(a).containsAll(Arrays.asList(b)) && Arrays.asList(b).containsAll(Arrays.asList(a));
    }

    /**
     * Hands the checked APK to Android's package installer. Android then asks the viewer to
     * confirm ({@link UpdateReceiver} shows its screen), closes the app and replaces it.
     */
    static void install(Context context, File apk) throws IOException {
        PackageInstaller installer = context.getPackageManager().getPackageInstaller();
        PackageInstaller.SessionParams params = new PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL);
        params.setAppPackageName(context.getPackageName());
        params.setSize(apk.length());
        int id = installer.createSession(params);
        boolean committed = false;
        try (PackageInstaller.Session session = installer.openSession(id)) {
            try (InputStream input = new FileInputStream(apk); OutputStream output = session.openWrite("seedpipe-tv.apk", 0, apk.length())) {
                byte[] buffer = new byte[64 * 1024];
                for (int count; (count = input.read(buffer)) != -1; ) {
                    if (Thread.currentThread().isInterrupted()) throw new InterruptedIOException(I18n.t("Cancelled."));
                    output.write(buffer, 0, count);
                }
                session.fsync(output);
            }
            // The install kills the app and its engine; start the engine again after it, as it ran before.
            prefs(context).edit().putBoolean(RESTART_AFTER, SeedpipeService.api != null).commit();
            Intent status = new Intent(context, UpdateReceiver.class).setAction(UpdateReceiver.STATUS);
            int flags = PendingIntent.FLAG_UPDATE_CURRENT
                    | (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S ? PendingIntent.FLAG_MUTABLE : 0);
            session.commit(PendingIntent.getBroadcast(context, id, status, flags).getIntentSender());
            committed = true;
        } catch (RuntimeException error) {
            throw new IOException(I18n.f("Android refused the update: %s", String.valueOf(error.getMessage())), error);
        } finally {
            if (!committed) {
                prefs(context).edit().remove(RESTART_AFTER).apply();
                try {
                    installer.abandonSession(id);
                } catch (RuntimeException gone) {
                    // Already closed.
                }
            }
        }
    }

    /**
     * Drops downloads this install no longer needs: unfinished ones, and APKs of this version or
     * older (the update went in, or a newer release replaced it).
     */
    static void cleanUp(Context context) {
        // No install of ours is waiting for an answer (that one would have killed this process
        // or reported back), so no restart is owed: a later update from elsewhere must not start the engine.
        try {
            if (context.getPackageManager().getPackageInstaller().getMySessions().isEmpty()) {
                prefs(context).edit().remove(RESTART_AFTER).apply();
            }
        } catch (RuntimeException unavailable) {
            // Keep the flag; MY_PACKAGE_REPLACED clears it.
        }
        File[] files = new File(context.getCacheDir(), "update").listFiles();
        if (files == null) return;
        long installed = installedCode(context);
        for (File file : files) {
            String version = Updates.versionOfApk(file.getName());
            if (version == null || Updates.versionCode(version) <= installed) file.delete();
        }
    }

    private static File directory(Context context) throws IOException {
        File dir = new File(context.getCacheDir(), "update");
        if (!dir.isDirectory() && !dir.mkdirs()) throw new IOException(I18n.t("Could not save the update."));
        return dir;
    }

    private static void clear(File dir) {
        File[] files = dir.listFiles();
        if (files != null) for (File file : files) file.delete();
    }

    /** A small GET (the release, SHA256SUMS), at most {@code limit} bytes. */
    private static byte[] get(Context context, String url, String accept, int limit) throws Exception {
        HttpURLConnection connection = open(context, url, accept);
        Thread thread = Thread.currentThread();
        SeedpipeApi.track(thread, connection);
        try {
            int status = connection.getResponseCode();
            if (status == 404 && Updates.LATEST.equals(url)) throw new IOException(I18n.t("No Seedpipe release is published yet."));
            if (status == 403 || status == 429) throw new IOException(I18n.t("GitHub is limiting requests from this network. Try again later."));
            if (status != HttpURLConnection.HTTP_OK) throw new IOException(I18n.f("GitHub returned HTTP %d", status));
            requireHttps(connection);
            try (InputStream input = connection.getInputStream()) {
                ByteArrayOutputStream output = new ByteArrayOutputStream();
                byte[] buffer = new byte[8192];
                for (int count; (count = input.read(buffer)) != -1; ) {
                    if (count > limit - output.size()) throw new IOException(I18n.t("GitHub's answer is too large."));
                    output.write(buffer, 0, count);
                }
                return output.toByteArray();
            }
        } catch (java.net.UnknownHostException offline) {
            throw new IOException(I18n.t("Could not reach GitHub. Check the device's internet connection."), offline);
        } finally {
            SeedpipeApi.untrack(thread, connection);
            connection.disconnect();
        }
    }

    private static HttpURLConnection open(Context context, String url, String accept) throws IOException {
        if (Thread.currentThread().isInterrupted()) throw new InterruptedIOException(I18n.t("Cancelled."));
        if (!url.startsWith("https://")) throw new IOException(I18n.t("Seedpipe updates only over HTTPS."));
        HttpURLConnection connection = (HttpURLConnection) new URL(url).openConnection();
        connection.setConnectTimeout(CONNECT_TIMEOUT);
        connection.setReadTimeout(READ_TIMEOUT);
        // GitHub redirects release files to its storage host; HttpURLConnection follows HTTPS to HTTPS only.
        connection.setInstanceFollowRedirects(true);
        connection.setRequestProperty("Accept", accept);
        // GitHub's API refuses requests without a User-Agent. Only the app and its version.
        connection.setRequestProperty("User-Agent", "seedpipe-tv/" + installedName(context));
        return connection;
    }

    /** After redirects, the connection still speaks HTTPS (the network security config also refuses cleartext). */
    private static void requireHttps(HttpURLConnection connection) throws IOException {
        if (!"https".equals(connection.getURL().getProtocol())) throw new IOException(I18n.t("Seedpipe updates only over HTTPS."));
    }

    private static MessageDigest sha256() {
        try {
            return MessageDigest.getInstance("SHA-256");
        } catch (NoSuchAlgorithmException impossible) {
            throw new IllegalStateException(impossible);
        }
    }

    private static String sha256(File file) throws IOException {
        MessageDigest digest = sha256();
        try (InputStream input = new FileInputStream(file)) {
            byte[] buffer = new byte[64 * 1024];
            for (int count; (count = input.read(buffer)) != -1; ) digest.update(buffer, 0, count);
        }
        return Updates.hex(digest.digest());
    }
}
