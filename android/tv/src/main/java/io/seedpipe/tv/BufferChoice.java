package io.seedpipe.tv;

/**
 * Settings > Buffer before play: Auto (the default), Off, or fixed seconds, as stored in the
 * "player" preference "prebuffer_secs" and sent as the prebuffer's {@code seconds}. Plain Java,
 * so android/tv/test.sh checks the choices and their words.
 */
final class BufferChoice {
    private BufferChoice() {}

    /**
     * Auto: the engine sizes the buffer from the download rate against the media rate. A
     * sentinel, so a value stored before Auto existed keeps meaning the seconds it was.
     */
    static final int AUTO = -1;
    /** Off: the player starts at once, with no prebuffer. */
    static final int OFF = 0;
    /** Auto first, as the console, CLI and Lampa list it. */
    static final int[] CHOICES = {AUTO, OFF, 5, 10, 15, 20, 30, 45, 60};
    private static final int MAX_SECONDS = 60;

    /** The setting from its stored value: Auto when nothing is stored, else the seconds clamped to 0..60. */
    static int fromStored(Integer stored) {
        if (stored == null || stored == AUTO) return AUTO;
        return Math.max(OFF, Math.min(MAX_SECONDS, stored));
    }

    /** "Prepare for playback" always buffers: Off falls back to Auto there. */
    static int forPrepare(int setting) {
        return setting == OFF ? AUTO : setting;
    }

    /** The prebuffer request's {@code seconds}: "auto" or the number. */
    static Object requestValue(int setting) {
        return setting == AUTO ? "auto" : (Object) setting;
    }

    /** The settings row's value: "Auto", "Off" or "10 s". */
    static String label(int setting) {
        if (setting == AUTO) return I18n.t("Auto");
        return setting == OFF ? I18n.t("Off") : setting + " " + I18n.t("s");
    }

    /** A line of the choice list, Auto marked as the default. */
    static String choiceLabel(int setting) {
        if (setting == AUTO) return I18n.t("Auto") + " " + I18n.t("(default)");
        return setting == OFF ? I18n.t("Off · start at once") : setting + " " + I18n.t("s");
    }

    /**
     * What Auto chose while buffering: "Auto: 12 s", "Auto: measuring" while the engine waits
     * for the media rate ({@code seconds} negative), or "" for a fixed ask.
     */
    static String autoStatus(boolean auto, double seconds) {
        if (!auto) return "";
        if (seconds < 0 || Double.isNaN(seconds)) return I18n.t("Auto: measuring");
        return I18n.f("Auto: %d s", Math.max(1, Math.round(seconds)));
    }
}
