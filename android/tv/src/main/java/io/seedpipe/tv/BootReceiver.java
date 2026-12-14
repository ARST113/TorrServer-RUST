package io.seedpipe.tv;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.util.Log;

/**
 * Starts {@link SeedpipeService} when the TV finishes booting, or after the app is updated, if
 * Settings > Start with the TV is on (the default), so phones reach the console without
 * opening the app first; and after an update installed from the app ({@link Updater}) while the
 * engine ran, which the install stopped. Android lets a boot receiver start a specialUse
 * foreground service.
 */
public final class BootReceiver extends BroadcastReceiver {
    @Override public void onReceive(Context context, Intent intent) {
        String action = intent == null ? null : intent.getAction();
        if (!Intent.ACTION_BOOT_COMPLETED.equals(action) && !Intent.ACTION_MY_PACKAGE_REPLACED.equals(action)) return;
        boolean updated = false;
        if (Intent.ACTION_MY_PACKAGE_REPLACED.equals(action)) {
            var updates = Updater.prefs(context);
            updated = updates.getBoolean(Updater.RESTART_AFTER, false);
            if (updated) updates.edit().remove(Updater.RESTART_AFTER).apply();
        }
        if (!updated && !SeedpipeService.startsOnBoot(context.getSharedPreferences("engine", Context.MODE_PRIVATE))) {
            return;
        }
        try {
            context.startForegroundService(new Intent(context, SeedpipeService.class));
        } catch (IllegalStateException | SecurityException refused) {
            // The system may still refuse (a restricted or stopped app): the app starts it when opened.
            Log.w("Seedpipe", "Start at boot refused", refused);
        }
    }
}
