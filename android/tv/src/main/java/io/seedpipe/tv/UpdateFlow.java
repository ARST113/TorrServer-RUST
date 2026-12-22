package io.seedpipe.tv;

import android.Manifest;
import android.app.AlertDialog;
import android.content.ActivityNotFoundException;
import android.content.DialogInterface;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Build;
import android.provider.Settings;
import android.util.Log;
import android.widget.Button;
import java.io.File;
import java.util.Locale;

/**
 * The updater's screens: Settings > About > Check for updates, the offer of a newer release the
 * engine's daily check found ({@link SeedpipeService#updateVersion}) or its notification names,
 * the download with its progress, Android's "install unknown apps" permission, and the hand-over
 * to the package installer ({@link Updater}).
 */
final class UpdateFlow {
    private final LibraryActivity app;
    /** A check for the release the engine found is in flight. */
    private boolean checking;
    /** The update notification was selected: check and offer once nothing runs. */
    private boolean asked;
    /** This install's versionCode, read once: an update replaces the process. */
    private long installed = -1;

    UpdateFlow(LibraryActivity app) {
        this.app = app;
    }

    /**
     * The activity came to the front: finish an install that waited for Android's permission or
     * for the app to be in front (kept in the preferences, since Android may restart the app
     * when the permission is granted), else offer what the engine found.
     */
    void started() {
        if (resumeWaiting()) return;
        // On the main thread while nothing runs, so it never deletes a download in progress.
        if (!app.busy) Updater.cleanUp(app);
        maybeOffer();
    }

    /** The update notification was selected ({@link SeedpipeService#EXTRA_UPDATE}). */
    void notified() {
        asked = true;
        maybeOffer();
    }

    /**
     * When nothing runs: the check the notification asked for, else, once the engine's daily
     * check found a release newer than this install and not offered yet, a check of GitHub for
     * its APK (the engine reads the version alone), then the offer. Cheap otherwise, so the
     * library's poll calls it too: the service learns of a release after the activity started.
     */
    void maybeOffer() {
        // Not over a dialog or the permission prompt, which take the window's focus.
        if (checking || !app.idle() || !app.hasWindowFocus()) return;
        if (asked) {
            asked = false;
            checkAsked();
            return;
        }
        String version = SeedpipeService.updateVersion;
        long code = Updates.versionCode(version);
        if (code <= installed()) return;
        // The prompt takes the focus; the offer follows at a later call.
        if (askToNotify()) return;
        SharedPreferences prefs = Updater.prefs(app);
        if (code == prefs.getLong(Updater.OFFERED, 0)) return;
        // Recorded before the look-up, so one that fails (offline, or GitHub not yet listing the
        // APK) waits a day, as the engine's own check does, rather than running at every start.
        long now = System.currentTimeMillis();
        if (version.equals(prefs.getString(Updater.TRIED, null)) && !Updates.due(prefs.getLong(Updater.TRIED_AT, 0), now)) return;
        prefs.edit().putString(Updater.TRIED, version).putLong(Updater.TRIED_AT, now).apply();
        checking = true;
        Thread thread = new Thread(() -> {
            Updater.Release release = null;
            try {
                release = Updater.check(app);
            } catch (Exception error) {
                Log.i(LibraryActivity.TAG, "Update check failed", error);
            }
            Updater.Release found = release;
            app.runOnUiThread(() -> {
                checking = false;
                if (asked) {
                    maybeOffer();
                    return;
                }
                if (found == null || found.versionCode <= installed()) return;
                // Offered once per release; Settings > About > Check for updates offers it again.
                if (found.versionCode == prefs.getLong(Updater.OFFERED, 0)) return;
                if (!app.idle() || !app.hasWindowFocus()) {
                    // Something started or opened meanwhile: ask again once nothing runs.
                    prefs.edit().remove(Updater.TRIED).apply();
                    return;
                }
                prefs.edit().putLong(Updater.OFFERED, found.versionCode).apply();
                offer(found);
            });
        }, "seedpipe-update-check");
        thread.setDaemon(true);
        thread.start();
    }

    private long installed() {
        if (installed < 0) installed = Updater.installedCode(app);
        return installed;
    }

    /** As {@link #checkNow}, but quiet when nothing is newer: the notification may be old. */
    private void checkAsked() {
        app.request(I18n.t("Checking for updates…"), () -> Updater.check(app), release -> {
            if (release.versionCode <= installed()) return;
            Updater.prefs(app).edit().putLong(Updater.OFFERED, release.versionCode).apply();
            offer(release);
        });
    }

    /**
     * Android 13+ posts no notification until the app may: ask once per install, when there is
     * first a release to tell of, never at the first launch.
     */
    private boolean askToNotify() {
        if (Build.VERSION.SDK_INT < 33) return false;
        SharedPreferences prefs = Updater.prefs(app);
        if (prefs.getBoolean(Updater.ASKED_NOTIFICATIONS, false)) return false;
        if (app.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED) return false;
        prefs.edit().putBoolean(Updater.ASKED_NOTIFICATIONS, true).apply();
        app.requestPermissions(new String[]{Manifest.permission.POST_NOTIFICATIONS}, 0);
        return true;
    }

    /**
     * A request ended (posted after its result ran): an install that waited because one was
     * running continues now, else an offer that waited ({@link #maybeOffer}). When Android
     * restarts the app as the permission is granted, the library's first request is still
     * running at onStart.
     */
    void requestEnded() {
        if (app.idle() && !resumeWaiting()) maybeOffer();
    }

