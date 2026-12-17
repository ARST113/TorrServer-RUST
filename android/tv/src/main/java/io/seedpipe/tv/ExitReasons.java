package io.seedpipe.tv;

import java.text.SimpleDateFormat;
import java.util.Date;
import java.util.Locale;
import java.util.TimeZone;

/**
 * Why Android says the app's process ended (ApplicationExitInfo, Android 11+), in words for
 * Settings > About > Recent stops: a user who cannot read logcat can photograph them for a
 * problem report. Plain Java (the reason codes are ApplicationExitInfo's, by value), so the
 * JVM tests cover it.
 */
final class ExitReasons {
    private ExitReasons() {}

    /** ApplicationExitInfo.REASON_SIGNALED: killed by a signal, {@code status} its number. */
    static final int SIGNALED = 2;
    /** ApplicationExitInfo.REASON_LOW_MEMORY; only TVs whose kernel reports it say so. */
    static final int LOW_MEMORY = 3;
    private static final int SIGKILL = 9;

    /**
     * Whether the TV's own cleaner ended the process, not Android: TCL's Safety Guard names
     * itself in the description ("tguard-kill", "tguard-kill-lowSwapFree") of a SIGKILL.
     */
    static boolean firmwareKill(String description) {
        return description != null && description.toLowerCase(Locale.ROOT).contains("tguard");
    }

    /** The reason in the app's language; the code itself for one newer than this table. */
    static String name(int reason, int status) {
        switch (reason) {
            case 1: return I18n.t("Seedpipe exited itself");
            case SIGNALED:
                // A TV that does not report low-memory kills shows them as SIGKILL.
                return status == SIGKILL ? I18n.t("Killed by the system (often low memory)") : I18n.f("Killed by signal %d", status);
            case LOW_MEMORY: return I18n.t("Android ran low on memory");
            case 4: return I18n.t("App crash");
            case 5: return I18n.t("Engine crash");
            case 6: return I18n.t("App not responding");
            case 7: return I18n.t("Failed to start");
            case 8: return I18n.t("A permission changed");
            case 9: return I18n.t("Used too many resources");
            case 10: return I18n.t("Stopped by the user or an update");
            case 11: return I18n.t("The user was stopped");
            case 12: return I18n.t("A dependency ended");
            case 13: return I18n.t("Stopped by the system");
            case 14: return I18n.t("Frozen by the system");
            case 15: return I18n.t("The app's state changed");
            case 16: return I18n.t("App updated");
            default: return I18n.f("Reason %d", reason);
        }
    }

    /**
     * One stop: "2026-12-16 21:14 · Android ran low on memory · 212 MB · cached" and Android's
     * own description on the next line when it gave one. {@code rssKb} is the memory the
     * process held (0: unknown); {@code importance} is how Android ranked it then
     * (RunningAppProcessInfo.importance: lower is more important).
     */
    static String line(long atMs, TimeZone zone, int reason, int status, long rssKb, int importance, String description) {
        SimpleDateFormat format = new SimpleDateFormat("yyyy-MM-dd HH:mm", Locale.ROOT);
        format.setTimeZone(zone);
        StringBuilder line = new StringBuilder(format.format(new Date(atMs))).append(" · ")
                .append(firmwareKill(description) ? I18n.t("Closed by the TV's cleaner (TCL)") : name(reason, status));
        if (rssKb > 0) line.append(" · ").append(rssKb / 1024).append(' ').append(I18n.t("MB"));
        line.append(" · ").append(rank(importance));
        if (description != null && !description.trim().isEmpty()) line.append('\n').append("  ").append(description.trim());
        return line.toString();
    }

    /** What the process was to Android when it ended: a running service is rarely killed, a cached app first. */
    static String rank(int importance) {
        if (importance <= 100) return I18n.t("on screen");
        if (importance <= 125) return I18n.t("service running");
        if (importance <= 300) return I18n.t("in the background");
        return I18n.t("cached");
    }
}
