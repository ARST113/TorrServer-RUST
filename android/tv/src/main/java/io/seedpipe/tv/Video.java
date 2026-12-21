package io.seedpipe.tv;

import java.util.List;

/**
 * A playable file of a torrent and where it stopped, from the file listing or a Continue
 * watching entry. Plain Java, so the JVM tests cover the resume rules.
 */
final class Video {
    /** How far before an estimated resume time (a byte offset scaled by the duration) to start. */
    static final long ESTIMATE_REWIND_MS = 10_000;
    final int index;
    /** The file's name. */
    final String name;
    /** Its path in the torrent, folders joined with '/', for episode order. */
    final String path;
    final String mime;
    final long bytes;
    /** Where playback stopped, in ms, or -1. */
    final long resumeMs;
    /** resumeMs is the byte offset scaled by the duration (VLC reports no time). */
    final boolean estimated;
    /** The playback duration (a player's report, else the container header's), or -1. */
    final long durationMs;
    /** The byte offset noted while it streamed (buffer from here to resume), or -1. */
    final long resumeOffset;
    /** When it stopped, Unix seconds, or 0. */
    final long resumeAt;
    /** The server counts the mark as watched to the end. */
    final boolean finished;
    /** The server counts the mark as worth resuming (the Continue watching rule). */
    final boolean inProgress;
    /** Watched to the end; it stays so through a rewatch until forgotten or unmarked. */
    final boolean watched;
    /** Sidecar subtitles from the file listing; null for a Continue watching entry, which has none. */
    final List<Subtitle> subtitles;

    Video(int index, String name, String path, String mime, long bytes, long resumeMs, boolean estimated,
            long durationMs, long resumeOffset, long resumeAt, boolean finished, boolean inProgress, boolean watched,
            List<Subtitle> subtitles) {
        this.index = index;
        this.name = name;
        this.path = path;
        this.mime = mime;
        this.bytes = bytes;
        this.resumeMs = resumeMs;
        this.estimated = estimated;
        this.durationMs = durationMs;
        this.resumeOffset = resumeOffset;
        this.resumeAt = resumeAt;
        this.finished = finished;
        this.inProgress = inProgress;
        this.watched = watched;
        this.subtitles = subtitles;
    }

    boolean resumable() { return resumeMs > 0 && inProgress && !finished; }

    /**
     * Whether the stop just reported was at the end: the server then clears the mark and only
     * says watched, or (a little earlier) keeps the mark as finished. A watched file with a mark
     * part-way is being watched again.
     */
    boolean ended() { return finished || (watched && resumeAt == 0); }

    boolean isVideo() { return mime != null && mime.startsWith("video/"); }

    /** Where Resume starts: an estimate a little earlier, as the byte offset runs ahead of the picture. */
    long startMs() { return estimated ? Math.max(0, resumeMs - ESTIMATE_REWIND_MS) : resumeMs; }

    /** The resume time as shown: "1:09:12", or "~1:09:12" when estimated. */
    String resumeClock() { return (estimated ? "~" : "") + Format.clock(resumeMs); }

    /**
     * Where to buffer for a resume: where the player will start. An estimate starts
     * {@link #ESTIMATE_REWIND_MS} before the noted offset, so it buffers from that time scaled by
     * the duration; otherwise the noted offset, else the time scaled.
     */
    long resumeBytes() {
        boolean scalable = durationMs > 0 && bytes > 0;
        if (estimated && scalable) {
            long at = (long) ((double) bytes * startMs() / durationMs);
            return Math.max(0, resumeOffset > 0 ? Math.min(at, resumeOffset) : at);
        }
        if (resumeOffset > 0) return resumeOffset;
        if (resumeMs > 0 && scalable) return (long) ((double) bytes * resumeMs / durationMs);
        return 0;
    }

    /**
     * "Stopped at 29:14 of 55:21" ("~29:14" when estimated; "  ·  Watched" after it in a rewatch),
     * "Watched to about 40%", "Watched", or null.
     */
    String progress() {
        if (resumable()) {
            return (durationMs > 0 ? I18n.f("Stopped at %s of %s", resumeClock(), Format.clock(durationMs))
                    : I18n.f("Stopped at %s", resumeClock())) + (watched ? "  ·  " + I18n.t("Watched") : "");
        }
        if (finished || watched) return I18n.t("Watched");
        if (!inProgress) return null;
        // Under 1% only the start was read (headers, the first minute): nothing to show.
        long percent = bytes > 0 && resumeOffset > 0 ? resumeOffset * 100 / bytes : 0;
        if (percent >= 1) return I18n.f("Watched to about %d%%", Math.min(99, percent));
        return null;
    }
}