    /**
     * Continues the install kept in the preferences, if any and nothing runs. It goes through
     * {@link #install} again, so a download that ended in the background and never asked for
     * Android's permission asks for it now. True when there was one to continue.
     */
    private boolean resumeWaiting() {
        SharedPreferences prefs = Updater.prefs(app);
        String waiting = prefs.getString(Updater.WAITING, null);
        if (waiting == null || app.busy) return false;
        prefs.edit().remove(Updater.WAITING).apply();
        File apk = new File(waiting);
        if (apk.isFile()) install(apk);
        return true;
    }

    /** Settings > About > Check for updates. */
    void checkNow() {
        app.request(I18n.t("Checking for updates…"), () -> {
            Updater.cleanUp(app);
            return Updater.check(app);
        }, release -> {
            if (release.versionCode > Updater.installedCode(app)) {
                // Offered here: the engine's release is not offered again on its own.
                Updater.prefs(app).edit().putLong(Updater.OFFERED, release.versionCode).apply();
                offer(release);
            } else app.showError(I18n.f("Seedpipe %s is the newest version.", Updater.installedName(app)));
        });
    }

    /**
     * The newest version the engine's daily check or the last check here found, when it is newer
     * than this install; else null.
     */
    String available() {
        String latest = SeedpipeService.updateVersion;
        if (latest == null) latest = Updater.prefs(app).getString(Updater.LATEST, null);
        return latest != null && Updates.versionCode(latest) > Updater.installedCode(app) ? latest : null;
    }

    private void offer(Updater.Release release) {
        if (!Updater.canInstall(app)) {
            tell(release);
            return;
        }
        String size = release.apkSize > 0 ? String.format(Locale.ROOT, " (%.0f MiB)", release.apkSize / (1024.0 * 1024.0)) : "";
        AlertDialog ask = new AlertDialog.Builder(app)
                .setTitle(I18n.f("Seedpipe %s is available", release.version))
                .setMessage(I18n.f("This device has %1$s. Update downloads the new version from GitHub%2$s, checks it,"
                        + " and Android asks you to confirm the install. Seedpipe closes while it installs, so playback"
                        + " stops for a moment; the library and settings stay.", Updater.installedName(app), size))
                .setNegativeButton(I18n.t("Later"), null)
                .setPositiveButton(I18n.t("Update"), (dialog, which) -> download(release))
                .show();
        // It may open by itself over whatever the viewer was doing: a stray OK must not start it.
        Button later = ask.getButton(DialogInterface.BUTTON_NEGATIVE);
        if (later != null) later.requestFocus();
    }

    /**
     * The offer in the build for Yandex stations, which may not install apps
     * ({@link Updater#canInstall}): which file to install, and how.
     */
    private void tell(Updater.Release release) {
        AlertDialog told = new AlertDialog.Builder(app)
                .setTitle(I18n.f("Seedpipe %s is available", release.version))
                .setMessage(I18n.f("This device has %1$s. Seedpipe for Yandex stations cannot install updates itself:"
                        + " download %2$s from the Releases page on GitHub and install it through Yandex Dialogs,"
                        + " as the first time. It installs over this copy; the library and settings stay.",
                        Updater.installedName(app), Updates.yaosApkName(release.version)))
                .setPositiveButton(I18n.t("Close"), null)
                .show();
        Button ok = told.getButton(DialogInterface.BUTTON_POSITIVE);
        if (ok != null) ok.requestFocus();
    }

    private void download(Updater.Release release) {
        String pending = I18n.f("Downloading Seedpipe %s…", release.version);
        app.request(pending, () -> Updater.download(app, release,
                (done, total) -> app.runOnUiThread(() -> app.progress(pending + " " + Updates.progress(done, total)))),
                this::install);
    }

    /**
     * Installs at once when Android lets Seedpipe install apps; otherwise asks for that first.
     * A download that ended while the app was in the background waits for it to come back:
     * Android would not show its confirmation screen from there.
     */
    private void install(File apk) {
        if (!app.idle()) {
            Updater.prefs(app).edit().putString(Updater.WAITING, apk.getPath()).apply();
            return;
        }
        if (app.getPackageManager().canRequestPackageInstalls()) {
            commit(apk);
            return;
        }
        new AlertDialog.Builder(app).setTitle(I18n.t("Allow Seedpipe to install the update?"))
                .setMessage(I18n.t("Android installs updates from an app only once you allow it. On the next screen,"
                        + " allow Seedpipe to install unknown apps, then press Back: the update continues."))
                .setNegativeButton(I18n.t("Cancel"), null)
                .setPositiveButton(I18n.t("Open settings"), (dialog, which) -> {
                    try {
                        Updater.prefs(app).edit().putString(Updater.WAITING, apk.getPath()).apply();
                        app.startActivity(new Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                                Uri.parse("package:" + app.getPackageName())));
                    } catch (ActivityNotFoundException | SecurityException missing) {
                        // Some TVs lack that screen: the package installer asks in its own way.
                        Updater.prefs(app).edit().remove(Updater.WAITING).apply();
                        commit(apk);
                    }
                })
                .show();
    }

    private void commit(File apk) {
        app.request(I18n.t("Starting the install…"), () -> {
            Updater.install(app, apk);
            return apk;
        }, done -> app.showError(I18n.t("Confirm the update on the screen Android shows.")));
    }
}
