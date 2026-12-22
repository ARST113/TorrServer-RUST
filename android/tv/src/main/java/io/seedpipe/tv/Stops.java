package io.seedpipe.tv;

import android.app.ActivityManager;
import android.app.ApplicationExitInfo;
import android.content.Context;
import android.os.Build;
import android.os.SystemClock;
import android.util.Log;
import java.text.SimpleDateFormat;
import java.util.Date;
import java.util.List;
import java.util.Locale;
import java.util.TimeZone;

/**
 * Since when this process runs and why Android says the earlier ones ended
 * ({@link ExitReasons}), newest first: Settings > About > Recent stops, and the web console's
 * About ({@link SeedpipeService} hands it to the engine at each start). Android keeps the record
 * from Android 11.
 */
final class Stops {
    private Stops() {}

    /** How many stops are listed. */
    private static final int SHOWN = 10;

    static String text(Context context) {
        TimeZone zone = TimeZone.getDefault();
        SimpleDateFormat clock = new SimpleDateFormat("yyyy-MM-dd HH:mm", Locale.ROOT);
        clock.setTimeZone(zone);
        long started = System.currentTimeMillis() - (SystemClock.elapsedRealtime() - android.os.Process.getStartElapsedRealtime());
        StringBuilder text = new StringBuilder(I18n.f("Android %s, %s", Build.VERSION.RELEASE, Build.MODEL)).append('\n')
                .append(I18n.f("Running since %s", clock.format(new Date(started)))).append("\n\n");
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) {
            return text.append(I18n.t("Android keeps a record of stops from Android 11.")).toString();
        }
        List<ApplicationExitInfo> exits;
        try {
            exits = context.getSystemService(ActivityManager.class).getHistoricalProcessExitReasons(null, 0, SHOWN);
        } catch (RuntimeException error) {
            Log.w("Seedpipe", "No exit reasons", error);
            return text.append(I18n.t("Android did not give the record of stops.")).toString();
        }
        if (exits.isEmpty()) return text.append(I18n.t("No stops on record.")).toString();
        boolean firmware = false;
        for (ApplicationExitInfo exit : exits) {
            firmware |= ExitReasons.firmwareKill(exit.getDescription());
            text.append(ExitReasons.line(exit.getTimestamp(), zone, exit.getReason(), exit.getStatus(), exit.getRss(),
                    exit.getImportance(), exit.getDescription())).append('\n');
        }
        if (firmware) text.append('\n').append(I18n.t("This device closes Seedpipe in the background: try Settings > Phone and service > Keep running in the background.")).append('\n');
        return text.toString().trim();
    }
}
