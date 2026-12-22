package io.seedpipe.tv;

import android.content.ActivityNotFoundException;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInstaller;
import android.os.Build;
import android.util.Log;
import android.widget.Toast;

/**
 * What Android's package installer reports about an update {@link Updater#install} committed:
 * it first needs the viewer to confirm, so this opens its confirmation screen; on success the
 * app is already closed and replaced ({@link BootReceiver} takes over); otherwise it says why.
 * Not exported: only the installer's PendingIntent, sent as this app, reaches it.
 */
public final class UpdateReceiver extends BroadcastReceiver {
    static final String STATUS = "io.seedpipe.tv.UPDATE_STATUS";

    @Override public void onReceive(Context context, Intent intent) {
        if (intent == null || !STATUS.equals(intent.getAction())) return;
        int status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE);
        if (status == PackageInstaller.STATUS_PENDING_USER_ACTION) {
            Intent confirm = confirmation(intent);
            if (confirm != null) {
                try {
                    context.startActivity(confirm.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
                    return;
                } catch (ActivityNotFoundException | SecurityException refused) {
                    Log.w(LibraryActivity.TAG, "Could not open the install confirmation", refused);
                }
            }
            failed(context, I18n.t("Android did not show the install screen. Install the update from the Releases page."));
            return;
        }
        if (status == PackageInstaller.STATUS_SUCCESS) return;
        if (status == PackageInstaller.STATUS_FAILURE_ABORTED) {
            failed(context, I18n.t("The update was cancelled."));
            return;
        }
        String message = intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE);
        Log.w(LibraryActivity.TAG, "Update not installed: " + status + " " + message);
        failed(context, status == PackageInstaller.STATUS_FAILURE_STORAGE
                ? I18n.t("Not enough free space on this device for the update.")
                : status == PackageInstaller.STATUS_FAILURE_CONFLICT || status == PackageInstaller.STATUS_FAILURE_INCOMPATIBLE
                ? I18n.t("Android cannot install this update over this copy of Seedpipe.")
                : I18n.f("The update was not installed (%s).", message == null ? String.valueOf(status) : message));
    }

    @SuppressWarnings("deprecation")
    private static Intent confirmation(Intent intent) {
        return Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
                ? intent.getParcelableExtra(Intent.EXTRA_INTENT, Intent.class)
                : intent.getParcelableExtra(Intent.EXTRA_INTENT);
    }

    /** The install did not happen: the engine keeps running, so no restart is owed. */
    private static void failed(Context context, String text) {
        Updater.prefs(context).edit().remove(Updater.RESTART_AFTER).apply();
        Toast.makeText(context, text, Toast.LENGTH_LONG).show();
    }
}
